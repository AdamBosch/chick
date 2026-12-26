//! Idle daemon. Replaces: hypridle, swayidle.

mod battery;
mod config;
mod logind;
mod process;
mod session;

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, File, TryLockError};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitCode};

use chick_common::config::load_file;
use chick_common::{logging, paths};
use chick_ui::calloop::generic::Generic;
use chick_ui::calloop::{self, Interest, Mode, PostAction, channel};
use chick_ui::client::protocol::wl_seat::{self, WlSeat};
use chick_ui::client::{Connection, QueueHandle};
use chick_ui::protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use chick_ui::protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::{
    self, ExtIdleNotifierV1,
};
use chick_ui::{App, Canvas, Dispatch2, State, SurfaceId, Ui};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use crate::config::{Config, Listener};
use crate::session::{Action, Event, LockerEvent, Session};

const USAGE: &str = "\
Runs commands after a time without input, and locks the screen before sleep.

Usage: chick-idle [--config FILE]

Options:
  -c, --config FILE  Use this instead of ~/.config/chick/chick-idle.toml
  -h, --help         Show this help
  -V, --version      Show the version

Send SIGHUP to load the config again.";

struct Idle {
    config_path: PathBuf,
    config: Config,
    notifier: ExtIdleNotifierV1,
    seat: WlSeat,
    timeouts: Vec<Timeout>,
    session: Session,
    /// While this is open, the machine waits before it sleeps.
    inhibitor: Option<OwnedFd>,
}

/// A listener the compositor knows about.
struct Timeout {
    listener: Listener,
    notification: ExtIdleNotificationV1,
    /// `on_timeout` ran, so `on_resume` has to follow.
    reached: bool,
}

impl Idle {
    /// Passes the listeners of the config to the compositor.
    fn start_timeouts(&mut self, queue_handle: &QueueHandle<State<Self>>) {
        let listeners = self.config.listeners.iter();
        self.timeouts = listeners
            .map(|listener| Timeout {
                listener: listener.clone(),
                notification: self.notifier.get_idle_notification(
                    // Checked when the config was loaded.
                    listener.timeout.saturating_mul(1000),
                    &self.seat,
                    queue_handle,
                    Notification,
                ),
                reached: false,
            })
            .collect();
    }

    /// Undoes what the timeouts did, such as a dimmed screen.
    fn stop_timeouts(&mut self, ui: &Ui<Self>) {
        for timeout in std::mem::take(&mut self.timeouts) {
            timeout.notification.destroy();
            if timeout.reached {
                run_command(ui, &timeout.listener.on_resume);
            }
        }
    }

    fn idled(&mut self, ui: &Ui<Self>, notification: &ExtIdleNotificationV1) {
        // Not found if it belongs to an old config.
        let mut timeouts = self.timeouts.iter_mut();
        let Some(timeout) = timeouts.find(|t| t.notification == *notification) else {
            return;
        };
        let listener = &timeout.listener;
        if listener.only_on_battery && !battery::on_battery() {
            tracing::debug!("idle for {} s, but not on battery", listener.timeout);
            return;
        }
        tracing::debug!("idle for {} s", listener.timeout);
        timeout.reached = true;
        run_command(ui, &listener.on_timeout);
    }

    fn resumed(&mut self, ui: &Ui<Self>, notification: &ExtIdleNotificationV1) {
        let mut timeouts = self.timeouts.iter_mut();
        let timeout = timeouts.find(|t| t.notification == *notification);
        if let Some(timeout) = timeout
            && std::mem::take(&mut timeout.reached)
        {
            tracing::debug!("active again after {} s", timeout.listener.timeout);
            run_command(ui, &timeout.listener.on_resume);
        }
    }

    /// Keeps the current config if the new one has a mistake.
    fn reload(&mut self, ui: &Ui<Self>) {
        match load_file(&self.config_path) {
            Ok(config) => {
                tracing::info!("loaded the config again");
                self.stop_timeouts(ui);
                self.config = config;
                self.start_timeouts(ui.queue_handle());
            }
            Err(error) => tracing::error!("keeping the old config: {error}"),
        }
    }

    fn logind(&mut self, ui: &Ui<Self>, event: logind::Event) {
        tracing::debug!("from logind: {event:?}");
        match event {
            logind::Event::Inhibitor(inhibitor) => self.inhibitor = Some(inhibitor),
            logind::Event::Lock => self.handle(ui, Event::Lock),
            logind::Event::Unlock => run_command(ui, &self.config.on_unlock),
            logind::Event::Sleep => self.handle(ui, Event::Sleep),
            logind::Event::Wake => {
                if self.session.holds_sleep() {
                    tracing::warn!(
                        "the machine did not wait for the locker and `before_sleep`: \
                         they took longer than InhibitDelayMaxSec of logind"
                    );
                }
                self.handle(ui, Event::Wake);
            }
        }
    }

    fn handle(&mut self, ui: &Ui<Self>, event: Event) {
        for action in self.session.handle(event) {
            tracing::debug!("{event:?}: {action:?}");
            match action {
                Action::StartLocker(id) => self.start_locker(ui, id),
                Action::BeforeSleep(id) => self.before_sleep(ui, id),
                Action::AfterSleep => run_command(ui, &self.config.after_sleep),
                Action::Release => self.inhibitor = None,
            }
        }
    }

    fn before_sleep(&mut self, ui: &Ui<Self>, id: u32) {
        let command = &self.config.before_sleep;
        let result = match command.is_empty() {
            true => Ok(false),
            false => process::spawn(command).and_then(|(child, ended)| {
                when_ended(ui, command.clone(), child, ended, move |state, _| {
                    state.app.handle(&state.ui, Event::HookEnded(id));
                })?;
                Ok(true)
            }),
        };
        let started = result.unwrap_or_else(|error| {
            tracing::error!("cannot run `{command}`: {error}");
            false
        });
        if !started {
            self.handle(ui, Event::HookEnded(id));
        }
    }

    fn start_locker(&mut self, ui: &Ui<Self>, id: u32) {
        let command = &self.config.lock;
        if command.is_empty() {
            tracing::debug!("not locking: no `lock` command is set");
        } else {
            match watch_locker(ui, command, id) {
                Ok(()) => return,
                Err(error) => tracing::error!("cannot run `{command}`: {error}"),
            }
        }
        self.handle(ui, Event::Locker(id, LockerEvent::Exited(false)));
    }
}

fn watch_locker(ui: &Ui<Idle>, command: &str, id: u32) -> io::Result<()> {
    let (child, ended, ready) = process::spawn_locker(command)?;
    let source = Generic::new(ready, Interest::READ, Mode::Level);
    let handle = ui.loop_handle();
    let token = handle.insert_source(source, move |_, ready, state| {
        let mut buffer = [0; 16];
        let event = match rustix::io::read(&*ready, &mut buffer) {
            Ok(0) => LockerEvent::Closed,
            Ok(length) if buffer[..length].contains(&b'\n') => LockerEvent::Ready,
            Ok(_) | Err(rustix::io::Errno::INTR) => return Ok(PostAction::Continue),
            Err(error) => {
                tracing::error!("cannot hear from the locker: {error}");
                LockerEvent::Closed
            }
        };
        state.app.handle(&state.ui, Event::Locker(id, event));
        Ok(match event {
            LockerEvent::Closed => PostAction::Remove,
            _ => PostAction::Continue,
        })
    });
    let token = token.map_err(|error| io::Error::other(error.error))?;
    let watched = when_ended(ui, command.into(), child, ended, move |state, success| {
        let event = LockerEvent::Exited(success);
        state.app.handle(&state.ui, Event::Locker(id, event));
    });
    if watched.is_err() {
        handle.remove(token);
    }
    watched
}

/// Runs a command that nothing waits for. An empty one does nothing.
fn run_command(ui: &Ui<Idle>, command: &str) {
    if command.is_empty() {
        return;
    }
    tracing::debug!("running `{command}`");
    let result = process::spawn(command)
        .and_then(|(child, ended)| when_ended(ui, command.into(), child, ended, |_, _| {}));
    if let Err(error) = result {
        tracing::error!("cannot run `{command}`: {error}");
    }
}

/// Calls `then` with whether the command was successful.
fn when_ended(
    ui: &Ui<Idle>,
    command: String,
    mut child: Child,
    ended: OwnedFd,
    then: impl Fn(&mut State<Idle>, bool) + 'static,
) -> io::Result<()> {
    let source = Generic::new(ended, Interest::READ, Mode::Level);
    let inserted = ui.loop_handle().insert_source(source, move |_, _, state| {
        let Some(status) = child.try_wait()? else {
            return Ok(PostAction::Continue);
        };
        if !status.success() {
            tracing::warn!("`{command}` failed: {status}");
        }
        then(state, status.success());
        Ok(PostAction::Remove)
    });
    inserted.map_err(|error| io::Error::other(error.error))?;
    Ok(())
}

impl App for Idle {
    fn draw(&mut self, _surface: SurfaceId, _canvas: &mut Canvas) {}
}

struct Notification;

impl Dispatch2<ExtIdleNotificationV1, State<Idle>> for Notification {
    fn event(
        &self,
        state: &mut State<Idle>,
        notification: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &Connection,
        _: &QueueHandle<State<Idle>>,
    ) {
        let State { app, ui } = state;
        match event {
            ext_idle_notification_v1::Event::Idled => app.idled(ui, notification),
            ext_idle_notification_v1::Event::Resumed => app.resumed(ui, notification),
            _ => {}
        }
    }
}

/// For objects whose events do not matter here.
struct NoEvents;

impl Dispatch2<ExtIdleNotifierV1, State<Idle>> for NoEvents {
    fn event(
        &self,
        _: &mut State<Idle>,
        _: &ExtIdleNotifierV1,
        _: ext_idle_notifier_v1::Event,
        _: &Connection,
        _: &QueueHandle<State<Idle>>,
    ) {
    }
}

impl Dispatch2<WlSeat, State<Idle>> for NoEvents {
    fn event(
        &self,
        _: &mut State<Idle>,
        _: &WlSeat,
        _: wl_seat::Event,
        _: &Connection,
        _: &QueueHandle<State<Idle>>,
    ) {
    }
}

/// Calls `then` for these signals.
fn on_signal(
    ui: &Ui<Idle>,
    signals: &[i32],
    then: impl Fn(&mut State<Idle>) + 'static,
) -> Result<(), Box<dyn Error>> {
    let (receiver, sender) = UnixStream::pair()?;
    receiver.set_nonblocking(true)?;
    for &signal in signals {
        signal_hook::low_level::pipe::register(signal, sender.try_clone()?)?;
    }
    let source = Generic::new(receiver, Interest::READ, Mode::Level);
    let inserted = ui
        .loop_handle()
        .insert_source(source, move |_, receiver, state| {
            // Many signals at once count as one.
            match rustix::io::read(&*receiver, &mut [0; 64]) {
                Ok(_) => then(state),
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
            Ok(PostAction::Continue)
        });
    inserted.map_err(|error| error.error)?;
    Ok(())
}

/// Makes sure that only one copy runs in a session, because two would start
/// two lockers. Keep the file open.
fn claim_session() -> Result<File, Box<dyn Error>> {
    let directory = paths::runtime_dir()?;
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700).create(&directory)?;
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
    let file = File::create(directory.join(lock_name(&display)))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err("already running in this session".into()),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn lock_name(display: &OsStr) -> String {
    // It may also be a full path.
    let name = Path::new(display).file_name();
    let name = name.unwrap_or(OsStr::new("wayland-0")).to_string_lossy();
    format!("chick-idle-{name}.lock")
}

fn run(config: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    let config_path = match config {
        Some(path) => path,
        None => paths::config_dir()?.join("chick-idle.toml"),
    };
    let config: Config = load_file(&config_path)?;
    let _claim = claim_session()?;

    chick_ui::run(|ui: &mut Ui<Idle>| {
        let notifier = (ui.globals().bind(ui.queue_handle(), 1..=1, NoEvents))
            .map_err(|_| chick_ui::Error::Unsupported("ext-idle-notify-v1"))?;
        let seat = (ui.globals().bind(ui.queue_handle(), 1..=1, NoEvents))
            .map_err(|_| chick_ui::Error::Unsupported("wl_seat"))?;

        on_signal(ui, &[SIGHUP], |state| state.app.reload(&state.ui))?;
        on_signal(ui, &[SIGINT, SIGTERM], |state| {
            state.app.stop_timeouts(&state.ui);
            state.ui.exit();
        })?;
        ui.loop_handle()
            .insert_source(logind::listen()?, |event, _, state| {
                match event {
                    channel::Event::Msg(event) => state.app.logind(&state.ui, event),
                    // Do not hold up a sleep that we will not hear about.
                    channel::Event::Closed => state.app.inhibitor = None,
                }
            })
            .map_err(|error: calloop::InsertError<_>| error.error)?;

        let mut idle = Idle {
            config_path,
            config,
            notifier,
            seat,
            timeouts: Vec::new(),
            session: Session::default(),
            inhibitor: None,
        };
        idle.start_timeouts(ui.queue_handle());
        Ok::<_, Box<dyn Error>>(idle)
    })?;
    Ok(())
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Run { config: Option<PathBuf> },
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut config = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-c" | "--config") => {
                config = Some(args.next().ok_or("--config needs a file")?.into());
            }
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-V" | "--version") => return Ok(Command::Version),
            _ => return Err(format!("unknown argument {arg:?}, see --help")),
        }
    }
    Ok(Command::Run { config })
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run { config }) => {
            logging::init();
            run(config)
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Command::Version) => {
            println!("chick-idle {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chick-idle: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_command_line() {
        let parse = |args: &[&str]| parse_args(args.iter().map(Into::into));
        assert_eq!(parse(&[]), Ok(Command::Run { config: None }));
        let config = Some("a.toml".into());
        assert_eq!(parse(&["-c", "a.toml"]), Ok(Command::Run { config }));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        assert!(parse(&["--config"]).is_err());
        assert!(parse(&["lock"]).is_err());
    }

    #[test]
    fn names_the_lock_file_after_the_display() {
        for display in ["wayland-1", "/run/user/1000/wayland-1"] {
            let name = lock_name(OsStr::new(display));
            assert_eq!(name, "chick-idle-wayland-1.lock");
        }
    }
}
