//! Command-line control for chick-wm. Replaces: hyprctl, swaymsg.

mod text;

use std::error::Error;
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

use chick_ipc::{Action, Client, ClientError, EventKind, encode};

const USAGE: &str = "\
Controls chick-wm, and shows what it is doing.

Usage: chickctl version|outputs|workspaces|windows [--json]
       chickctl dispatch ACTION...
       chickctl reload
       chickctl subscribe [--json] [EVENT...]

version      The version of the chick-wm that is running
outputs      The monitors
workspaces   The workspaces, and their layouts
windows      The open windows, and what window rules can match
dispatch     Do what a key binding can do, see below
reload       Read the config again. Fails if it has a mistake
subscribe    Print each EVENT until stopped, starting with the current state:
             mode, keyboard_layout, workspaces, config_reload. Without any, all

  -j, --json     Print JSON, on one line for each answer or event
  -h, --help
  -V, --version  The version of chickctl itself

Exit codes:
  0  It worked
  1  chick-wm refused, or something else went wrong
  2  The command line is wrong
  3  chick-wm is not running, or it ended while waiting for it

It talks to the chick-wm of WAYLAND_DISPLAY.";

const FAILED: u8 = 1;
const WRONG_USAGE: u8 = 2;
const NOT_RUNNING: u8 = 3;

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Show(Topic, Format),
    Dispatch(Action),
    Subscribe(Vec<EventKind>, Format),
    Help,
    Version,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Topic {
    Version,
    Outputs,
    Workspaces,
    Windows,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Format {
    Text,
    Json,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let args: Result<Vec<String>, _> = args.into_iter().map(OsString::into_string).collect();
    let args = args.map_err(|arg| format!("{arg:?} is not valid UTF-8"))?;
    let (command, rest) = args.split_first().ok_or("expected a command, see --help")?;

    if command == "dispatch" {
        return match rest.first().map(String::as_str) {
            Some("-h" | "--help") => Ok(Command::Help),
            // Everything belongs to the action, such as negative numbers, or the
            // options of a command to run.
            _ => {
                let action = rest.join(" ").parse::<Action>();
                action
                    .map(Command::Dispatch)
                    .map_err(|error| format!("{error}, see --help"))
            }
        };
    }

    let mut format = Format::Text;
    let mut names = Vec::new();
    for arg in rest {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-j" | "--json" => format = Format::Json,
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}, see --help"));
            }
            name => names.push(name),
        }
    }
    let parsed = match command.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::Help),
        "-V" | "--version" => return Ok(Command::Version),
        "subscribe" => {
            let kinds: Result<Vec<EventKind>, _> = names.iter().map(|name| name.parse()).collect();
            let mut kinds = kinds.map_err(|error| error.to_string())?;
            if kinds.is_empty() {
                kinds = EventKind::ALL.to_vec();
            }
            return Ok(Command::Subscribe(kinds, format));
        }
        "reload" if format == Format::Json => return Err("reload has no --json".to_owned()),
        "reload" => Command::Dispatch(Action::Reload),
        "version" => Command::Show(Topic::Version, format),
        "outputs" => Command::Show(Topic::Outputs, format),
        "workspaces" => Command::Show(Topic::Workspaces, format),
        "windows" => Command::Show(Topic::Windows, format),
        _ => return Err(format!("unknown command {command:?}, see --help")),
    };
    match names.first() {
        Some(name) => Err(format!("unexpected argument {name:?}, see --help")),
        None => Ok(parsed),
    }
}

fn run(command: Command) -> Result<(), Box<dyn Error>> {
    let mut output = io::stdout().lock();
    match command {
        Command::Help => {
            writeln!(output, "{USAGE}\n\nActions:")?;
            let rows = Action::HELP.iter();
            let rows = rows.map(|(usage, what)| format!("  {usage}\n      {what}\n"));
            output.write_all(rows.collect::<String>().as_bytes())?;
        }
        Command::Version => writeln!(output, "chickctl {}", env!("CARGO_PKG_VERSION"))?,
        Command::Show(topic, format) => {
            let answer = show(&mut Client::connect()?, topic, format)?;
            output.write_all(answer.as_bytes())?;
        }
        Command::Dispatch(action) => Client::connect()?.dispatch(&action)?,
        Command::Subscribe(kinds, format) => {
            let mut events = Client::connect()?.subscribe(&kinds)?;
            loop {
                let event = events.wait()?;
                let line = match format {
                    Format::Text => text::event(&event),
                    Format::Json => encode(&event)?,
                };
                output.write_all(line.as_bytes())?;
                // It is only flushed by itself at the end of a line.
                output.flush()?;
            }
        }
    }
    output.flush()?;
    Ok(())
}

/// Asks for something, and returns it as whole lines.
fn show(client: &mut Client, topic: Topic, format: Format) -> Result<String, Box<dyn Error>> {
    Ok(match (topic, format) {
        (Topic::Version, Format::Text) => text::version(client.server()),
        (Topic::Version, Format::Json) => encode(client.server())?,
        (Topic::Outputs, Format::Text) => text::outputs(&client.outputs()?),
        (Topic::Outputs, Format::Json) => encode(&client.outputs()?)?,
        (Topic::Workspaces, Format::Text) => text::workspaces(&client.workspaces()?),
        (Topic::Workspaces, Format::Json) => encode(&client.workspaces()?)?,
        (Topic::Windows, Format::Text) => text::windows(&client.windows()?),
        (Topic::Windows, Format::Json) => encode(&client.windows()?)?,
    })
}

/// Whoever read the output has seen enough, such as `head`.
fn is_closed_output(error: &(dyn Error + 'static)) -> bool {
    let error = error.downcast_ref::<io::Error>();
    error.is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
}

fn exit_code(error: &(dyn Error + 'static)) -> u8 {
    match error.downcast_ref() {
        Some(ClientError::NotRunning | ClientError::Closed) => NOT_RUNNING,
        _ => FAILED,
    }
}

fn main() -> ExitCode {
    let (message, code) = match parse_args(std::env::args_os().skip(1)) {
        Err(message) => (message, WRONG_USAGE),
        Ok(command) => match run(command) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(error) if is_closed_output(error.as_ref()) => return ExitCode::SUCCESS,
            Err(error) => (error.to_string(), exit_code(error.as_ref())),
        },
    };
    // Nobody may be there to read it, which is no reason to panic.
    let _ = writeln!(io::stderr(), "chickctl: {message}");
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(OsString::from))
    }

    fn dispatch(action: &str) -> Result<Command, String> {
        Ok(Command::Dispatch(action.parse().unwrap()))
    }

    #[test]
    fn parses_questions() {
        for (name, topic) in [
            ("version", Topic::Version),
            ("outputs", Topic::Outputs),
            ("workspaces", Topic::Workspaces),
            ("windows", Topic::Windows),
        ] {
            assert_eq!(parse(&[name]), Ok(Command::Show(topic, Format::Text)));
            let json = Ok(Command::Show(topic, Format::Json));
            assert_eq!(parse(&[name, "--json"]), json);
            assert_eq!(parse(&[name, "-j"]), json);
        }
        assert_eq!(parse(&["--version"]), Ok(Command::Version));
        assert_eq!(parse(&["windows", "--help"]), Ok(Command::Help));
    }

    #[test]
    fn everything_after_dispatch_is_the_action() {
        assert_eq!(
            parse(&["dispatch", "focus", "left"]),
            dispatch("focus left")
        );
        assert_eq!(parse(&["dispatch", "focus left"]), dispatch("focus left"));
        assert_eq!(
            parse(&["dispatch", "resize", "-10", "5"]),
            dispatch("resize -10 5")
        );
        assert_eq!(
            parse(&["dispatch", "spawn", "kitty", "--help", "--json"]),
            dispatch("spawn kitty --help --json")
        );
        assert_eq!(parse(&["dispatch", "--help"]), Ok(Command::Help));
        assert_eq!(parse(&["reload"]), dispatch("reload"));
    }

    #[test]
    fn parses_events() {
        let subscribe = |kinds: &[EventKind], format| Ok(Command::Subscribe(kinds.into(), format));
        assert_eq!(
            parse(&["subscribe"]),
            subscribe(&EventKind::ALL, Format::Text)
        );
        assert_eq!(
            parse(&["subscribe", "mode", "--json", "workspaces"]),
            subscribe(&[EventKind::Mode, EventKind::Workspaces], Format::Json)
        );
    }

    #[test]
    fn refuses_wrong_arguments() {
        for bad in [
            &[][..],
            &["fly"],
            &["windows", "3"],
            &["windows", "--nope"],
            &["reload", "now"],
            &["reload", "--json"],
            &["dispatch"],
            &["dispatch", "fly"],
            &["dispatch", "focus"],
            &["subscribe", "weather"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn exit_codes_tell_what_happened() {
        let code = |error: ClientError| exit_code(Box::<dyn Error>::from(error).as_ref());
        assert_eq!(code(ClientError::NotRunning), NOT_RUNNING);
        assert_eq!(code(ClientError::Closed), NOT_RUNNING);
        assert_eq!(code(ClientError::Refused("no".into())), FAILED);
        assert_eq!(code(ClientError::TimedOut), FAILED);
    }
}
