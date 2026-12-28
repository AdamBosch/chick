//! Screenshots and region selection. Replaces: grim, slurp.

mod lock;
mod select;

use std::error::Error;
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use chick_common::logging;
use chick_common::theme::Theme;
use chick_ui::capture::{Capturer, Output, Picture, Region, Shot, Source, Window, compose};

const USAGE: &str = "\
Takes a picture of the screen, as PNG.

Usage: chick-shot [OPTIONS] [FILE]
       chick-shot --print-region
       chick-shot --list-outputs | --list-windows

Without FILE, or if it is -, the picture goes to the standard output.

What to capture, instead of all outputs:
  -s, --select         A region chosen with the mouse, on a frozen screen
  -g, --geometry REGION  A region such as \"10,20 300x400\"
  -o, --output NAME    An output, such as eDP-1
  -w, --window WINDOW  A window: its ID, app ID, or part of its title

Options:
  -c, --copy           Copy it with chick-clip. Without FILE, do only that
  -p, --pointer        Include the mouse pointer
      --print-region   Choose a region and print it, without a picture
      --list-outputs   Print the outputs, as lines of name and region
      --list-windows   Print the windows, as lines of ID, app ID and title
  -h, --help
  -V, --version

To select, drag with the left button, or click for a whole output. Escape and
the right button cancel.

It ends with 1 if the selection was cancelled, and with 2 after an error.";

#[derive(Debug, PartialEq)]
enum Request {
    Capture(Options),
    PrintRegion,
    ListOutputs,
    ListWindows,
    Help,
    Version,
}

#[derive(Debug, PartialEq)]
struct Options {
    target: Target,
    file: Option<PathBuf>,
    copy: bool,
    pointer: bool,
}

#[derive(Debug, PartialEq)]
enum Target {
    Everything,
    Select,
    Region(Region),
    Output(String),
    Window(String),
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Request, String> {
    let mut args = args.into_iter();
    let (mut targets, mut other) = (Vec::new(), Vec::new());
    let mut files = Vec::new();
    let (mut copy, mut pointer, mut only_files) = (false, false, false);
    while let Some(arg) = args.next() {
        let mut value = || {
            let value = args.next().and_then(|value| value.into_string().ok());
            let value = value.filter(|value| !value.trim().is_empty());
            value.ok_or_else(|| format!("{} needs a value", arg.display()))
        };
        match arg.to_str() {
            _ if only_files => files.push(arg),
            Some("-s" | "--select") => targets.push(Target::Select),
            Some("-g" | "--geometry") => targets.push(Target::Region(value()?.parse()?)),
            Some("-o" | "--output") => targets.push(Target::Output(value()?)),
            Some("-w" | "--window") => targets.push(Target::Window(value()?)),
            Some("-c" | "--copy") => copy = true,
            Some("-p" | "--pointer") => pointer = true,
            Some("--print-region") => other.push(Request::PrintRegion),
            Some("--list-outputs") => other.push(Request::ListOutputs),
            Some("--list-windows") => other.push(Request::ListWindows),
            Some("-h" | "--help") => return Ok(Request::Help),
            Some("-V" | "--version") => return Ok(Request::Version),
            Some("--") => only_files = true,
            Some(text) if text.starts_with('-') && text != "-" => {
                return Err(format!("unknown option {arg:?}, see --help"));
            }
            _ => files.push(arg),
        }
    }

    if files.len() > 1 {
        return Err("expected only one file".into());
    }
    if targets.len() > 1 {
        return Err("choose only one of --select, --geometry, --output and --window".into());
    }
    let file = files.pop();
    if let Some(request) = other.pop() {
        if !other.is_empty() || !targets.is_empty() || file.is_some() || copy || pointer {
            return Err("--print-region and the lists cannot be used with other options".into());
        }
        return Ok(request);
    }
    Ok(Request::Capture(Options {
        target: targets.pop().unwrap_or(Target::Everything),
        file: file.map(PathBuf::from),
        copy,
        pointer,
    }))
}

/// `false` if the user cancelled.
type Outcome = Result<bool, Box<dyn Error>>;

fn capture(options: Options) -> Outcome {
    let to_stdout = match &options.file {
        Some(file) => file.as_os_str() == "-",
        None => !options.copy,
    };
    if to_stdout && io::stdout().is_terminal() {
        return Err("a terminal cannot show the picture. Give a file, or --copy".into());
    }

    let Some(picture) = take(&options)? else {
        return Ok(false);
    };
    let png = picture.png()?;
    match options.file {
        Some(file) if !to_stdout => {
            let written = std::fs::write(&file, &png);
            written.map_err(|error| format!("cannot write {}: {error}", file.display()))?;
        }
        _ if to_stdout => {
            let mut stdout = io::stdout().lock();
            let written = stdout.write_all(&png).and_then(|()| stdout.flush());
            written.map_err(|error| format!("cannot write the picture: {error}"))?;
        }
        _ => {}
    }
    if options.copy {
        copy(&png)?;
    }
    Ok(true)
}

/// `None` if the user cancelled.
fn take(options: &Options) -> Result<Option<Picture>, Box<dyn Error>> {
    // Before the pictures, which would show the other selection.
    let selecting = options.target == Target::Select;
    let _lock = selecting.then(claim).transpose()?;
    // Before the user does anything, if it has mistakes.
    let theme = selecting.then(Theme::load).transpose()?;

    let mut capturer = Capturer::connect()?;
    if let Target::Window(wanted) = &options.target {
        let windows = capturer.windows()?;
        let window = find_window(&windows, wanted)?;
        let pictures = capturer.capture(&[Source::Window(window)], options.pointer)?;
        return Ok(pictures.into_iter().next());
    }

    let mut outputs = capturer.outputs();
    match &options.target {
        Target::Output(name) => {
            outputs.retain(|output| output.name.as_ref() == Some(name));
            if outputs.is_empty() {
                return Err(format!("there is no output {name:?}, see --list-outputs").into());
            }
        }
        // The others may be off.
        Target::Region(region) => {
            outputs.retain(|output| output.area.intersection(region).is_some());
            if outputs.is_empty() {
                return Err(format!("the region {region} is not on any output").into());
            }
        }
        _ if outputs.is_empty() => return Err("there are no outputs".into()),
        _ => {}
    }
    let sources: Vec<Source> = outputs.iter().map(Source::Output).collect();
    let pictures = capturer.capture(&sources, options.pointer)?;
    let shots = outputs.iter().zip(pictures);
    let mut shots: Vec<Shot> = shots
        .map(|(output, picture)| Shot {
            area: output.area,
            picture,
        })
        .collect();

    let region = match (&options.target, theme) {
        (Target::Region(region), _) => Some(*region),
        (_, Some(theme)) => match select::select(&shots, theme)? {
            Some(region) => Some(region),
            None => return Ok(None),
        },
        _ => Region::around(shots.iter().map(|shot| shot.area)),
    };
    let picture = region.and_then(|region| match &shots[..] {
        // Nothing to cut off, so without a copy.
        [shot] if shot.area == region => shots.pop().map(|shot| shot.picture),
        _ => compose(&shots, region),
    });
    let picture = picture.ok_or("the region is not on any output, or too large")?;
    Ok(Some(picture))
}

fn claim() -> Result<Option<std::fs::File>, Box<dyn Error>> {
    match lock::claim() {
        Ok(Some(lock)) => Ok(Some(lock)),
        Ok(None) => Err("another selection is already open".into()),
        Err(error) => {
            tracing::warn!("cannot tell if a selection is already open: {error}");
            Ok(None)
        }
    }
}

fn print_region() -> Outcome {
    let _lock = claim()?;
    let region = select::select(&[], Theme::load()?)?;
    if let Some(region) = region {
        writeln!(io::stdout(), "{region}")?;
    }
    Ok(region.is_some())
}

/// By its ID, or else its app ID, or else a part of its title. Also takes a line
/// of `--list-windows`.
fn find_window<'a>(windows: &'a [Window], wanted: &str) -> Result<&'a Window, String> {
    let id = wanted.split('\t').next().unwrap_or(wanted);
    let lower = wanted.to_lowercase();
    let by_id = |window: &&Window| window.identifier == id;
    let by_app = |window: &&Window| window.app_id.to_lowercase() == lower;
    let by_title = |window: &&Window| window.title.to_lowercase().contains(&lower);
    let found = [
        windows.iter().filter(by_id).collect::<Vec<_>>(),
        windows.iter().filter(by_app).collect(),
        windows.iter().filter(by_title).collect(),
    ];
    match found.into_iter().find(|found| !found.is_empty()) {
        Some(found) if found.len() == 1 => Ok(found[0]),
        Some(found) => {
            let lines: Vec<String> = found.into_iter().map(window_line).collect();
            let lines = lines.join("\n");
            Err(format!(
                "{wanted:?} fits several windows, so give an ID:\n{lines}"
            ))
        }
        None => Err(format!("there is no window {wanted:?}, see --list-windows")),
    }
}

fn window_line(window: &Window) -> String {
    line(&[&window.identifier, &window.app_id, &window.title])
}

fn output_line(output: &Output) -> String {
    let name = output.name.as_deref().unwrap_or_default();
    let description = output.description.as_deref().unwrap_or_default();
    line(&[name, &output.area.to_string(), description])
}

/// Separated by tabs. Programs choose their titles, so they may contain anything.
fn line(fields: &[&str]) -> String {
    let clean = |field: &&str| field.replace(char::is_control, " ");
    fields.iter().map(clean).collect::<Vec<_>>().join("\t")
}

fn print_lines(lines: impl Iterator<Item = String>) -> Outcome {
    let mut stdout = io::stdout().lock();
    for line in lines {
        writeln!(stdout, "{line}")?;
    }
    Ok(true)
}

/// Hands the picture to `chick-clip`, which stays in the background with it.
fn copy(png: &[u8]) -> Result<(), Box<dyn Error>> {
    let mut program = Command::new("chick-clip")
        .args(["copy", "--type", "image/png"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start chick-clip to copy the picture: {error}"))?;
    // Closed at the end of the statement, which ends the input.
    let written = program.stdin.take().map(|mut stdin| stdin.write_all(png));
    let status = program.wait()?;
    if !status.success() {
        return Err(format!("chick-clip could not copy the picture ({status})").into());
    }
    if let Some(Err(error)) = written {
        return Err(format!("chick-clip did not read the whole picture: {error}").into());
    }
    Ok(())
}

fn run(request: Request) -> Outcome {
    match request {
        Request::Capture(options) => return capture(options),
        Request::PrintRegion => return print_region(),
        Request::ListOutputs => {
            return print_lines(Capturer::connect()?.outputs().iter().map(output_line));
        }
        Request::ListWindows => {
            return print_lines(Capturer::connect()?.windows()?.iter().map(window_line));
        }
        Request::Help => writeln!(io::stdout(), "{USAGE}")?,
        Request::Version => writeln!(io::stdout(), "chick-shot {}", env!("CARGO_PKG_VERSION"))?,
    }
    Ok(true)
}

fn main() -> ExitCode {
    logging::init();
    let request = parse_args(std::env::args_os().skip(1));
    match request.map_err(Into::into).and_then(run) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            // Without a panic if nobody reads it.
            let _ = writeln!(io::stderr(), "chick-shot: {error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Request, String> {
        parse_args(args.iter().map(Into::into))
    }

    fn capture(target: Target, file: Option<&str>, copy: bool) -> Result<Request, String> {
        Ok(Request::Capture(Options {
            target,
            file: file.map(Into::into),
            copy,
            pointer: false,
        }))
    }

    #[test]
    fn reads_the_command_line() {
        assert_eq!(parse(&[]), capture(Target::Everything, None, false));
        assert_eq!(parse(&["-s", "-c"]), capture(Target::Select, None, true));
        let region = Target::Region("1,2 3x4".parse().unwrap());
        let args = ["a.png", "--geometry", "1,2 3x4"];
        assert_eq!(parse(&args), capture(region, Some("a.png"), false));
        let output = Target::Output("eDP-1".into());
        assert_eq!(
            parse(&["-o", "eDP-1", "-"]),
            capture(output, Some("-"), false)
        );
        let dashes = capture(Target::Everything, Some("-s"), false);
        assert_eq!(parse(&["--", "-s"]), dashes);
        assert_eq!(parse(&["--print-region"]), Ok(Request::PrintRegion));
        assert_eq!(parse(&["-s", "--help"]), Ok(Request::Help));
    }

    #[test]
    fn rejects_mistakes() {
        for bad in [
            &["--typo"][..],
            &["a", "b"],
            &["-s", "-o", "eDP-1"],
            &["-g"],
            &["-g", "1,2"],
            &["-w", ""],
            &["--print-region", "-s"],
            &["--print-region", "a.png"],
            &["--list-windows", "--copy"],
            &["--list-windows", "--list-outputs"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn keeps_lines_whole() {
        assert_eq!(line(&["1", "a\tb", "c\nd\u{1b}"]), "1\ta b\tc d ");
    }
}
