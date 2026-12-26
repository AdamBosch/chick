//! The part of the login screen that runs as root. Replaces: SDDM.
//!
//! It never draws, never reads session files, and never sees more of the login screen
//! than the messages in [`chick_greet::message`]. PAM runs in a worker for each login.

mod last;
mod link;
mod terminal;
mod worker;

use std::error::Error;
use std::ffi::{CString, OsString};
use std::fs;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{PermissionsExt, chown};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use chick_common::account::{self, Account};
use chick_common::logging;
use chick_greet::message::{
    Channel, ChannelError, FromWorker, Login, ToDaemon, ToScreen, ToWorker, listen_at,
};
use chick_greet::sessions::is_id;
use chick_greet::wait::{wait, wait_for};
use rustix::process::{DumpableBehavior, set_dumpable_behavior};

use crate::last::Last;
use crate::link::Worker;
use crate::terminal::Terminal;

const USAGE: &str = "\
Shows the login screen, and starts the desktops of those who log in.
Only systemd should start it: see chick-greetd.service.

Usage: chick-greetd [--terminal N]

Options:
      --terminal N   The virtual terminal to use, 1 if not given
  -h, --help         Show this help
  -V, --version      Show the version";

const SCREEN_USER: &str = "chick-greet";
/// Only root can write there, so nobody else can put something in the way.
const SOCKET: &str = "/run/chick-greet/login.sock";

/// How long the login screen has to connect after it was started.
const CONNECT_WITHIN: Duration = Duration::from_secs(30);
/// If it lasts longer, it works in principle.
const WORKS_AFTER: Duration = Duration::from_secs(30);
const ATTEMPTS: u32 = 5;
const PAUSE: Duration = Duration::from_secs(2);
/// Tells systemd that trying again makes no sense. The unit then starts a text login.
const GAVE_UP: u8 = 3;

#[derive(Debug, PartialEq)]
enum Arguments {
    Run { terminal: u8 },
    Worker { directory: PathBuf, terminal: u8 },
    Help,
    Version,
}

/// Why the daemon ends.
#[derive(Debug, thiserror::Error)]
enum End {
    #[error("told to stop")]
    Stopped,
    #[error("the login screen ended {ATTEMPTS} times in a row, giving up")]
    GaveUp,
    /// After an update. systemd starts the new daemon.
    #[error("the login screen is from another version: {0}")]
    OtherVersion(ChannelError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Arguments::Run { terminal }) => {
            logging::init();
            run(terminal)
        }
        Ok(Arguments::Worker {
            directory,
            terminal,
        }) => {
            logging::init();
            prepare().and_then(|()| worker::run(&directory, terminal))
        }
        Ok(Arguments::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Arguments::Version) => {
            println!("chick-greetd {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Err(message) => Err(message.into()),
    };
    let Err(error) = result else {
        return ExitCode::SUCCESS;
    };
    eprintln!("chick-greetd: {error}");
    match error.downcast_ref() {
        Some(End::Stopped) => ExitCode::SUCCESS,
        Some(End::GaveUp) => ExitCode::from(GAVE_UP),
        _ => ExitCode::FAILURE,
    }
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Arguments, String> {
    let mut args = args.into_iter();
    let mut terminal = 1;
    let mut worker = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--terminal") => {
                let number = args.next().and_then(|n| n.to_str()?.parse().ok());
                terminal = number
                    .filter(|number| (1..=63).contains(number))
                    .ok_or("--terminal needs a number from 1 to 63")?;
            }
            // Only for the daemon itself.
            Some("--worker") => {
                let directory = args.next().map(PathBuf::from);
                let directory = directory.filter(|directory| directory.is_absolute());
                worker = Some(directory.ok_or("--worker needs a directory")?);
            }
            Some("-h" | "--help") => return Ok(Arguments::Help),
            Some("-V" | "--version") => return Ok(Arguments::Version),
            _ => return Err(format!("unknown argument {arg:?}, see --help")),
        }
    }
    Ok(match worker {
        Some(directory) => Arguments::Worker {
            directory,
            terminal,
        },
        None => Arguments::Run { terminal },
    })
}

/// For every process that sees passwords: no core dumps, and no reading of its memory.
fn prepare() -> Result<(), Box<dyn Error>> {
    if !rustix::process::geteuid().is_root() {
        return Err("this has to run as root, started by systemd".into());
    }
    set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    Ok(())
}

fn run(terminal: u8) -> Result<(), Box<dyn Error>> {
    prepare()?;
    let screen_user = account::by_name(&CString::new(SCREEN_USER)?)?
        .ok_or("the user chick-greet does not exist. Run install.sh again")?;
    // The other programs are next to this one. Found out now, because an update changes
    // what the system says about it.
    let program = std::env::current_exe()?;
    let directory = program.parent().ok_or("this program has no directory")?;

    let (stop, sender) = UnixStream::pair()?;
    for signal in [libc::SIGTERM, libc::SIGINT] {
        signal_hook::low_level::pipe::register(signal, sender.try_clone()?)?;
    }
    let terminal = Terminal::open(terminal);
    terminal.show();
    let mut daemon = Daemon {
        stop,
        directory: directory.to_owned(),
        terminal,
        screen_user,
        last: Last::load(),
        notice: String::new(),
    };
    let end = daemon.serve();
    // Nobody connects after this.
    let _ = fs::remove_file(SOCKET);
    Err(end.into())
}

struct Daemon {
    /// Can be read when it is time to stop.
    stop: UnixStream,
    directory: PathBuf,
    terminal: Terminal,
    screen_user: Account,
    last: Last,
    /// What to tell on the next login screen.
    notice: String,
}

/// Somebody with the right password, whose session is not open yet.
struct Accepted {
    worker: Worker,
    user: String,
    session: String,
}

/// How a login screen ended.
enum Outcome {
    Accepted(Accepted),
    /// By itself. `true` if it had been working.
    Ended(bool),
}

/// A password that is being checked.
struct Attempt {
    worker: Worker,
    session: String,
}

impl Daemon {
    fn serve(&mut self) -> End {
        let mut failures = 0;
        loop {
            let round = match self.show_screen() {
                Ok(Outcome::Accepted(accepted)) => {
                    failures = 0;
                    self.run_session(accepted)
                }
                Ok(Outcome::Ended(worked)) => {
                    failures = if worked { 1 } else { failures + 1 };
                    if failures >= ATTEMPTS {
                        return End::GaveUp;
                    }
                    // Whatever is missing, such as the GPU, can still come.
                    self.pause()
                }
                Err(end) => Err(end),
            };
            if let Err(end) = round {
                return end;
            }
        }
    }

    fn pause(&self) -> Result<(), End> {
        match wait_for(self.stop.as_fd(), Some(PAUSE))? {
            true => Err(End::Stopped),
            false => Ok(()),
        }
    }

    fn listen(&self) -> io::Result<OwnedFd> {
        match fs::remove_file(SOCKET) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = listen_at(Path::new(SOCKET))?;
        fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o600))?;
        chown(SOCKET, Some(self.screen_user.uid), None)?;
        Ok(listener)
    }

    /// Shows the login screen until somebody logged in.
    fn show_screen(&mut self) -> Result<Outcome, End> {
        if !self.terminal.wait_until_shown(self.stop.as_fd()) {
            return Err(End::Stopped);
        }
        self.terminal.flush();
        let listener = self.listen()?;
        let screen = Worker::start(&self.directory, self.terminal.number())?;
        let started = Instant::now();
        if let Err(error) = screen.send(&ToWorker::Screen) {
            tracing::error!("cannot start the login screen: {error}");
            return Ok(Outcome::Ended(false));
        }

        let mut connection: Option<Channel> = None;
        let mut attempt: Option<Attempt> = None;
        let ended = |connected: bool| {
            let worked = connected && started.elapsed() > WORKS_AFTER;
            Ok(Outcome::Ended(worked))
        };
        loop {
            let left = CONNECT_WITHIN.saturating_sub(started.elapsed());
            let fds = [
                Some(self.stop.as_fd()),
                Some(screen.as_fd()),
                Some(listener.as_fd()),
                connection.as_ref().map(AsFd::as_fd),
                attempt.as_ref().map(|attempt| attempt.worker.as_fd()),
            ];
            let ready = wait(&fds, connection.is_none().then_some(left))?;
            let [stop, screen_ended, knock, spoke, checked] = ready[..] else {
                return Err(io::Error::other("lost track of the connections").into());
            };
            if stop {
                return Err(End::Stopped);
            }
            if screen_ended {
                match screen.receive() {
                    Ok(None) => {}
                    Ok(Some(message)) => {
                        tracing::error!("the login screen is gone: {message:?}");
                        return ended(connection.is_some());
                    }
                    Err(error) => {
                        tracing::error!("the login screen is gone: {error}");
                        return ended(connection.is_some());
                    }
                }
            }
            if knock && let Some(new) = self.accept(&listener)? {
                if connection.is_some() {
                    tracing::warn!("refused a second connection");
                } else {
                    connection = Some(new);
                }
            }
            if checked && let Some(current) = &attempt {
                let refused = match current.worker.receive() {
                    Ok(None) => None,
                    Ok(Some(FromWorker::Accepted(user))) => {
                        if let Some(connection) = &connection {
                            // It is about to be ended anyway.
                            let _ = connection.send(&ToScreen::Accepted);
                        }
                        // Both use the same terminal, so one after the other.
                        drop(screen);
                        self.terminal.flush();
                        return Ok(match attempt {
                            Some(Attempt { worker, session }) => Outcome::Accepted(Accepted {
                                worker,
                                user,
                                session,
                            }),
                            None => Outcome::Ended(true),
                        });
                    }
                    Ok(Some(FromWorker::Refused(reason))) => Some(reason),
                    Ok(Some(FromWorker::Ended(_))) | Err(_) => {
                        Some("The password check failed".into())
                    }
                };
                if let Some(reason) = refused {
                    // Without the name: it can be a password in the wrong field.
                    tracing::warn!("refused a login: {reason}");
                    attempt = None;
                    if let Some(connection) = &connection
                        && let Err(error) = connection.send(&ToScreen::Refused(reason))
                    {
                        tracing::error!("lost the login screen: {error}");
                        return ended(true);
                    }
                }
            }
            if spoke && let Some(current) = &connection {
                match current.receive() {
                    Ok(None) => {}
                    Ok(Some(message)) => {
                        if let Err(error) = self.answer(current, message, &mut attempt) {
                            tracing::error!("lost the login screen: {error}");
                            return ended(true);
                        }
                    }
                    Err(error @ ChannelError::Version(_)) => {
                        return Err(End::OtherVersion(error));
                    }
                    Err(error) => {
                        tracing::error!("lost the login screen: {error}");
                        return ended(true);
                    }
                }
            }
            if connection.is_none() && started.elapsed() >= CONNECT_WITHIN {
                tracing::error!("the login screen does not start");
                return ended(false);
            }
        }
    }

    /// Takes a connection from the login screen, and from nobody else.
    fn accept(&self, listener: &OwnedFd) -> io::Result<Option<Channel>> {
        let Some(channel) = Channel::accept(listener)? else {
            return Ok(None);
        };
        let peer = rustix::net::sockopt::socket_peercred(&channel)?;
        if peer.uid.as_raw() != self.screen_user.uid {
            tracing::warn!("refused a connection from user {}", peer.uid.as_raw());
            return Ok(None);
        }
        Ok(Some(channel))
    }

    /// An error ends the login screen.
    fn answer(
        &mut self,
        connection: &Channel,
        message: ToDaemon,
        attempt: &mut Option<Attempt>,
    ) -> Result<(), ChannelError> {
        match message {
            ToDaemon::Hello => connection.send(&ToScreen::Welcome {
                user: self.last.user.clone(),
                session: self.last.session.clone(),
                notice: std::mem::take(&mut self.notice),
            }),
            // It waits for an answer before it asks again.
            ToDaemon::Login(_) if attempt.is_some() => Err(ChannelError::Invalid),
            ToDaemon::Login(login) => match self.check(login) {
                Ok(new) => {
                    *attempt = Some(new);
                    Ok(())
                }
                Err(reason) => connection.send(&ToScreen::Refused(reason)),
            },
            ToDaemon::PowerOff => turn_off(connection, "poweroff"),
            ToDaemon::Reboot => turn_off(connection, "reboot"),
        }
    }

    /// Starts to check a password. The error is for the user.
    fn check(&self, login: Login) -> Result<Attempt, String> {
        if !is_id(&login.session) {
            return Err("There is no such session".into());
        }
        let session = login.session.clone();
        let start = || -> Result<Worker, Box<dyn Error>> {
            let worker = Worker::start(&self.directory, self.terminal.number())?;
            worker.send(&ToWorker::Login(login))?;
            Ok(worker)
        };
        match start() {
            Ok(worker) => Ok(Attempt { worker, session }),
            Err(error) => {
                tracing::error!("cannot check a password: {error}");
                Err("The password check does not start".into())
            }
        }
    }

    /// Opens the session and waits for its end.
    fn run_session(&mut self, accepted: Accepted) -> Result<(), End> {
        let Accepted {
            worker,
            user,
            session,
        } = accepted;
        tracing::info!("{user} logs in to {session}");
        self.last = Last {
            user,
            session: session.clone(),
        };
        if let Err(error) = self.last.save() {
            tracing::warn!("cannot remember the last login: {error}");
        }

        let mut result = worker.send(&ToWorker::Open(session.clone())).map(|()| None);
        while let Ok(None) = result {
            let ready = wait(&[Some(self.stop.as_fd()), Some(worker.as_fd())], None)?;
            if ready.first() == Some(&true) {
                return Err(End::Stopped);
            }
            result = worker.receive();
        }
        match result {
            Ok(Some(FromWorker::Ended(problem))) if !problem.is_empty() => {
                tracing::error!("{session}: {problem}");
                self.notice = format!("{session}: {problem}. See ~/.local/state/chick/session.log");
            }
            Ok(_) => {}
            // `loginctl terminate-session` ends the worker too.
            Err(error) => tracing::info!("the session was ended from outside: {error}"),
        }
        Ok(())
    }
}

fn turn_off(connection: &Channel, how: &str) -> Result<(), ChannelError> {
    tracing::info!("asking systemd for {how}");
    match Command::new("/usr/bin/systemctl").arg(how).status() {
        // systemd ends this program soon.
        Ok(status) if status.success() => Ok(()),
        result => {
            tracing::error!("systemctl {how} failed: {result:?}");
            connection.send(&ToScreen::Refused("The system refused to do that".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Arguments, String> {
        parse_args(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_arguments() {
        assert_eq!(parse(&[]), Ok(Arguments::Run { terminal: 1 }));
        assert_eq!(
            parse(&["--terminal", "7"]),
            Ok(Arguments::Run { terminal: 7 })
        );
        assert_eq!(
            parse(&["--worker", "/usr/bin", "--terminal", "2"]),
            Ok(Arguments::Worker {
                directory: "/usr/bin".into(),
                terminal: 2
            })
        );
        assert_eq!(parse(&["-h"]), Ok(Arguments::Help));
        for bad in [
            &["--terminal"][..],
            &["--terminal", "0"],
            &["--terminal", "64"],
            &["--terminal", "x"],
            &["--worker"],
            &["--worker", "bin"],
            &["more"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
