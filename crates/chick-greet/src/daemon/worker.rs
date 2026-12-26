//! A worker: logs one user in, and stays until the session is over.
//!
//! It is a process of its own, because PAM modules change the one that calls them. It
//! runs as root, which closing the session needs, and starts exactly one program. That
//! one runs as the user from the start.

use std::error::Error;
use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use chick_common::account::{self, Account};
use chick_common::pam::Pam;
use chick_greet::SOCKET_VARIABLE;
use chick_greet::message::{Channel, ChannelError, FromWorker, Login, ToWorker};
use chick_greet::wait::{wait, wait_for};
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, pidfd_open};

use crate::{SCREEN_USER, SOCKET, terminal};

/// The names of the files in `/etc/pam.d`.
const SERVICE: &str = "chick-greet";
const SCREEN_SERVICE: &str = "chick-greet-screen";

/// Accounts below belong to the system, and root has no business in a desktop.
const FIRST_USER: u32 = 1000;
/// `nobody`.
const NOBODY: u32 = 65534;

const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/bin";
/// How long a session has to end after it was told to.
const STOP_WITHIN: Duration = Duration::from_secs(5);

type Failure = Box<dyn Error>;

pub fn run(directory: &Path, terminal: u8) -> Result<(), Failure> {
    let channel = take_stdin()?;
    match receive(&channel)? {
        ToWorker::Login(login) => log_in(&channel, login, directory, terminal),
        ToWorker::Screen => {
            let ended = open_screen(&channel, directory, terminal);
            tell_end(&channel, ended)
        }
        ToWorker::Open(_) | ToWorker::Stop => Ok(()),
    }
}

/// The connection to the daemon comes as the standard input. PAM modules start programs
/// that inherit that, so something else has to be there.
fn take_stdin() -> io::Result<Channel> {
    let stdin = io::stdin();
    let channel = stdin.as_fd().try_clone_to_owned()?;
    rustix::stdio::dup2_stdin(File::open("/dev/null")?)?;
    Ok(channel.into())
}

fn receive(channel: &Channel) -> Result<ToWorker, ChannelError> {
    loop {
        wait_for(channel.as_fd(), None)?;
        if let Some(message) = channel.receive()? {
            return Ok(message);
        }
    }
}

fn log_in(channel: &Channel, login: Login, directory: &Path, terminal: u8) -> Result<(), Failure> {
    let (mut pam, account) = match check(login, terminal) {
        Ok(checked) => checked,
        Err(reason) => {
            channel.send(&FromWorker::Refused(reason.to_string()))?;
            return Ok(());
        }
    };
    let name = account.name.to_string_lossy().into_owned();
    channel.send(&FromWorker::Accepted(name))?;

    let ToWorker::Open(session) = receive(channel)? else {
        return Ok(());
    };
    // It is part of a variable for PAM, which makes no sense of it.
    let desktop = OsString::from(&session);
    let mut command = Command::new(directory.join("chick-greet-session"));
    command.arg(&session);
    let ended = open(channel, &mut pam, &account, "user", &desktop, command);
    tell_end(channel, ended)
}

/// Checks the password and the account.
fn check(login: Login, terminal: u8) -> Result<(Pam, Account), Failure> {
    let Login { user, password, .. } = login;
    if user.is_empty() {
        return Err("There is no user name".into());
    }
    let service = CString::new(SERVICE)?;
    let mut pam = Pam::start(&service, &CString::new(user)?)?;
    pam.set_tty(&terminal::name(terminal))?;
    // Some modules want to know this from the start.
    describe(&mut pam, "user", terminal)?;
    pam.authenticate(password)?;
    pam.check_account()?;

    // Modules can change the name, so only the one they agreed to counts.
    let account = account::by_name(&pam.user()?)?.ok_or("This user does not exist")?;
    if account.uid < FIRST_USER || account.uid == NOBODY || account.gid == 0 {
        return Err("This user can only log in on a text terminal".into());
    }
    Ok((pam, account))
}

fn open_screen(channel: &Channel, directory: &Path, terminal: u8) -> Result<ExitStatus, Failure> {
    let user = CString::new(SCREEN_USER)?;
    let account = account::by_name(&user)?.ok_or("the user of the login screen is missing")?;
    if account.uid == 0 || account.gid == 0 {
        return Err("the login screen must not run as root".into());
    }
    let service = CString::new(SCREEN_SERVICE)?;
    let mut pam = Pam::start(&service, &user)?;
    pam.set_tty(&terminal::name(terminal))?;
    describe(&mut pam, "greeter", terminal)?;
    // Its rules let it pass without a password.
    pam.check_account()?;

    let mut command = Command::new(directory.join("chick-wm"));
    command
        .args(["--kiosk", "--"])
        .arg(directory.join("chick-greet"))
        .env(SOCKET_VARIABLE, SOCKET)
        // So the settings of the login screen are in /etc/chick.
        .env("XDG_CONFIG_HOME", "/etc");
    let desktop = OsStr::new("chick-greet");
    open(channel, &mut pam, &account, "greeter", desktop, command)
}

/// What `pam_systemd` tells logind about the session, and other modules look at.
fn describe(pam: &mut Pam, class: &str, terminal: u8) -> Result<(), Failure> {
    for (name, value) in [
        ("XDG_SESSION_CLASS", class),
        ("XDG_SESSION_TYPE", "wayland"),
        ("XDG_SEAT", "seat0"),
        ("XDG_VTNR", &terminal.to_string()),
    ] {
        pam.set_variable(&CString::new(format!("{name}={value}"))?)?;
    }
    Ok(())
}

/// Opens a session, runs the program in it as the user, and closes it again.
fn open(
    channel: &Channel,
    pam: &mut Pam,
    account: &Account,
    class: &str,
    desktop: &OsStr,
    mut command: Command,
) -> Result<ExitStatus, Failure> {
    let desktop = desktop.to_string_lossy();
    pam.set_variable(&CString::new(format!("XDG_SESSION_DESKTOP={desktop}"))?)?;
    // Modules can add groups, so this comes before them.
    take_groups(account)?;
    pam.open_session()
        .map_err(|error| format!("cannot open a session: {error}"))?;
    let name = account.name.to_string_lossy();
    tracing::info!("opened a {class} session for {name}");

    let own: Vec<_> = command
        .get_envs()
        .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
        .collect();
    command
        .env_clear()
        .envs(environment(account))
        .envs(pam.variables())
        .envs(own)
        .current_dir("/")
        .stdin(Stdio::null());
    let ended = start_as(&mut command, account)
        .map_err(|error| format!("cannot start {}: {error}", command.get_program().display()))
        .and_then(|child| {
            watch(channel, child).map_err(|error| format!("lost the session: {error}"))
        });

    if let Err(error) = pam.close_session() {
        tracing::warn!("cannot close the session properly: {error}");
    }
    tracing::info!("closed the session of {name}");
    Ok(ended?)
}

/// What every login has. PAM adds to it, and can change it.
fn environment(account: &Account) -> Vec<(&'static str, OsString)> {
    let name = OsString::from(account.name.to_string_lossy().into_owned());
    let mut all = vec![
        ("HOME", account.home.clone().into()),
        ("USER", name.clone()),
        ("LOGNAME", name),
        ("SHELL", account.shell.clone().into()),
        ("PATH", PATH.into()),
    ];
    // systemd gives the language of the system to the daemon.
    all.extend(std::env::var_os("LANG").map(|language| ("LANG", language)));
    all
}

/// Gives this process the groups of the user. Its user stays root.
#[allow(unsafe_code)]
fn take_groups(account: &Account) -> io::Result<()> {
    // SAFETY: the name ends with a zero. No other thread exists.
    match unsafe { libc::initgroups(account.name.as_ptr(), account.gid) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Starts a program that never has any right of root.
#[allow(unsafe_code)]
fn start_as(command: &mut Command, account: &Account) -> io::Result<Child> {
    let (uid, gid) = (account.uid, account.gid);
    let become_user = move || {
        let check = |result| match result {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        };
        // SAFETY: these calls only take numbers, and are allowed between `fork` and
        // `exec`. The groups come from `take_groups`. All three user IDs change, so
        // there is no way back, and with them go all capabilities.
        unsafe {
            check(libc::setsid())?;
            check(libc::setresgid(gid, gid, gid))?;
            check(libc::setresuid(uid, uid, uid))?;
            // Better no session than one with the rights of root.
            if uid == 0 || libc::setuid(0) != -1 || libc::setgid(0) != -1 {
                return Err(io::Error::from_raw_os_error(libc::EPERM));
            }
            // If the worker dies, nobody else would end the desktop, and the next login
            // screen needs the terminal. Changing the user resets this, so it is last.
            check(libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM))?;
        }
        Ok(())
    };
    // SAFETY: the function only makes system calls, and allocates nothing.
    unsafe { command.pre_exec(become_user) };
    command.spawn()
}

/// Waits for the end of the program. Ends it if the daemon says so or is gone.
fn watch(channel: &Channel, mut child: Child) -> io::Result<ExitStatus> {
    let watched = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())
        .map_err(io::Error::from)
        .and_then(|process| {
            let ready = wait(&[Some(process.as_fd()), Some(channel.as_fd())], None)?;
            if ready.first() != Some(&true) {
                // There is only one thing the daemon can say now.
                kill_process(Pid::from_child(&child), Signal::TERM)?;
                wait_for(process.as_fd(), Some(STOP_WITHIN))?;
            }
            Ok(())
        });
    if !matches!(child.try_wait(), Ok(Some(_))) {
        tracing::warn!("the session does not end, using force");
        child.kill()?;
    }
    watched?;
    child.wait()
}

fn tell_end(channel: &Channel, ended: Result<ExitStatus, Failure>) -> Result<(), Failure> {
    let problem = match ended {
        Ok(status) => problem(status),
        Err(error) => {
            tracing::error!("{error}");
            error.to_string()
        }
    };
    match channel.send(&FromWorker::Ended(problem)) {
        // The daemon is gone, and with it the need to know.
        Err(ChannelError::Closed) => Ok(()),
        result => Ok(result?),
    }
}

/// Empty if the session ended the way it should.
fn problem(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(0), _) | (_, Some(libc::SIGTERM | libc::SIGHUP)) => String::new(),
        (Some(code), _) => format!("it ended with exit code {code}"),
        (_, Some(signal)) => format!("it crashed with signal {signal}"),
        _ => "it ended in an unknown way".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explains_bad_ends() {
        let explain = |status| problem(ExitStatus::from_raw(status));
        assert_eq!(explain(0), "");
        assert_eq!(explain(libc::SIGTERM), "");
        assert_eq!(explain(1 << 8), "it ended with exit code 1");
        assert_eq!(explain(libc::SIGSEGV), "it crashed with signal 11");
    }

    #[test]
    fn stops_when_the_daemon_is_gone() {
        let (channel, daemon) = Channel::pair().unwrap();
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        drop(daemon);
        let status = watch(&channel, child).unwrap();
        assert_eq!(status.signal(), Some(libc::SIGTERM));
    }

    #[test]
    fn waits_for_the_end() {
        let (channel, _daemon) = Channel::pair().unwrap();
        let child = Command::new("sh").args(["-c", "exit 3"]).spawn().unwrap();
        assert_eq!(watch(&channel, child).unwrap().code(), Some(3));
    }

    /// Only root can become somebody, and then this must not leave a way back.
    #[test]
    fn never_starts_with_the_rights_of_root() {
        let mut account = account::by_id(0).unwrap().unwrap();
        assert!(start_as(&mut Command::new("true"), &account).is_err());
        if !rustix::process::geteuid().is_root() {
            account.uid = rustix::process::geteuid().as_raw() + 1;
            assert!(start_as(&mut Command::new("true"), &account).is_err());
        }
    }
}
