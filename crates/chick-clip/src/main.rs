//! Clipboard tools and history. Replaces: wl-clipboard, cliphist.

mod client;
mod copy;
mod history;
mod mime;
mod paste;
mod watch;

use std::error::Error;
use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use chick_common::{config, logging};

use crate::client::Selection;
use crate::copy::Contents;
use crate::history::{History, Limits, parse_id};

const USAGE: &str = "\
Copies, pastes, and remembers what was copied.

Usage: chick-clip copy [OPTIONS] [TEXT...]
       chick-clip paste [OPTIONS]
       chick-clip watch [--config FILE]
       chick-clip list
       chick-clip pick [--primary] [ID]
       chick-clip delete [ID... | --all]

copy     Copy TEXT, or else the standard input
  -t, --type TYPE      Its MIME type, instead of guessing it
  -p, --primary        Use the primary selection (middle mouse button)
  -n, --trim-newline   Leave out a line break at the end
  -s, --sensitive      Ask clipboard histories not to keep it
  -f, --foreground     Stay in the foreground until something else is copied
  -c, --clear          Empty the clipboard instead

paste    Print what was copied
  -t, --type TYPE      A MIME type, or a group such as image or text
  -l, --list-types     Print the available types instead
  -p, --primary        Use the primary selection
      --timeout SECONDS  How long to wait for a program that sends nothing (10)

watch    Record what is copied, until stopped
  -c, --config FILE    Instead of ~/.config/chick/chick-clip.toml

list     Print the history, the newest first, as lines of ID and text
pick     Copy an entry again
delete   Remove entries

pick and delete read lines of list from the standard input if no ID is given:
  chick-clip list | chick-launch --dmenu --only-match | chick-clip pick

  -h, --help
  -V, --version";

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Copy(Copy),
    Clear(Selection),
    /// Started by `copy`.
    Serve(Vec<String>, Selection),
    Paste {
        selection: Selection,
        mime: Option<String>,
        list_types: bool,
        timeout: u64,
    },
    Watch {
        config: Option<PathBuf>,
    },
    List,
    /// Without a number, it comes from the standard input.
    Pick(Option<u64>, Selection),
    /// Without numbers, they come from the standard input.
    Delete(Vec<u64>),
    DeleteAll,
    Help,
    Version,
}

#[derive(Debug, PartialEq)]
struct Copy {
    text: Vec<OsString>,
    selection: Selection,
    mime: Option<String>,
    trim_newline: bool,
    sensitive: bool,
    foreground: bool,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let command = args.next().ok_or("expected a command, see --help")?;
    let command = command.to_string_lossy().into_owned();
    match command.as_str() {
        "-h" | "--help" => return Ok(Command::Help),
        "-V" | "--version" => return Ok(Command::Version),
        "copy" | "paste" | "watch" | "list" | "pick" | "delete" | copy::SERVE => {}
        _ => return Err(format!("unknown command {command:?}, see --help")),
    }

    let mut selection = Selection::Clipboard;
    let (mut mime, mut config, mut timeout) = (None, None, 10);
    let (mut trim_newline, mut sensitive, mut foreground) = (false, false, false);
    let (mut clear, mut list_types, mut all) = (false, false, false);
    // Everything after the options.
    let mut rest = Vec::new();
    while let Some(arg) = args.next() {
        match (command.as_str(), arg.to_str().unwrap_or_default()) {
            (_, "-h" | "--help") => return Ok(Command::Help),
            (_, "--") => break,
            ("copy" | "paste" | "pick" | copy::SERVE, "-p" | "--primary") => {
                selection = Selection::Primary;
            }
            ("copy" | "paste", "-t" | "--type") => {
                let value = args.next().ok_or("--type needs a MIME type")?;
                let value = value.into_string().ok().filter(|value| !value.is_empty());
                mime = Some(value.ok_or("--type needs a MIME type")?);
            }
            ("copy", "-n" | "--trim-newline") => trim_newline = true,
            ("copy", "-s" | "--sensitive") => sensitive = true,
            ("copy", "-f" | "--foreground") => foreground = true,
            ("copy", "-c" | "--clear") => clear = true,
            ("paste", "-l" | "--list-types") => list_types = true,
            ("paste", "--timeout") => {
                let value = args.next().unwrap_or_default();
                let value = value.to_str().and_then(|value| value.parse::<u32>().ok());
                timeout = value.ok_or("--timeout needs a number of seconds")?.into();
            }
            ("watch", "-c" | "--config") => {
                config = Some(args.next().ok_or("--config needs a file")?.into());
            }
            ("delete", "-a" | "--all") => all = true,
            (_, text) if text.starts_with('-') && text.len() > 1 => {
                return Err(format!("unknown option {arg:?}, see --help"));
            }
            _ => {
                rest.push(arg);
                break;
            }
        }
    }
    rest.extend(args);

    let ids = |rest: &[OsString]| -> Result<Vec<u64>, String> {
        let ids = rest.iter().map(|id| parse_id(&id.to_string_lossy()));
        ids.collect()
    };
    match command.as_str() {
        "copy" if clear && rest.is_empty() => Ok(Command::Clear(selection)),
        "copy" if clear => Err("--clear takes no text".into()),
        "copy" => Ok(Command::Copy(Copy {
            text: rest,
            selection,
            mime,
            trim_newline,
            sensitive,
            foreground,
        })),
        copy::SERVE => {
            let mimes = rest.iter().map(|mime| mime.to_string_lossy().into());
            Ok(Command::Serve(mimes.collect(), selection))
        }
        "pick" if rest.len() <= 1 => Ok(Command::Pick(ids(&rest)?.pop(), selection)),
        "delete" if all && rest.is_empty() => Ok(Command::DeleteAll),
        "delete" if !all => Ok(Command::Delete(ids(&rest)?)),
        _ if !rest.is_empty() => Err(format!("unknown argument {:?}, see --help", rest[0])),
        "paste" => Ok(Command::Paste {
            selection,
            mime,
            list_types,
            timeout,
        }),
        "watch" => Ok(Command::Watch { config }),
        _ => Ok(Command::List),
    }
}

/// `false` if it failed and the reason was already printed, or needs none.
type Outcome = Result<bool, Box<dyn Error>>;

fn copy(options: Copy) -> Outcome {
    let data = if options.text.is_empty() {
        copy::in_memory(io::stdin().lock())
    } else {
        copy::in_memory(copy::join(&options.text).as_slice())
    };
    let data = data.map_err(|error| format!("cannot read what to copy: {error}"))?;
    let mut length = data.metadata()?.len();
    if options.trim_newline && length > 0 {
        let mut last = [0];
        copy::read_at(&data, &mut last, length - 1)?;
        if last == *b"\n" {
            length -= 1;
            data.set_len(length)?;
        }
    }
    if length == 0 {
        // Such as when a screenshot was cancelled.
        return Err("there is nothing to copy, so the clipboard stays as it is".into());
    }

    let mime = match options.mime {
        Some(mime) => mime,
        None => {
            let mut start = [0; 4096];
            let count = copy::read_at(&data, &mut start, 0)?;
            mime::guess(&start[..count]).into()
        }
    };
    let mut mimes = mime::offers_for(&mime);
    if options.sensitive {
        mimes.push(mime::SECRET_HINT.into());
    }
    let contents = Contents {
        data,
        mimes,
        selection: options.selection,
    };
    if options.foreground {
        copy::serve(contents, || Ok(()))?;
        return Ok(true);
    }
    copy::in_background(contents)
}

/// The lines of the standard input that are not empty.
fn read_ids() -> Result<Vec<u64>, Box<dyn Error>> {
    if io::stdin().is_terminal() {
        return Err("expected an ID, or lines of `chick-clip list` on the standard input".into());
    }
    let mut ids = Vec::new();
    for line in io::stdin().lock().split(b'\n') {
        let line = line?;
        let line = String::from_utf8_lossy(&line);
        if !line.trim().is_empty() {
            ids.push(parse_id(&line)?);
        }
    }
    Ok(ids)
}

fn list() -> Outcome {
    let entries = History::open()?.list()?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    for (id, text) in entries {
        writeln!(output, "{id}\t{text}")?;
    }
    output.flush()?;
    Ok(true)
}

fn pick(id: Option<u64>, selection: Selection) -> Outcome {
    let id = match id {
        Some(id) => id,
        None => match read_ids()?[..] {
            [id] => id,
            // The menu was closed.
            [] => return Ok(false),
            _ => return Err("expected only one line".into()),
        },
    };
    let entry = History::open()?.get(id)?;
    let entry = entry.ok_or(format!("there is no entry {id}"))?;
    copy::in_background(Contents {
        data: copy::in_memory(entry.data.as_slice())?,
        mimes: mime::offers_for(&entry.mime),
        selection,
    })
}

fn delete(ids: Vec<u64>) -> Outcome {
    let ids = if ids.is_empty() { read_ids()? } else { ids };
    let history = History::open()?;
    // The menu was closed.
    let mut success = !ids.is_empty();
    for id in ids {
        if !history.delete(id)? {
            eprintln!("chick-clip: there is no entry {id}");
            success = false;
        }
    }
    Ok(success)
}

fn run(command: Command) -> Outcome {
    match command {
        Command::Copy(options) => return copy(options),
        Command::Clear(selection) => copy::clear(selection)?,
        Command::Serve(mimes, selection) => copy::serve_for_parent(mimes, selection)?,
        Command::Paste {
            selection,
            mime,
            list_types,
            timeout,
        } => paste::run(&paste::Options {
            selection,
            mime,
            list_types,
            timeout: Duration::from_secs(timeout),
        })?,
        Command::Watch { config } => {
            let limits: Limits = match config {
                Some(path) => config::load_file(&path)?,
                None => config::load("chick-clip")?,
            };
            watch::run(limits)?;
        }
        Command::List => return list(),
        Command::Pick(id, selection) => return pick(id, selection),
        Command::Delete(ids) => return delete(ids),
        Command::DeleteAll => History::open()?.delete_all()?,
        Command::Help => writeln!(io::stdout(), "{USAGE}")?,
        Command::Version => writeln!(io::stdout(), "chick-clip {}", env!("CARGO_PKG_VERSION"))?,
    }
    Ok(true)
}

/// Whoever read the output has seen enough, such as `head`.
fn is_closed_output(error: &(dyn Error + 'static)) -> bool {
    let error = error.downcast_ref::<io::Error>();
    error.is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
}

fn main() -> ExitCode {
    logging::init();
    let command = parse_args(std::env::args_os().skip(1));
    match command.map_err(Into::into).and_then(run) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) if is_closed_output(error.as_ref()) => ExitCode::SUCCESS,
        Err(error) => {
            // Without a panic if nobody reads it.
            let _ = writeln!(io::stderr(), "chick-clip: {error}");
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

    fn copy_command(text: &[&str]) -> Copy {
        Copy {
            text: text.iter().map(Into::into).collect(),
            selection: Selection::Clipboard,
            mime: None,
            trim_newline: false,
            sensitive: false,
            foreground: false,
        }
    }

    #[test]
    fn reads_the_command_line() {
        assert_eq!(parse(&["copy"]), Ok(Command::Copy(copy_command(&[]))));
        let words = copy_command(&["a", "-n"]);
        assert_eq!(parse(&["copy", "a", "-n"]), Ok(Command::Copy(words)));
        let dashes = copy_command(&["-n"]);
        assert_eq!(parse(&["copy", "--", "-n"]), Ok(Command::Copy(dashes)));
        let options = Copy {
            selection: Selection::Primary,
            mime: Some("a/b".into()),
            trim_newline: true,
            ..copy_command(&[])
        };
        let args = ["copy", "-p", "-n", "--type", "a/b"];
        assert_eq!(parse(&args), Ok(Command::Copy(options)));
        let clear = Command::Clear(Selection::Primary);
        assert_eq!(parse(&["copy", "--clear", "-p"]), Ok(clear));

        let pick = |id| Ok(Command::Pick(id, Selection::Clipboard));
        assert_eq!(parse(&["pick"]), pick(None));
        assert_eq!(parse(&["pick", "3"]), pick(Some(3)));
        let delete = Command::Delete(vec![1, 2]);
        assert_eq!(parse(&["delete", "1", "2"]), Ok(delete));
        assert_eq!(parse(&["delete", "--all"]), Ok(Command::DeleteAll));
        assert_eq!(parse(&["list"]), Ok(Command::List));
        assert_eq!(parse(&["paste", "--help"]), Ok(Command::Help));
    }

    #[test]
    fn rejects_mistakes() {
        for bad in [
            &[][..],
            &["cut"],
            &["copy", "--typo"],
            &["copy", "--type"],
            &["copy", "--type", ""],
            &["copy", "--clear", "x"],
            &["paste", "x"],
            &["paste", "--timeout", "soon"],
            &["paste", "--clear"],
            &["watch", "--config"],
            &["watch", "x"],
            &["list", "x"],
            &["pick", "x"],
            &["pick", "1", "2"],
            &["delete", "--all", "1"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }
}
