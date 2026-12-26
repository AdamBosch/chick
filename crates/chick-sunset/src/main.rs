//! Night light daemon. Replaces: hyprsunset, gammastep.

mod color;
mod remote;
mod schedule;
mod timer;

use std::collections::HashMap;
use std::error::Error;
use std::ffi::OsString;
use std::io::{self, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::{Interest, Mode, PostAction};
use chick_common::config::load_file;
use chick_common::{logging, paths};
use chick_ui::client::{Connection, Proxy, QueueHandle};
use chick_ui::protocols_wlr::gamma_control::v1::client::zwlr_gamma_control_manager_v1::{
    self, ZwlrGammaControlManagerV1,
};
use chick_ui::protocols_wlr::gamma_control::v1::client::zwlr_gamma_control_v1::{
    self, ZwlrGammaControlV1,
};
use chick_ui::{App, Canvas, Dispatch2, Output, OutputId, State, SurfaceId, Ui};
use jiff::ZonedDateTime;
use rustix::fs::{MemfdFlags, memfd_create};

use crate::color::Look;
use crate::remote::{Control, Listener};
use crate::schedule::Schedule;
use crate::timer::WallTimer;

const USAGE: &str = "\
Makes the screen warmer at night.

Usage: chick-sunset [--config FILE] [--set VALUE]
       chick-sunset set VALUE

The first form runs until it is stopped. The second changes the running one.

VALUE is one of:
  1700 to 10000      Keep this temperature in kelvin (6500 is normal)
  off                Keep normal colours
  auto               Follow the schedule again

Options:
  -c, --config FILE  Use this instead of ~/.config/chick/chick-sunset.toml
  -s, --set VALUE    Start with this instead of the schedule
  -h, --help         Show this help
  -V, --version      Show the version

Send SIGHUP to load the config again.";

/// More than any real hardware has. Limits the memory a compositor can ask for.
const LARGEST_RAMP: u32 = 1 << 16;

struct Sunset {
    config_path: PathBuf,
    schedule: Schedule,
    control: Control,
    timer: Rc<WallTimer>,
    manager: ZwlrGammaControlManagerV1,
    screens: HashMap<OutputId, Screen>,
    /// Whether any output could be controlled so far.
    worked: bool,
    /// Why the program had to stop.
    failure: Option<String>,
}

/// An output whose gamma is, or is about to be, controlled by this program.
struct Screen {
    name: String,
    gamma: ZwlrGammaControlV1,
    /// The length of one ramp. `None` until the compositor has told.
    size: Option<usize>,
    /// What was sent last.
    look: Option<Look>,
}

impl Screen {
    fn show(&mut self, look: Look) {
        let Some(size) = self.size else {
            return;
        };
        if self.look == Some(look) {
            return;
        }
        match table_file(&look.table(size)) {
            Ok(file) => {
                self.gamma.set_gamma(file.as_fd());
                self.look = Some(look);
            }
            Err(error) => tracing::error!("cannot create a gamma table: {error}"),
        }
    }
}

/// Puts a gamma table in memory that the compositor can read.
fn table_file(table: &[u16]) -> io::Result<OwnedFd> {
    let bytes: Vec<u8> = table.iter().flat_map(|value| value.to_ne_bytes()).collect();
    let mut file = std::fs::File::from(memfd_create("chick-sunset", MemfdFlags::CLOEXEC)?);
    file.write_all(&bytes)?;
    // The position is shared with the compositor, which may read from there.
    io::Seek::rewind(&mut file)?;
    Ok(file.into())
}

impl Sunset {
    /// Shows what belongs to this moment, and sets the timer for the next one.
    fn update(&mut self) -> io::Result<()> {
        loop {
            let step = self.schedule.at(&ZonedDateTime::now());
            let look = self.control.apply(step.look);
            tracing::debug!("{look:?} until {}", step.until);
            for screen in self.screens.values_mut() {
                screen.show(look);
            }
            if self.timer.set(step.until)? {
                return Ok(());
            }
            // The clock was changed just now, so look at it again.
        }
    }

    /// Like [`update`](Self::update), for callbacks that cannot return errors.
    fn update_or_exit(&mut self, ui: &mut Ui<Self>) {
        if let Err(error) = self.update() {
            self.failure = Some(format!("cannot set the timer: {error}"));
            ui.exit();
        }
    }

    /// Asks for control of an output, unless there already is.
    fn take(&mut self, ui: &Ui<Self>, output: &Output) {
        if self.screens.contains_key(&output.id) {
            return;
        }
        let Some(wl_output) = ui.wl_output(output.id) else {
            return;
        };
        let listener = Gamma(output.id);
        let gamma = (self.manager).get_gamma_control(&wl_output, ui.queue_handle(), listener);
        let screen = Screen {
            name: output.name.clone().unwrap_or("an unnamed output".into()),
            gamma,
            size: None,
            look: None,
        };
        self.screens.insert(output.id, screen);
    }

    /// The compositor does not let us control an output, or not any more.
    fn lost(&mut self, ui: &mut Ui<Self>, id: OutputId) {
        let Some(screen) = self.screens.remove(&id) else {
            return;
        };
        screen.gamma.destroy();
        let message = format!(
            "cannot control the colours of {}: either another night light \
             (such as wlsunset, gammastep or hyprsunset) is running, or the output does \
             not support it",
            screen.name
        );
        if !self.worked && self.screens.is_empty() {
            self.failure = Some(message);
            ui.exit();
        } else {
            tracing::warn!("{message}");
        }
    }

    /// Keeps the current schedule if the config has a mistake.
    fn reload(&mut self, ui: &mut Ui<Self>) {
        match load_file(&self.config_path) {
            Ok(schedule) => {
                tracing::info!("loaded the config again");
                self.schedule = schedule;
            }
            Err(error) => tracing::error!("keeping the old config: {error}"),
        }
        // The program that had them may be gone.
        for output in ui.outputs() {
            self.take(ui, &output);
        }
        self.update_or_exit(ui);
    }

    fn receive(&mut self, ui: &mut Ui<Self>, listener: &Listener) -> io::Result<()> {
        while let Some(message) = listener.receive()? {
            match message {
                Ok(control) => {
                    tracing::info!("set to {control}");
                    self.control = control;
                }
                Err(error) => tracing::warn!("ignoring a message: {error}"),
            }
        }
        self.update_or_exit(ui);
        Ok(())
    }
}

impl App for Sunset {
    fn draw(&mut self, _surface: SurfaceId, _canvas: &mut Canvas) {}

    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        self.take(ui, output);
    }

    fn output_removed(&mut self, _ui: &mut Ui<Self>, output: &Output) {
        if let Some(screen) = self.screens.remove(&output.id) {
            screen.gamma.destroy();
        }
    }
}

/// Receives the events of the gamma control of one output.
struct Gamma(OutputId);

impl Dispatch2<ZwlrGammaControlV1, State<Sunset>> for Gamma {
    fn event(
        &self,
        state: &mut State<Sunset>,
        gamma: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        _: &Connection,
        _: &QueueHandle<State<Sunset>>,
    ) {
        let State { app, ui } = state;
        // Ignore a control that was already given up.
        let screen = app.screens.get_mut(&self.0);
        let Some(screen) = screen.filter(|screen| screen.gamma.id() == gamma.id()) else {
            return;
        };
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } if size <= LARGEST_RAMP => {
                tracing::debug!("{} has {size} gamma steps", screen.name);
                screen.size = Some(size as usize);
                screen.look = None;
                app.worked = true;
                app.update_or_exit(ui);
            }
            zwlr_gamma_control_v1::Event::GammaSize { .. }
            | zwlr_gamma_control_v1::Event::Failed => app.lost(ui, self.0),
            _ => {}
        }
    }
}

/// The manager has no events.
struct Manager;

impl Dispatch2<ZwlrGammaControlManagerV1, State<Sunset>> for Manager {
    fn event(
        &self,
        _: &mut State<Sunset>,
        _: &ZwlrGammaControlManagerV1,
        _: zwlr_gamma_control_manager_v1::Event,
        _: &Connection,
        _: &QueueHandle<State<Sunset>>,
    ) {
    }
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Run {
        config: Option<PathBuf>,
        control: Control,
    },
    Set(Control),
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    fn value(args: &mut impl Iterator<Item = OsString>, name: &str) -> Result<Control, String> {
        let value = args.next().ok_or(format!("{name} needs a value"))?;
        value.to_string_lossy().parse()
    }

    let mut args = args.into_iter().peekable();
    if args.next_if(|arg| arg == "set").is_some() {
        let control = value(&mut args, "set")?;
        return match args.next() {
            None => Ok(Command::Set(control)),
            Some(arg) => Err(format!("unknown argument {arg:?}, see --help")),
        };
    }

    let (mut config, mut control) = (None, Control::Auto);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-c" | "--config") => {
                config = Some(args.next().ok_or("--config needs a file")?.into());
            }
            Some("-s" | "--set") => control = value(&mut args, "--set")?,
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-V" | "--version") => return Ok(Command::Version),
            _ => return Err(format!("unknown argument {arg:?}, see --help")),
        }
    }
    Ok(Command::Run { config, control })
}

/// `None` if there can be no socket. The schedule works without it.
fn listen() -> Result<Option<Listener>, Box<dyn Error>> {
    let error: Box<dyn Error> = match remote::socket_path() {
        Ok(path) => match Listener::new(path) {
            Ok(listener) => return Ok(Some(listener)),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                return Err("already running in this session".into());
            }
            Err(error) => error.into(),
        },
        Err(error) => error.into(),
    };
    tracing::warn!("`chick-sunset set` will not work: {error}");
    Ok(None)
}

fn run(config: Option<PathBuf>, control: Control) -> Result<(), Box<dyn Error>> {
    let config_path = match config {
        Some(path) => path,
        None => paths::config_dir()?.join("chick-sunset.toml"),
    };
    let schedule = load_file(&config_path)?;
    let listener = listen()?;

    // The compositor restores the colours when the connection closes, so that
    // needs no code, and also works after a crash.
    let sunset = chick_ui::run(|ui: &mut Ui<Sunset>| {
        let manager = (ui.globals().bind(ui.queue_handle(), 1..=1, Manager))
            .map_err(|_| chick_ui::Error::Unsupported("wlr-gamma-control-unstable-v1"))?;

        let signals = Signals::new(&[Signal::SIGHUP, Signal::SIGINT, Signal::SIGTERM])?;
        ui.loop_handle()
            .insert_source(signals, |event, _, state| match event.signal() {
                Signal::SIGHUP => state.app.reload(&mut state.ui),
                _ => state.ui.exit(),
            })
            .map_err(|error| error.error)?;

        let timer = Rc::new(WallTimer::new()?);
        let source = Generic::new(timer.clone(), Interest::READ, Mode::Level);
        ui.loop_handle()
            .insert_source(source, |_, timer, state| {
                timer.clear()?;
                state.app.update_or_exit(&mut state.ui);
                Ok(PostAction::Continue)
            })
            .map_err(|error| error.error)?;

        if let Some(listener) = listener {
            let source = Generic::new(listener, Interest::READ, Mode::Level);
            ui.loop_handle()
                .insert_source(source, |_, listener, state| {
                    state.app.receive(&mut state.ui, listener)?;
                    Ok(PostAction::Continue)
                })
                .map_err(|error| error.error)?;
        }

        Ok::<_, Box<dyn Error>>(Sunset {
            config_path,
            schedule,
            control,
            timer,
            manager,
            screens: HashMap::new(),
            worked: false,
            failure: None,
        })
    })?;
    match sunset.failure {
        Some(message) => Err(message.into()),
        None => Ok(()),
    }
}

fn set(control: Control) -> Result<(), Box<dyn Error>> {
    Ok(remote::send(&remote::socket_path()?, control)?)
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run { config, control }) => {
            logging::init();
            run(config, control)
        }
        Ok(Command::Set(control)) => set(control),
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Command::Version) => {
            println!("chick-sunset {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chick-sunset: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(Into::into))
    }

    #[test]
    fn reads_the_command_line() {
        let run = |config: Option<&str>, control| Command::Run {
            config: config.map(PathBuf::from),
            control,
        };
        assert_eq!(parse(&[]), Ok(run(None, Control::Auto)));
        let warm = Control::Temperature(3500);
        let args = ["-c", "a.toml", "--set", "3500"];
        assert_eq!(parse(&args), Ok(run(Some("a.toml"), warm)));
        assert_eq!(parse(&["set", "3500"]), Ok(Command::Set(warm)));
        assert_eq!(parse(&["set", "auto"]), Ok(Command::Set(Control::Auto)));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        for bad in [
            &["set"][..],
            &["set", "off", "x"],
            &["set", "5"],
            &["--config"],
            &["off"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
