//! Starts applications.

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::desktop::{App, Environment};

/// Tried in this order if the user did not choose one. All take a command
/// after `-e`.
const TERMINALS: [&str; 9] = [
    "foot",
    "kitty",
    "alacritty",
    "ghostty",
    "wezterm",
    "konsole",
    "urxvt",
    "st",
    "xterm",
];

/// The activation token lets the application take the focus.
///
/// The error is for the user.
pub fn start(
    app: &App,
    terminal: &[String],
    environment: &Environment,
    token: Option<&str>,
) -> Result<(), String> {
    let mut words = app.command()?;
    if app.terminal {
        let variable = std::env::var("TERMINAL").ok();
        let mut all = find_terminal(terminal, variable.as_deref(), |name| {
            environment.has_program(name)
        })
        .ok_or("no terminal found, set `terminal` in chick-launch.toml")?;
        all.append(&mut words);
        words = all;
    }
    let (program, arguments) = words.split_first().ok_or("it has no command")?;

    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Ctrl+C in a terminal this was started from should not end it.
        .process_group(0);
    if !app.directory.is_empty() {
        // Or the error would be about the program.
        if !Path::new(&app.directory).is_dir() {
            return Err(format!("there is no directory {}", app.directory));
        }
        command.current_dir(&app.directory);
    }
    for variable in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
        match token {
            Some(token) => command.env(variable, token),
            // One that was meant for this program would be used up.
            None => command.env_remove(variable),
        };
    }
    let started = command.spawn();
    started
        .map(drop)
        .map_err(|error| format!("cannot run {program}: {error}"))
}

/// What to put before a command. `variable` is from `$TERMINAL`.
fn find_terminal(
    config: &[String],
    variable: Option<&str>,
    exists: impl Fn(&str) -> bool,
) -> Option<Vec<String>> {
    if !config.is_empty() {
        return Some(config.to_vec());
    }
    if exists("xdg-terminal-exec") {
        return Some(vec!["xdg-terminal-exec".into()]);
    }
    let mut names = variable.into_iter().chain(TERMINALS);
    let name = names.find(|name| !name.is_empty() && exists(name))?;
    Some(vec![name.into(), "-e".into()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_a_terminal() {
        let find = |config: &[&str], variable, installed: &[&str]| {
            let config: Vec<String> = config.iter().map(|&word| word.into()).collect();
            let found = find_terminal(&config, variable, |name| installed.contains(&name));
            found.map(|words| words.join(" "))
        };
        let installed = ["xterm", "kitty", "mine"];
        assert_eq!(find(&["a", "b"], None, &installed).unwrap(), "a b");
        assert_eq!(find(&[], Some("mine"), &installed).unwrap(), "mine -e");
        assert_eq!(find(&[], Some("gone"), &installed).unwrap(), "kitty -e");
        assert_eq!(find(&[], Some(""), &["xterm"]).unwrap(), "xterm -e");
        let all = ["xdg-terminal-exec", "kitty"];
        assert_eq!(find(&[], None, &all).unwrap(), "xdg-terminal-exec");
        assert_eq!(find(&[], None, &[]), None);
    }

    #[test]
    fn explains_what_is_wrong() {
        let start = |app: App| start(&app, &[], &Environment::default(), None);
        let app = App {
            exec: "/nonexistent/program".into(),
            ..App::default()
        };
        assert!(start(app.clone()).unwrap_err().contains("/nonexistent"));
        let directory = "/nonexistent/directory".into();
        let app = App { directory, ..app };
        assert!(start(app).unwrap_err().contains("no directory"));
    }
}
