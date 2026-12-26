//! Wayland compositor and window manager. Replaces: Hyprland, sway, mango.

mod backend;
mod blur;
mod config;
mod cursor;
mod input;
mod ipc;
mod layout;
mod motion;
mod protocols;
mod reload;
mod render;
mod rules;
mod scratchpad;
mod screen;
mod session;
mod shapes;
mod state;
mod xwayland;

use std::error::Error;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use chick_common::logging;
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::Display;

use crate::state::State;

const USAGE: &str = "\
A Wayland compositor that tiles and scrolls. Runs in a window if there is a desktop
already, and otherwise on the virtual terminal it is started from.

Usage: chick-wm [--config FILE] [--session] [COMMAND...]

Runs COMMAND once it is ready.

Options:
  -c, --config FILE  Use this instead of ~/.config/chick/chick-wm.toml
      --session      For login managers: also start the programs in `autostart`, and
                     tell D-Bus and systemd about the desktop
  -h, --help         Show this help
  -V, --version      Show the version

Ctrl+Alt+Shift+Q always quits.";

#[derive(Debug, PartialEq, Eq)]
enum Arguments {
    Run {
        config: Option<PathBuf>,
        session: bool,
        command: Vec<OsString>,
    },
    Help,
    Version,
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Arguments::Run {
            config,
            session,
            command,
        }) => {
            logging::init();
            run(config, session, &command)
        }
        Ok(Arguments::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Arguments::Version) => {
            println!("chick-wm {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chick-wm: {error}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Arguments, String> {
    let mut args = args.into_iter();
    let mut config = None;
    let mut session = false;
    let mut command = Vec::new();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-c" | "--config") => {
                config = Some(args.next().ok_or("--config needs a file")?.into());
            }
            Some("--session") => session = true,
            Some("-h" | "--help") => return Ok(Arguments::Help),
            Some("-V" | "--version") => return Ok(Arguments::Version),
            Some("--") => {
                command.extend(args);
                break;
            }
            Some(option) if option.starts_with('-') => {
                return Err(format!("unknown argument {option:?}, see --help"));
            }
            _ => {
                command.push(arg);
                command.extend(args);
                break;
            }
        }
    }
    Ok(Arguments::Run {
        config,
        session,
        command,
    })
}

fn run(config: Option<PathBuf>, session: bool, command: &[OsString]) -> Result<(), Box<dyn Error>> {
    let path = config;
    let (config, theme) = reload::load(path.as_ref())?;

    let mut event_loop: EventLoop<State> = EventLoop::try_new()?;
    let mut display: Display<State> = Display::new()?;
    let backend = backend::init(&event_loop.handle())?;
    let mut state = State::new(config, theme, &mut display, &event_loop, backend)?;
    state.config_path = path;
    state.find_outputs();
    if state.config.xwayland {
        state.start_xwayland();
    }
    if session {
        state.begin_session();
    }
    if let [program, arguments @ ..] = command {
        state.start(program, arguments);
    }

    // Nothing else may happen for a while, so the first picture cannot wait for it.
    state.redraw();

    let mut failure = None;
    let result = event_loop.run(None, &mut state, |state| {
        // Something happened. Handle what clients sent, then answer.
        let result = display.dispatch_clients(state).and_then(|_| {
            state.popups.cleanup();
            state.redraw();
            state.follow_constraint();
            state.serve_captures();
            state.serve_ipc();
            display.flush_clients()
        });
        if let Err(error) = result {
            failure = Some(error);
            state.stop();
        }
    });
    if session {
        state.end_session();
    }
    result?;
    failure.map_or(Ok(()), |error| Err(error.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Arguments, String> {
        parse_args(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_arguments() {
        assert_eq!(
            parse(&["-c", "a.toml", "foot", "-e", "--help"]),
            Ok(Arguments::Run {
                config: Some("a.toml".into()),
                session: false,
                command: vec!["foot".into(), "-e".into(), "--help".into()],
            })
        );
        assert_eq!(
            parse(&["--session", "--", "-odd"]),
            Ok(Arguments::Run {
                config: None,
                session: true,
                command: vec!["-odd".into()],
            })
        );
        assert_eq!(parse(&["-h"]), Ok(Arguments::Help));
        assert!(parse(&["--config"]).is_err());
        assert!(parse(&["--nope"]).is_err());
    }
}
