//! The settings in `chick-bar.toml`.

use std::collections::BTreeMap;

use chick_ui::Anchor;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub position: Position,
    /// Names of the outputs to show it on. Empty means all.
    pub outputs: Vec<String>,
    /// Of the boxes around modules. All sizes are in logical pixels.
    pub height: u16,
    /// Between the boxes and the edge of the screen.
    pub edge_gap: u16,
    /// Between the boxes and the sides of the screen.
    pub side_gap: u16,
    /// Between the boxes and the windows.
    pub window_gap: u16,
    /// Between two boxes.
    pub gap: u16,
    /// Between the sides of a box and its text.
    pub padding: u16,

    pub left: Vec<Entry>,
    pub center: Vec<Entry>,
    pub right: Vec<Entry>,

    pub clock: Clock,
    pub battery: Battery,
    pub language: Language,
    pub volume: Volume,
    pub microphone: Volume,
    pub network: Command,
    pub bluetooth: Command,
    pub media: Media,
    pub tray: Tray,
    /// A `custom` module with other defaults.
    pub power: Custom,
    pub custom: BTreeMap<String, Custom>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Position {
    Top,
    Bottom,
}

/// What shares a box: one module, or several.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Entry {
    One(String),
    Group(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Clock {
    /// As for `strftime`.
    pub format: String,
    /// Shown instead after a click.
    pub other_format: String,
}

/// Percentages below which the battery stands out.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Battery {
    pub warning: u8,
    pub critical: u8,
}

/// Of the keyboard.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Language {
    /// What to show for a layout, such as `EN` for `us`. The others show their
    /// code.
    pub names: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Volume {
    /// Percent for each step of the wheel. Negative values turn it around.
    pub step: i8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Command {
    pub on_click: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Media {
    /// Only these, best first. Empty means any.
    pub players: Vec<String>,
    pub ignore: Vec<String>,
    /// In characters.
    pub max_length: usize,
}

/// Icons of other programs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tray {
    /// In logical pixels.
    pub icon_size: u16,
    pub icon_theme: String,
    /// Also those that say they have nothing to tell.
    pub show_passive: bool,
}

/// Fixed text, or the output of a command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Custom {
    pub text: String,
    pub exec: String,
    /// Seconds between two runs. Without it, `exec` runs once and every line
    /// it prints replaces the text.
    pub interval: Option<u32>,
    /// Whether the output is JSON, as for waybar.
    pub json: bool,
    pub on_click: String,
    pub on_right_click: String,
}

/// Logging out ends the compositor. Ending the whole session with `loginctl` also kills
/// the helper of SDDM, which then shows no new login screen. That is only the last
/// resort, for when this is not `chick-wm` (3) or there is no `chickctl` (127).
const POWER_MENU: &str = "\
case $(printf 'Lock\\nLog out\\nSuspend\\nReboot\\nShut down\\n' |
  chick-launch --dmenu --only-match --lines 5 --prompt 'Session: ') in
  Lock) loginctl lock-session ;;
  'Log out')
    chickctl dispatch quit
    case $? in 3 | 127) loginctl terminate-session \"${XDG_SESSION_ID:-auto}\" ;; esac ;;
  Suspend) systemctl suspend ;;
  Reboot) systemctl reboot ;;
  'Shut down') systemctl poweroff ;;
esac";

impl Default for Config {
    fn default() -> Self {
        let entries = |names: &[&str]| names.iter().map(|&n| Entry::One(n.into())).collect();
        Self {
            position: Position::Top,
            outputs: Vec::new(),
            height: 28,
            edge_gap: 5,
            side_gap: 8,
            window_gap: 2,
            gap: 6,
            padding: 12,
            left: entries(&["workspaces", "language"]),
            center: entries(&["media"]),
            right: entries(&[
                "volume",
                "microphone",
                "battery",
                "tray",
                "clock",
                "bluetooth",
                "network",
                "power",
            ]),
            clock: Clock::default(),
            battery: Battery::default(),
            language: Language::default(),
            volume: Volume::default(),
            microphone: Volume::default(),
            network: Command::default(),
            bluetooth: Command::default(),
            media: Media::default(),
            tray: Tray::default(),
            power: Custom {
                text: "\u{f0425}".into(),
                on_click: POWER_MENU.into(),
                ..Custom::default()
            },
            custom: BTreeMap::new(),
        }
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            format: "%H:%M".into(),
            other_format: "%a, %d %b, %H:%M".into(),
        }
    }
}

impl Default for Battery {
    fn default() -> Self {
        Self {
            warning: 30,
            critical: 15,
        }
    }
}

impl Default for Volume {
    fn default() -> Self {
        Self { step: 2 }
    }
}

impl Default for Media {
    fn default() -> Self {
        Self {
            players: Vec::new(),
            ignore: Vec::new(),
            max_length: 40,
        }
    }
}

impl Default for Tray {
    fn default() -> Self {
        Self {
            icon_size: 16,
            icon_theme: "Adwaita".into(),
            show_passive: false,
        }
    }
}

impl Entry {
    pub fn names(&self) -> &[String] {
        match self {
            Self::One(name) => std::slice::from_ref(name),
            Self::Group(names) => names,
        }
    }
}

impl Position {
    pub fn anchor(self) -> Anchor {
        match self {
            Self::Top => Anchor::TOP,
            Self::Bottom => Anchor::BOTTOM,
        }
    }
}

/// The modules there are. `custom/NAME` is for the ones users make.
const NAMES: [&str; 11] = [
    "workspaces",
    "clock",
    "battery",
    "language",
    "volume",
    "microphone",
    "network",
    "bluetooth",
    "media",
    "tray",
    "power",
];

impl Config {
    /// Finds mistakes that the types do not. The message is for the user.
    pub fn check(&self) -> Result<(), String> {
        let entries = [&self.left, &self.center, &self.right];
        for name in entries.into_iter().flatten().flat_map(Entry::names) {
            let known = match name.strip_prefix("custom/") {
                Some(name) => self.custom.contains_key(name),
                None => NAMES.contains(&name.as_str()),
            };
            if !known {
                return Err(match name.strip_prefix("custom/") {
                    Some(name) => format!("module `custom/{name}` needs a table [custom.{name}]"),
                    None => format!("there is no module `{name}`"),
                });
            }
        }
        if !(1..=256).contains(&self.tray.icon_size) {
            return Err("tray.icon_size must be from 1 to 256".into());
        }
        for format in [&self.clock.format, &self.clock.other_format] {
            jiff::fmt::strtime::format(format, &jiff::ZonedDateTime::now())
                .map_err(|error| format!("bad clock format {format:?}: {error}"))?;
        }
        Ok(())
    }

    /// Of the whole surface.
    pub fn bar_height(&self) -> u32 {
        [self.edge_gap, self.height, self.window_gap]
            .map(u32::from)
            .iter()
            .sum::<u32>()
            .max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(text: &str) -> Result<(), String> {
        let config: Config = toml::from_str(text).map_err(|error| error.to_string())?;
        config.check()
    }

    /// Picks "Log out" in the power menu, with stand-ins for all programs.
    /// Returns what was run.
    fn log_out(name: &str, chickctl: Option<i32>) -> String {
        use std::os::unix::fs::PermissionsExt;

        let folder = std::env::temp_dir().join(format!("chick-bar-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = |name: &str, script: &str| {
            let path = folder.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        };
        program("chick-launch", "echo 'Log out'");
        program("loginctl", "echo loginctl $1");
        if let Some(code) = chickctl {
            program("chickctl", &format!("echo chickctl $*; exit {code}"));
        }
        let mut shell = std::process::Command::new("/bin/sh");
        shell.args(["-c", POWER_MENU]).env("PATH", &folder);
        let output = shell.output().unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn logging_out_quits_the_compositor() {
        assert_eq!(log_out("quit", Some(0)), "chickctl dispatch quit\n");
        // Refused, for example because the screen is locked.
        assert_eq!(log_out("refused", Some(1)), "chickctl dispatch quit\n");
        let other = "chickctl dispatch quit\nloginctl terminate-session\n";
        assert_eq!(log_out("other", Some(3)), other);
        assert_eq!(log_out("missing", None), "loginctl terminate-session\n");
    }

    #[test]
    fn defaults_and_the_example_are_valid() {
        assert_eq!(check(""), Ok(()));
        assert_eq!(check(include_str!("../example.toml")), Ok(()));
    }

    #[test]
    fn reads_groups_and_custom_modules() {
        let text = "left = ['clock', ['custom/a', 'battery']]\n[custom.a]\ntext = 'x'";
        assert_eq!(check(text), Ok(()));
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.left[1].names(), ["custom/a", "battery"]);
        assert_eq!(config.right, Config::default().right);
    }

    #[test]
    fn explains_mistakes() {
        let error = |text| check(text).unwrap_err();
        assert!(error("left = ['clok']").contains("clok"));
        assert!(error("left = ['custom/a']").contains("[custom.a]"));
        assert!(error("[clock]\nformat = '%'").contains("clock format"));
        assert!(error("[tray]\nicon_size = 0").contains("icon_size"));
        assert!(error("[custom.a]\nexe = 'x'").contains("exe"));
    }
}
