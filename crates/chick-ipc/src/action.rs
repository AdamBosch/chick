//! What a key binding can do, and its text form.

use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Something the window manager can be told to do.
///
/// It has one text form, for the command line, the config of the window manager
/// and the messages: a name and its arguments, such as `focus left`.
/// [`Action::HELP`] lists them all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Action {
    /// Run a command with `sh -c`.
    Spawn(String),
    /// Ask the focused window to close.
    Close,
    Focus(Toward),
    /// Move the focused window.
    Move(Toward),
    /// Change the width and height of the focused window, in logical pixels.
    Resize(i32, i32),
    ToggleFloating,
    ToggleFullscreen,
    ToggleMaximized,
    Workspace(WorkspaceTarget),
    /// Move the focused window.
    MoveToWorkspace(WorkspaceTarget),
    FocusOutput(OutputTarget),
    /// Move the focused window.
    MoveToOutput(OutputTarget),
    /// Show or hide a scratchpad from the config, or the one without a name.
    ToggleScratchpad(Option<String>),
    /// Hide the focused window in the scratchpad without a name.
    MoveToScratchpad,
    /// Put a window from the scratchpad without a name back among the others.
    RestoreFromScratchpad,
    /// Show all windows of the output at once, to choose one, or go back.
    ToggleOverview,
    /// Change how the current workspace places its windows.
    Layout(LayoutTarget),
    KeyboardLayout(Step),
    /// Use another set of key bindings. [`crate::DEFAULT_MODE`] is the normal one.
    Mode(String),
    /// Read the config again. The reply has the error if that fails.
    Reload,
    /// End the session.
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Next,
    Previous,
}

/// A direction on the screen, or in the order of the windows or outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toward {
    Left,
    Right,
    Up,
    Down,
    Step(Step),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceTarget {
    Number(NonZeroU32),
    Step(Step),
    /// The one that was shown before this one.
    Last,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputTarget {
    /// The connector, such as `eDP-1`.
    Name(String),
    Toward(Toward),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutTarget {
    /// The window manager decides which names exist.
    Name(String),
    Step(Step),
}

/// The text is not an action. The message is meant for the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionError {
    #[error("no action given")]
    Empty,
    #[error("unknown action {0:?}")]
    Unknown(String),
    #[error("expected `{usage}`, not {text:?}")]
    Arguments { usage: &'static str, text: String },
}

impl Action {
    /// How to write each action, and what it does.
    pub const HELP: &[(&str, &str)] = &[
        ("spawn <command>", "Run a shell command"),
        ("close", "Close the focused window"),
        (
            "focus left|right|up|down|next|previous",
            "Focus another window",
        ),
        (
            "move left|right|up|down|next|previous",
            "Move the focused window",
        ),
        (
            "resize <width> <height>",
            "Grow the focused window, or shrink it with negative numbers",
        ),
        ("toggle-floating", "Float or tile the focused window"),
        ("toggle-fullscreen", "Make the focused window fullscreen"),
        ("toggle-maximized", "Maximize the focused window"),
        (
            "workspace <number>|next|previous|last",
            "Show another workspace",
        ),
        (
            "move-to-workspace <number>|next|previous|last",
            "Move the focused window to another workspace",
        ),
        (
            "focus-output <name>|left|right|up|down|next|previous",
            "Focus another output",
        ),
        (
            "move-to-output <name>|left|right|up|down|next|previous",
            "Move the focused window to another output",
        ),
        ("toggle-scratchpad [name]", "Show or hide a scratchpad"),
        (
            "move-to-scratchpad",
            "Hide the focused window in the scratchpad",
        ),
        (
            "restore-from-scratchpad",
            "Put a window from the scratchpad back",
        ),
        ("toggle-overview", "Show all windows, to choose one"),
        (
            "layout <name>|next|previous",
            "Change the layout of the workspace",
        ),
        (
            "keyboard-layout next|previous",
            "Change the keyboard layout",
        ),
        ("mode <name>", "Use another set of key bindings"),
        ("reload", "Read the config again"),
        ("quit", "End the session"),
    ];
}

impl FromStr for Action {
    type Err = ActionError;

    fn from_str(text: &str) -> Result<Self, ActionError> {
        let text = text.trim();
        let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let rest = rest.trim_start();
        if name.is_empty() {
            return Err(ActionError::Empty);
        }
        let mut usages = Self::HELP.iter().map(|(usage, _)| *usage);
        let usage = usages
            .find(|usage| usage.split(' ').next() == Some(name))
            .ok_or_else(|| ActionError::Unknown(name.to_owned()))?;

        let words: Vec<&str> = rest.split_whitespace().collect();
        let action = match (name, words.as_slice()) {
            // Only the shell knows which spaces matter.
            ("spawn", [_, ..]) => Some(Self::Spawn(rest.to_owned())),
            ("close", []) => Some(Self::Close),
            ("focus", [to]) => toward(to).map(Self::Focus),
            ("move", [to]) => toward(to).map(Self::Move),
            ("resize", [width, height]) => width
                .parse()
                .ok()
                .zip(height.parse().ok())
                .map(|(width, height)| Self::Resize(width, height)),
            ("toggle-floating", []) => Some(Self::ToggleFloating),
            ("toggle-fullscreen", []) => Some(Self::ToggleFullscreen),
            ("toggle-maximized", []) => Some(Self::ToggleMaximized),
            ("workspace", [to]) => workspace(to).map(Self::Workspace),
            ("move-to-workspace", [to]) => workspace(to).map(Self::MoveToWorkspace),
            ("focus-output", [to]) => Some(Self::FocusOutput(output(to))),
            ("move-to-output", [to]) => Some(Self::MoveToOutput(output(to))),
            ("toggle-scratchpad", []) => Some(Self::ToggleScratchpad(None)),
            ("toggle-scratchpad", [name]) => Some(Self::ToggleScratchpad(Some((*name).into()))),
            ("move-to-scratchpad", []) => Some(Self::MoveToScratchpad),
            ("restore-from-scratchpad", []) => Some(Self::RestoreFromScratchpad),
            ("toggle-overview", []) => Some(Self::ToggleOverview),
            ("layout", [to]) => Some(Self::Layout(match step(to) {
                Some(step) => LayoutTarget::Step(step),
                None => LayoutTarget::Name((*to).into()),
            })),
            ("keyboard-layout", [to]) => step(to).map(Self::KeyboardLayout),
            ("mode", [name]) => Some(Self::Mode((*name).into())),
            ("reload", []) => Some(Self::Reload),
            ("quit", []) => Some(Self::Quit),
            _ => None,
        };
        action.ok_or_else(|| ActionError::Arguments {
            usage,
            text: text.to_owned(),
        })
    }
}

fn step(word: &str) -> Option<Step> {
    match word {
        "next" => Some(Step::Next),
        "previous" => Some(Step::Previous),
        _ => None,
    }
}

fn toward(word: &str) -> Option<Toward> {
    match word {
        "left" => Some(Toward::Left),
        "right" => Some(Toward::Right),
        "up" => Some(Toward::Up),
        "down" => Some(Toward::Down),
        _ => step(word).map(Toward::Step),
    }
}

fn workspace(word: &str) -> Option<WorkspaceTarget> {
    match word {
        "last" => Some(WorkspaceTarget::Last),
        _ => step(word)
            .map(WorkspaceTarget::Step)
            .or_else(|| word.parse().ok().map(WorkspaceTarget::Number)),
    }
}

fn output(word: &str) -> OutputTarget {
    match toward(word) {
        Some(toward) => OutputTarget::Toward(toward),
        None => OutputTarget::Name(word.to_owned()),
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(command) => write!(f, "spawn {command}"),
            Self::Close => f.write_str("close"),
            Self::Focus(to) => write!(f, "focus {to}"),
            Self::Move(to) => write!(f, "move {to}"),
            Self::Resize(width, height) => write!(f, "resize {width} {height}"),
            Self::ToggleFloating => f.write_str("toggle-floating"),
            Self::ToggleFullscreen => f.write_str("toggle-fullscreen"),
            Self::ToggleMaximized => f.write_str("toggle-maximized"),
            Self::Workspace(to) => write!(f, "workspace {to}"),
            Self::MoveToWorkspace(to) => write!(f, "move-to-workspace {to}"),
            Self::FocusOutput(to) => write!(f, "focus-output {to}"),
            Self::MoveToOutput(to) => write!(f, "move-to-output {to}"),
            Self::ToggleScratchpad(None) => f.write_str("toggle-scratchpad"),
            Self::ToggleScratchpad(Some(name)) => write!(f, "toggle-scratchpad {name}"),
            Self::MoveToScratchpad => f.write_str("move-to-scratchpad"),
            Self::RestoreFromScratchpad => f.write_str("restore-from-scratchpad"),
            Self::ToggleOverview => f.write_str("toggle-overview"),
            Self::Layout(to) => write!(f, "layout {to}"),
            Self::KeyboardLayout(to) => write!(f, "keyboard-layout {to}"),
            Self::Mode(name) => write!(f, "mode {name}"),
            Self::Reload => f.write_str("reload"),
            Self::Quit => f.write_str("quit"),
        }
    }
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Next => "next",
            Self::Previous => "previous",
        })
    }
}

impl fmt::Display for Toward {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Left => f.write_str("left"),
            Self::Right => f.write_str("right"),
            Self::Up => f.write_str("up"),
            Self::Down => f.write_str("down"),
            Self::Step(step) => step.fmt(f),
        }
    }
}

impl fmt::Display for WorkspaceTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => number.fmt(f),
            Self::Step(step) => step.fmt(f),
            Self::Last => f.write_str("last"),
        }
    }
}

impl fmt::Display for OutputTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(name) => f.write_str(name),
            Self::Toward(toward) => toward.fmt(f),
        }
    }
}

impl fmt::Display for LayoutTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(name) => f.write_str(name),
            Self::Step(step) => step.fmt(f),
        }
    }
}

impl TryFrom<String> for Action {
    type Error = ActionError;

    fn try_from(text: String) -> Result<Self, ActionError> {
        text.parse()
    }
}

impl From<Action> for String {
    fn from(action: Action) -> Self {
        action.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str) -> String {
        text.parse::<Action>().unwrap_err().to_string()
    }

    /// Every way to write `usage`, with examples for the placeholders.
    fn examples(usage: &str) -> Vec<String> {
        let mut words = usage.split(' ');
        let mut all = vec![words.next().unwrap().to_owned()];
        for word in words {
            let mut longer = Vec::new();
            for choice in word.split('|') {
                let choice = match choice {
                    "<command>" => "foot -e  'a  b'",
                    "<name>" | "[name]" => "some-name",
                    "<number>" => "3",
                    "<width>" => "-10",
                    "<height>" => "50",
                    other => other,
                };
                longer.extend(all.iter().map(|start| format!("{start} {choice}")));
            }
            if word.starts_with('[') {
                longer.append(&mut all);
            }
            all = longer;
        }
        all
    }

    #[test]
    fn everything_in_the_help_round_trips() {
        for (usage, _) in Action::HELP {
            for text in examples(usage) {
                let action: Action = text.parse().unwrap();
                assert_eq!(action.to_string(), text);
            }
        }
    }

    #[test]
    fn parses_arguments() {
        let parse = |text: &str| text.parse::<Action>().unwrap();
        assert_eq!(parse(" focus \t left "), Action::Focus(Toward::Left));
        assert_eq!(parse("resize +10 -5"), Action::Resize(10, -5));
        assert_eq!(
            parse("focus-output eDP-1"),
            Action::FocusOutput(OutputTarget::Name("eDP-1".into()))
        );
        assert_eq!(
            parse("focus-output left"),
            Action::FocusOutput(OutputTarget::Toward(Toward::Left))
        );
        assert_eq!(
            parse("spawn a  | b &"),
            Action::Spawn("a  | b &".to_owned())
        );
    }

    #[test]
    fn errors_say_what_is_wrong() {
        assert_eq!(message("  "), "no action given");
        assert_eq!(message("fly away"), "unknown action \"fly\"");
        assert_eq!(
            message("keyboard-layout us"),
            "expected `keyboard-layout next|previous`, not \"keyboard-layout us\""
        );
        for bad in [
            "spawn",
            "close now",
            "focus",
            "focus left right",
            "resize 10",
            "resize 10 wide",
            "workspace 0",
            "workspace -1",
            "mode",
        ] {
            assert!(message(bad).starts_with("expected `"), "{bad}");
        }
    }
}
