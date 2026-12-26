//! Everything that is sent over the socket.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::action::Action;

/// The name of the normal set of key bindings, for [`Event::Mode`] and
/// [`Action::Mode`].
pub const DEFAULT_MODE: &str = "default";

/// The first line on every connection, sent by the window manager.
///
/// It must stay readable for every version of the protocol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// See [`crate::PROTOCOL`].
    pub protocol: u32,
    /// The version of the window manager, for people.
    pub version: String,
}

/// Sent by a client. Each one gets one [`Reply`], in the same order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    Outputs,
    Workspaces,
    Windows,
    Dispatch(Action),
    /// After [`Response::Done`], the connection only carries [`Event`]s of these
    /// kinds. The client sends nothing more.
    Subscribe(Vec<EventKind>),
}

/// The answer to a [`Request`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Ok(Response),
    /// Why it did not work, for the user. The connection stays usable.
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    /// To [`Request::Dispatch`] and [`Request::Subscribe`].
    Done,
    Outputs(Vec<Output>),
    Workspaces(Vec<Workspace>),
    Windows(Vec<Window>),
}

/// A position and size in logical pixels, in the space all outputs share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Output {
    /// The connector, such as `eDP-1`.
    pub name: String,
    /// The maker and model.
    pub description: String,
    /// `None` when it is turned off.
    pub mode: Option<Mode>,
    pub rect: Rect,
    pub scale: f64,
    /// The number of the workspace it shows.
    pub workspace: Option<u32>,
    pub focused: bool,
}

/// What an output displays, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    /// In thousandths of a hertz, as in Wayland.
    pub refresh: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// Counted from 1.
    pub number: u32,
    /// The connector of its output. `None` when that is not connected.
    pub output: Option<String>,
    /// How it places its windows.
    pub layout: String,
    /// How many windows it has.
    pub windows: u32,
    /// Whether its output shows it.
    pub active: bool,
    /// Whether it has the focus. Only one is.
    pub focused: bool,
    /// Whether a window on it asks for attention.
    pub urgent: bool,
}

/// A window, with what window rules can look at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// Not used again while the window manager runs.
    pub id: u64,
    pub app_id: String,
    pub title: String,
    pub pid: Option<i32>,
    /// `None` when it is hidden in a scratchpad.
    pub workspace: Option<u32>,
    pub rect: Rect,
    pub focused: bool,
    pub floating: bool,
    pub fullscreen: bool,
    pub maximized: bool,
    pub urgent: bool,
    /// Whether it uses X11.
    pub xwayland: bool,
}

/// Sent after [`Request::Subscribe`].
///
/// Apart from [`Event::ConfigReload`], events hold the whole new state, and one
/// of each kind is sent directly after subscribing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// The name of the set of key bindings in use.
    Mode(String),
    KeyboardLayout(KeyboardLayout),
    /// All workspaces, after a change to any of them, such as its layout.
    Workspaces(Vec<Workspace>),
    /// The config was read again. With an error, the old one is still in use.
    ConfigReload {
        error: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyboardLayout {
    /// As in the config, such as `us`.
    pub code: String,
    /// For people, such as `English (US)`.
    pub name: String,
}

/// What to subscribe to. The text form is the same as in the messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Mode,
    KeyboardLayout,
    Workspaces,
    ConfigReload,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown event {0:?}, expected mode, keyboard_layout, workspaces or config_reload")]
pub struct UnknownEvent(String);

impl Event {
    pub fn kind(&self) -> EventKind {
        match self {
            Self::Mode(_) => EventKind::Mode,
            Self::KeyboardLayout(_) => EventKind::KeyboardLayout,
            Self::Workspaces(_) => EventKind::Workspaces,
            Self::ConfigReload { .. } => EventKind::ConfigReload,
        }
    }
}

impl EventKind {
    pub const ALL: [Self; 4] = [
        Self::Mode,
        Self::KeyboardLayout,
        Self::Workspaces,
        Self::ConfigReload,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Mode => "mode",
            Self::KeyboardLayout => "keyboard_layout",
            Self::Workspaces => "workspaces",
            Self::ConfigReload => "config_reload",
        }
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for EventKind {
    type Err = UnknownEvent;

    fn from_str(text: &str) -> Result<Self, UnknownEvent> {
        let mut all = Self::ALL.into_iter();
        all.find(|kind| kind.name() == text)
            .ok_or_else(|| UnknownEvent(text.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{decode, encode};
    use serde::de::DeserializeOwned;
    use std::fmt::Debug;

    /// Other programs may rely on this exact JSON.
    #[track_caller]
    fn check<T: Serialize + DeserializeOwned + PartialEq + Debug>(message: T, json: &str) {
        assert_eq!(encode(&message).unwrap().trim_end(), json);
        assert_eq!(decode::<T>(json.as_bytes()).unwrap(), message);
    }

    #[test]
    fn hello() {
        let hello = Hello {
            protocol: 1,
            version: "0.1.0".into(),
        };
        check(hello, r#"{"protocol":1,"version":"0.1.0"}"#);
    }

    #[test]
    fn requests() {
        check(Request::Outputs, r#""outputs""#);
        check(
            Request::Dispatch("focus left".parse().unwrap()),
            r#"{"dispatch":"focus left"}"#,
        );
        check(
            Request::Subscribe(vec![EventKind::Mode, EventKind::KeyboardLayout]),
            r#"{"subscribe":["mode","keyboard_layout"]}"#,
        );
    }

    #[test]
    fn replies() {
        check(Reply::Ok(Response::Done), r#"{"ok":"done"}"#);
        check(Reply::Error("no".into()), r#"{"error":"no"}"#);
        let rect = Rect {
            x: 0,
            y: -5,
            width: 1280,
            height: 720,
        };
        check(
            Reply::Ok(Response::Outputs(vec![Output {
                name: "eDP-1".into(),
                description: "Laptop".into(),
                mode: Some(Mode {
                    width: 1920,
                    height: 1080,
                    refresh: 60_000,
                }),
                rect,
                scale: 1.5,
                workspace: Some(2),
                focused: true,
            }])),
            concat!(
                r#"{"ok":{"outputs":[{"name":"eDP-1","description":"Laptop","#,
                r#""mode":{"width":1920,"height":1080,"refresh":60000},"#,
                r#""rect":{"x":0,"y":-5,"width":1280,"height":720},"#,
                r#""scale":1.5,"workspace":2,"focused":true}]}}"#
            ),
        );
        check(
            Reply::Ok(Response::Windows(vec![Window {
                id: 7,
                app_id: "kitty".into(),
                title: "a\nb".into(),
                pid: None,
                workspace: None,
                rect,
                focused: false,
                floating: true,
                fullscreen: false,
                maximized: false,
                urgent: false,
                xwayland: false,
            }])),
            concat!(
                r#"{"ok":{"windows":[{"id":7,"app_id":"kitty","title":"a\nb","#,
                r#""pid":null,"workspace":null,"#,
                r#""rect":{"x":0,"y":-5,"width":1280,"height":720},"#,
                r#""focused":false,"floating":true,"fullscreen":false,"#,
                r#""maximized":false,"urgent":false,"xwayland":false}]}}"#
            ),
        );
    }

    #[test]
    fn events() {
        check(Event::Mode("resize".into()), r#"{"mode":"resize"}"#);
        check(
            Event::KeyboardLayout(KeyboardLayout {
                code: "se".into(),
                name: "Swedish".into(),
            }),
            r#"{"keyboard_layout":{"code":"se","name":"Swedish"}}"#,
        );
        check(
            Event::Workspaces(vec![Workspace {
                number: 1,
                output: None,
                layout: "tile".into(),
                windows: 0,
                active: false,
                focused: false,
                urgent: false,
            }]),
            concat!(
                r#"{"workspaces":[{"number":1,"output":null,"layout":"tile","#,
                r#""windows":0,"active":false,"focused":false,"urgent":false}]}"#
            ),
        );
        check(
            Event::ConfigReload { error: None },
            r#"{"config_reload":{"error":null}}"#,
        );
    }

    #[test]
    fn event_names_match_the_messages() {
        for kind in EventKind::ALL {
            check(kind, &format!("\"{kind}\""));
            assert_eq!(kind.name().parse(), Ok(kind));
        }
        assert!("Mode".parse::<EventKind>().is_err());
    }

    /// This is what allows adding fields without a new protocol version.
    #[test]
    fn unknown_fields_are_ignored_and_optional_ones_may_be_missing() {
        let json = br#"{"config_reload":{"later":1}}"#;
        let event: Event = decode(json).unwrap();
        assert_eq!(event, Event::ConfigReload { error: None });
    }

    #[test]
    fn bad_requests_say_what_is_wrong() {
        let message = |json: &str| decode::<Request>(json.as_bytes()).unwrap_err().to_string();
        assert!(message(r#""fly""#).contains("fly"));
        let text = message(r#"{"dispatch":"fly"}"#);
        assert!(text.contains("unknown action \"fly\""), "{text}");
    }
}
