//! Starts a desktop after logging in. Runs as the user, never as root.
//!
//! It runs twice. First it starts the login shell, which sets the environment the way
//! the user is used to, and has that start it again. Then it reads the session file and
//! becomes the desktop.

use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use chick_common::{account, paths};
use chick_greet::sessions::{self, is_id};

const USAGE: &str = "\
Starts a desktop with the environment of the login shell. Only chick-greetd should
start it.

Usage: chick-greet-session ID

ID is the name of a file in /usr/local/share/wayland-sessions or
/usr/share/wayland-sessions, without .desktop.";

/// Reads what a login shell of the Bourne family would.
const PROFILE: &str = "[ -f /etc/profile ] && . /etc/profile; \
     [ -f \"$HOME/.profile\" ] && . \"$HOME/.profile\"; ";

#[derive(Debug, PartialEq)]
enum Arguments {
    /// Load the environment first.
    Prepare(String),
    /// It is loaded.
    Start(String),
    Help,
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Arguments::Prepare(id)) => prepare(&id),
        Ok(Arguments::Start(id)) => start(&id),
        Ok(Arguments::Help) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => Err(message.into()),
    };
    // Otherwise this is another program now.
    if let Err(error) = result {
        eprintln!("chick-greet-session: {error}");
    }
    ExitCode::FAILURE
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Arguments, String> {
    let args: Vec<OsString> = args.into_iter().collect();
    let args: Vec<Option<&str>> = args.iter().map(|arg| arg.to_str()).collect();
    match args[..] {
        [Some("-h" | "--help")] => Ok(Arguments::Help),
        [Some(id)] if is_id(id) => Ok(Arguments::Prepare(id.into())),
        [Some("--ready"), Some(id)] if is_id(id) => Ok(Arguments::Start(id.into())),
        _ => Err("expected the name of a session, see --help".into()),
    }
}

/// Only returns if it fails.
fn prepare(id: &str) -> Result<(), Box<dyn Error>> {
    if rustix::process::geteuid().is_root() {
        return Err("this must not run as root".into());
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    // Without a home, the desktop may still work.
    if std::env::set_current_dir(&home).is_err() {
        eprintln!("chick-greet-session: cannot go to {}", home.display());
    }
    if let Err(error) = write_log() {
        eprintln!("chick-greet-session: no log of the session: {error}");
    }
    let program = std::env::current_exe()?;
    let shell = std::env::var_os("SHELL").unwrap_or_default();
    let command = login(Path::new(&shell), &program, id)?;
    Err(run(&command))
}

/// Only returns if it fails.
fn start(id: &str) -> Result<(), Box<dyn Error>> {
    let sessions::Start { command, desktops } =
        sessions::load(&sessions::DIRECTORIES.map(PathBuf::from), id)?;
    let desktops = match &desktops[..] {
        [] => id.to_owned(),
        names => names.join(":"),
    };
    let (program, arguments) = command.split_first().ok_or("there is no command")?;
    let mut command = Command::new(program);
    command
        .args(arguments)
        .env("XDG_CURRENT_DESKTOP", desktops)
        .env("XDG_SESSION_DESKTOP", id)
        .env("DESKTOP_SESSION", id);
    // The files of a shell can change this by accident.
    if let Ok(Some(account)) = account::by_id(rustix::process::getuid().as_raw()) {
        command.env("SHELL", account.shell);
    }
    let error = command.exec();
    Err(format!("cannot start {program}: {error}").into())
}

fn run(command: &[OsString]) -> Box<dyn Error> {
    let [program, arguments @ ..] = command else {
        return "there is no command".into();
    };
    let error = Command::new(program).args(arguments).exec();
    format!("cannot start {}: {error}", program.display()).into()
}

/// The command that loads the environment of this shell, and then runs this program with
/// `--ready`.
fn login(shell: &Path, program: &Path, id: &str) -> Result<Vec<OsString>, String> {
    // Both are put into a command for a shell. The ID was checked already.
    let harmless = |byte: u8| byte.is_ascii_alphanumeric() || b"/-_.+".contains(&byte);
    let program = program
        .to_str()
        .filter(|path| path.starts_with('/') && path.bytes().all(harmless))
        .ok_or("this program is installed in an odd place")?;
    let next = format!("exec {program} --ready {id}");

    let words: Vec<OsString> = match shell.file_name().and_then(|name| name.to_str()) {
        // These read /etc/profile by themselves, or a file that does.
        Some("bash" | "zsh") => vec![shell.into(), "--login".into(), "-c".into(), next.into()],
        // It does not, but many programs put something there.
        Some("fish") => vec![
            "/bin/sh".into(),
            "-c".into(),
            format!("{PROFILE}exec \"$1\" --login -c \"$2\"").into(),
            "sh".into(),
            shell.into(),
            next.into(),
        ],
        _ => vec![
            "/bin/sh".into(),
            "-c".into(),
            format!("{PROFILE}{next}").into(),
        ],
    };
    Ok(words)
}

/// From here on, everything goes to `~/.local/state/chick/session.log`. The one from the
/// login before is kept.
fn write_log() -> Result<(), Box<dyn Error>> {
    let directory = paths::state_dir()?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let path = directory.join("session.log");
    match fs::rename(&path, directory.join("session.log.old")) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let log: File = OpenOptions::new()
        .append(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    rustix::stdio::dup2_stdout(&log)?;
    rustix::stdio::dup2_stderr(&log)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_arguments() {
        let parse = |args: &[&str]| parse_args(args.iter().map(OsString::from));
        assert_eq!(parse(&["chick"]), Ok(Arguments::Prepare("chick".into())));
        assert_eq!(
            parse(&["--ready", "chick"]),
            Ok(Arguments::Start("chick".into()))
        );
        assert_eq!(parse(&["--help"]), Ok(Arguments::Help));
        for bad in [
            &[][..],
            &["../x"],
            &["a", "b"],
            &["--ready"],
            &["--ready", "$x"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    /// Runs the command for a shell, with a program that shows what it gets.
    fn environment(shell: &str) -> Option<String> {
        if !Path::new(shell).exists() {
            return None;
        }
        let name = Path::new(shell).file_name()?.to_str()?;
        let folder = std::env::temp_dir();
        let folder = folder.join(format!("chick-greet-{name}-{}", std::process::id()));
        let fish = folder.join(".config/fish");
        fs::create_dir_all(&fish).unwrap();
        let program = folder.join("program");
        // It has a line for each file that was read.
        fs::write(
            &program,
            "#!/bin/sh\necho \"$* $FROM_PROFILE $FROM_SHELL\"\n",
        )
        .unwrap();
        fs::set_permissions(
            &program,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        fs::write(folder.join(".profile"), "export FROM_PROFILE=profile\n").unwrap();
        fs::write(folder.join(".zprofile"), "export FROM_SHELL=zsh\n").unwrap();
        fs::write(fish.join("config.fish"), "set -gx FROM_SHELL fish\n").unwrap();

        let words = login(Path::new(shell), &program, "some-id").unwrap();
        let output = Command::new(&words[0])
            .args(&words[1..])
            .env_clear()
            .envs([("HOME", folder.as_os_str()), ("SHELL", shell.as_ref())])
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        fs::remove_dir_all(&folder).unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        Some(text.lines().last().unwrap_or_default().to_owned())
    }

    #[test]
    fn every_shell_loads_its_environment() {
        for (shell, expected) in [
            ("/bin/sh", "--ready some-id profile "),
            ("/bin/bash", "--ready some-id profile "),
            ("/bin/fish", "--ready some-id profile fish"),
            ("/bin/zsh", "--ready some-id  zsh"),
        ] {
            if let Some(found) = environment(shell) {
                assert_eq!(found, expected, "{shell}");
            }
        }
    }

    #[test]
    fn odd_paths_are_refused() {
        for odd in ["relative", "/a b", "/a;b", "/$x", "/a\"b"] {
            assert!(login(Path::new("/bin/sh"), Path::new(odd), "id").is_err());
        }
    }
}
