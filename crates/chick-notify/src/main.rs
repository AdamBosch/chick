//! Notification daemon. Replaces: mako, dunst.

mod activation;
mod config;
mod icon;
mod layout;
mod markup;
mod popup;
mod service;
mod store;

use std::error::Error;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::time::Instant;

use calloop::RegistrationToken;
use calloop::channel::{Event, channel};
use calloop::ping::make_ping;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use chick_common::config::{ConfigError, load_file};
use chick_common::theme::Theme;
use chick_common::{logging, paths};
use chick_ui::icon::Loader;
use chick_ui::{
    App, BTN_LEFT, BTN_RIGHT, Canvas, CursorIcon, Fonts, Layer, LayerOptions, Margin, Output,
    PointerEvent, PointerKind, SurfaceId, Ui,
};

use crate::activation::Activation;
use crate::config::Config;
use crate::popup::{Stack, Target};
use crate::service::{Request, Shared};
use crate::store::{DEFAULT_ACTION, Reason, Store};

const USAGE: &str = "\
Shows desktop notifications.

Usage: chick-notify [--config FILE]
       chick-notify COMMAND

The first form runs until it is stopped. The second talks to the running one.

Commands:
  dismiss [all]        Close the first notification, or all
  invoke [ACTION]      Use an action of the first notification (default: default)
  restore              Show the last closed notification again
  history              List closed notifications, newest first
  dnd [on|off|toggle]  Set or show do-not-disturb, which hides all but critical ones

Options:
  -c, --config FILE  Use this instead of ~/.config/chick/chick-notify.toml
  -h, --help         Show this help
  -V, --version      Show the version

Send SIGHUP to load the config again.";

struct Notify {
    config_path: PathBuf,
    settings: Settings,
    fonts: Fonts,
    shared: Arc<Shared>,
    /// To the thread that sends D-Bus signals.
    signals: mpsc::Sender<store::Signal>,
    /// Without it, programs may not get the focus.
    activation: Option<Activation>,
    stack: Stack,
    /// `None` while there is nothing to show.
    surface: Option<SurfaceId>,
    pointer: Option<(f64, f64)>,
    /// For the next notification that expires.
    timer: Option<(Instant, RegistrationToken)>,
    /// Why the program had to stop.
    failure: Option<String>,
}

struct Settings {
    config: Config,
    theme: Theme,
}

impl Settings {
    fn load(path: &Path) -> Result<Self, ConfigError> {
        Ok(Self {
            config: load_file(path)?,
            theme: Theme::load()?,
        })
    }

    fn loader(&self) -> Loader {
        Loader {
            size: self.config.icon_size,
            theme: self.config.icon_theme.clone(),
        }
    }
}

impl Notify {
    /// Makes the screen, the timer and the other programs follow the store.
    /// Call it after every change.
    fn sync(&mut self, ui: &mut Ui<Self>) {
        let (visible, deadline, signals) = {
            let mut store = self.shared.store();
            (store.visible(), store.next_deadline(), store.take_signals())
        };
        for signal in signals {
            // The thread only ends with the program.
            let _ = self.signals.send(signal);
        }
        self.set_timer(ui, deadline);

        let Settings { config, theme } = &self.settings;
        let outputs = ui.outputs();
        let wanted = |output: &&Output| config.output.is_some() && output.name == config.output;
        let output = outputs.iter().find(wanted);
        // If the compositor chooses, it has to fit on any of them.
        let heights = outputs.iter().map(|output| output.size.1);
        let height = output.map(|output| output.size.1).or(heights.min());
        let space = height.unwrap_or(0) as f32 - 2.0 * config.margin as f32;
        (self.stack).update(&visible, config, theme, &mut self.fonts, space);

        let size = (config.width, self.stack.height());
        match self.surface {
            Some(surface) if size.1 == 0 => {
                ui.close(surface);
                self.surface = None;
                self.pointer = None;
            }
            Some(surface) => {
                if ui.surface_size(surface) != Some(size) {
                    ui.resize(surface, size);
                }
                ui.redraw(surface);
            }
            // Without an output it would be closed at once. It is shown when
            // there is one again.
            None if size.1 > 0 && !outputs.is_empty() => {
                let margin = config.margin as i32;
                self.surface = ui.layer_surface(LayerOptions {
                    output: output.map(|output| output.id),
                    layer: if config.above_fullscreen {
                        Layer::Overlay
                    } else {
                        Layer::Top
                    },
                    anchor: config.position.anchor(),
                    size,
                    margin: Margin {
                        top: margin,
                        right: margin,
                        bottom: margin,
                        left: margin,
                    },
                    ..LayerOptions::new("chick-notify")
                });
            }
            None => {}
        }
        self.update_cursor(ui);
    }

    fn set_timer(&mut self, ui: &Ui<Self>, deadline: Option<Instant>) {
        if self.timer.as_ref().map(|(time, _)| *time) == deadline {
            return;
        }
        if let Some((_, token)) = self.timer.take() {
            ui.loop_handle().remove(token);
        }
        let Some(deadline) = deadline else {
            return;
        };
        let timer = Timer::from_deadline(deadline);
        let inserted = ui.loop_handle().insert_source(timer, |_, _, state| {
            state.app.timer = None;
            state.app.shared.store().expire(Instant::now());
            state.app.sync(&mut state.ui);
            TimeoutAction::Drop
        });
        match inserted {
            Ok(token) => self.timer = Some((deadline, token)),
            Err(error) => tracing::error!("notifications will not expire: {error}"),
        }
    }

    fn target(&self, ui: &Ui<Self>) -> Option<Target<'_>> {
        let (width, height) = ui.surface_size(self.surface?)?;
        self.stack
            .target((width as f32, height as f32), self.pointer?)
    }

    fn update_cursor(&self, ui: &mut Ui<Self>) {
        let Some(surface) = self.surface else {
            return;
        };
        let icon = match self.target(ui) {
            Some(Target::Button(..)) => CursorIcon::Pointer,
            _ => CursorIcon::Default,
        };
        ui.set_cursor(surface, icon);
    }

    fn press(&mut self, ui: &mut Ui<Self>, button: u32) {
        let (id, key) = match self.target(ui) {
            Some(Target::Button(id, key)) => (id, key.to_owned()),
            Some(Target::Card(id)) => (id, DEFAULT_ACTION.to_owned()),
            None => return,
        };
        let has_action = self.shared.store().has_action(id, &key);
        match button {
            BTN_LEFT if has_action => {
                // The notification stays until the token is there, because the
                // compositor only gives one to a surface below the pointer.
                let asked = (self.activation.as_ref().zip(self.surface))
                    .is_some_and(|(activation, surface)| activation.request(ui, surface, id, &key));
                if !asked {
                    self.invoke(ui, id, &key, None);
                }
            }
            BTN_LEFT | BTN_RIGHT => {
                self.shared.store().close(id, Reason::Dismissed);
                self.sync(ui);
            }
            _ => {}
        }
    }

    /// Uses an action, if the notification is still there.
    fn invoke(&mut self, ui: &mut Ui<Self>, id: u32, key: &str, token: Option<String>) {
        self.shared.store().invoke(id, key, token);
        self.sync(ui);
    }

    /// Keeps the current settings if a file has a mistake.
    fn reload(&mut self, ui: &mut Ui<Self>) {
        match Settings::load(&self.config_path) {
            Ok(settings) => {
                tracing::info!("loaded the config again");
                if settings.theme.font != self.settings.theme.font {
                    self.fonts = Fonts::new(&settings.theme.font);
                }
                self.shared.store().set_rules(settings.config.rules());
                self.shared.set_loader(settings.loader());
                self.settings = settings;
                self.stack.clear();
                self.hide(ui);
                self.sync(ui);
            }
            Err(error) => tracing::error!("keeping the old config: {error}"),
        }
    }

    /// Until the next [`sync`](Self::sync), which may choose another place.
    fn hide(&mut self, ui: &mut Ui<Self>) {
        if let Some(surface) = self.surface.take() {
            ui.close(surface);
        }
        self.pointer = None;
    }
}

impl App for Notify {
    fn draw(&mut self, _surface: SurfaceId, canvas: &mut Canvas) {
        let theme = &self.settings.theme;
        (self.stack).draw(canvas, &mut self.fonts, theme, self.pointer);
    }

    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        // It may be the one from the config.
        if output.name.is_some() && output.name == self.settings.config.output {
            self.hide(ui);
        }
        self.sync(ui);
    }

    fn output_changed(&mut self, ui: &mut Ui<Self>, _output: &Output) {
        self.sync(ui);
    }

    fn output_removed(&mut self, ui: &mut Ui<Self>, _output: &Output) {
        self.sync(ui);
    }

    /// Its output is gone, so it moves to another one.
    fn closed(&mut self, ui: &mut Ui<Self>, surface: SurfaceId) {
        if self.surface == Some(surface) {
            self.surface = None;
            self.pointer = None;
            self.sync(ui);
        }
    }

    fn pointer(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: PointerEvent) {
        if self.surface != Some(surface) {
            return;
        }
        let button = |app: &Self, ui: &Ui<Self>| match app.target(ui) {
            Some(Target::Button(id, key)) => Some((id, key.to_owned())),
            _ => None,
        };
        let before = button(self, ui);
        self.pointer = (event.kind != PointerKind::Leave).then_some(event.position);
        // Only buttons show that the pointer is there.
        if button(self, ui) != before {
            ui.redraw(surface);
            self.update_cursor(ui);
        }
        if let PointerKind::Press(button) = event.kind {
            self.press(ui, button);
        }
    }
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Run { config: Option<PathBuf> },
    Request(Request),
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let unknown = |arg: &OsString| format!("unknown argument {arg:?}, see --help");
    let args: Vec<OsString> = args.into_iter().collect();
    let words: Vec<Option<&str>> = args.iter().map(|arg| arg.to_str()).collect();
    let request = match words.as_slice() {
        [Some("dismiss")] => Request::Dismiss { all: false },
        [Some("dismiss"), Some("all")] => Request::Dismiss { all: true },
        [Some("invoke")] => Request::Invoke(store::DEFAULT_ACTION.into()),
        [Some("invoke"), Some(key)] => Request::Invoke((*key).into()),
        [Some("restore")] => Request::Restore,
        [Some("history")] => Request::History,
        [Some("dnd")] => Request::DoNotDisturb(None),
        [Some("dnd"), Some(value @ ("on" | "off" | "toggle"))] => {
            Request::DoNotDisturb(Some((*value).into()))
        }
        [
            Some("dismiss" | "invoke" | "restore" | "history" | "dnd"),
            ..,
        ] => {
            return Err(unknown(&args[args.len() - 1]));
        }
        _ => {
            let mut config = None;
            let mut args = args.into_iter();
            while let Some(arg) = args.next() {
                match arg.to_str() {
                    Some("-c" | "--config") => {
                        config = Some(args.next().ok_or("--config needs a file")?.into());
                    }
                    Some("-h" | "--help") => return Ok(Command::Help),
                    Some("-V" | "--version") => return Ok(Command::Version),
                    _ => return Err(unknown(&arg)),
                }
            }
            return Ok(Command::Run { config });
        }
    };
    Ok(Command::Request(request))
}

fn run(config: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    let config_path = match config {
        Some(path) => path,
        None => paths::config_dir()?.join("chick-notify.toml"),
    };
    let settings = Settings::load(&config_path)?;

    let notify = chick_ui::run(|ui: &mut Ui<Notify>| {
        let signals = Signals::new(&[Signal::SIGHUP, Signal::SIGINT, Signal::SIGTERM])?;
        ui.loop_handle()
            .insert_source(signals, |event, _, state| match event.signal() {
                Signal::SIGHUP => state.app.reload(&mut state.ui),
                _ => state.ui.exit(),
            })
            .map_err(|error| error.error)?;

        let (changed, changes) = make_ping()?;
        ui.loop_handle()
            .insert_source(changes, |_, _, state| state.app.sync(&mut state.ui))
            .map_err(|error| error.error)?;

        let fonts = Fonts::new(&settings.theme.font);
        let store = Store::new(settings.config.rules());
        let shared = Arc::new(Shared::new(store, settings.loader(), changed));
        // Last, because programs send notifications as soon as it has the name.
        let connection = service::start(&shared)?;

        // Threads, because writing to the bus may block.
        let (signals, to_send) = mpsc::channel();
        let sender = connection.clone();
        let send = move || {
            for signal in to_send {
                service::send(&sender, signal);
            }
        };
        (std::thread::Builder::new().name("signals".into())).spawn(send)?;

        let (lost, on_lost) = channel::<()>();
        let watch = move || {
            zbus::block_on(connection.closed());
            // Dropping it is the message.
            drop(lost);
        };
        (std::thread::Builder::new().name("bus".into())).spawn(watch)?;
        ui.loop_handle()
            .insert_source(on_lost, |event, (), state| {
                if let Event::Closed = event {
                    state.app.failure = Some("lost the connection to the D-Bus".into());
                    state.ui.exit();
                }
            })
            .map_err(|error| error.error)?;

        Ok::<_, Box<dyn Error>>(Notify {
            config_path,
            settings,
            fonts,
            shared,
            signals,
            activation: Activation::new(ui),
            stack: Stack::default(),
            surface: None,
            pointer: None,
            timer: None,
            failure: None,
        })
    })?;
    match notify.failure {
        Some(message) => Err(message.into()),
        None => Ok(()),
    }
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run { config }) => {
            logging::init();
            run(config)
        }
        Ok(Command::Request(request)) => service::request(request)
            .map(|text| {
                // Fails if the reader has seen enough, such as `head`.
                let _ = std::io::stdout().write_all(text.as_bytes());
            })
            .map_err(Into::into),
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Command::Version) => {
            println!("chick-notify {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chick-notify: {error}");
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
        assert_eq!(parse(&[]), Ok(Command::Run { config: None }));
        let config = Some("a.toml".into());
        assert_eq!(parse(&["-c", "a.toml"]), Ok(Command::Run { config }));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        let request = |args| match parse(args) {
            Ok(Command::Request(request)) => request,
            other => panic!("{args:?}: {other:?}"),
        };
        assert_eq!(request(&["dismiss"]), Request::Dismiss { all: false });
        assert_eq!(request(&["dismiss", "all"]), Request::Dismiss { all: true });
        assert_eq!(request(&["invoke"]), Request::Invoke("default".into()));
        assert_eq!(request(&["invoke", "x"]), Request::Invoke("x".into()));
        assert_eq!(request(&["dnd"]), Request::DoNotDisturb(None));
        let on = Request::DoNotDisturb(Some("on".into()));
        assert_eq!(request(&["dnd", "on"]), on);
        for bad in [
            &["dismiss", "x"][..],
            &["dnd", "maybe"],
            &["history", "x"],
            &["--config"],
            &["x"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
