//! The config file.

use std::time::Duration;

use chick_common::theme::{Color, Theme};
use chick_ui::Anchor;
use serde::{Deserialize, Deserializer, de};

use crate::store::{Rules, Urgency};

/// `chick-notify.toml`. Sizes are in logical pixels.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub position: Position,
    /// A connector, such as `eDP-1`. Without it, or if it is not connected, the
    /// compositor chooses.
    pub output: Option<String>,
    /// Also show them above fullscreen windows.
    pub above_fullscreen: bool,
    #[serde(deserialize_with = "width")]
    pub width: u32,
    /// To the edges of the screen.
    #[serde(deserialize_with = "distance")]
    pub margin: u32,
    /// Between notifications.
    #[serde(deserialize_with = "distance")]
    pub gap: u32,
    /// The rest is only counted.
    pub max_visible: usize,
    pub body_lines: usize,
    /// The longer side. 0 shows no icons.
    #[serde(deserialize_with = "icon_size")]
    pub icon_size: u32,
    pub icon_theme: String,
    /// How many closed ones to remember.
    pub history: usize,
    pub low: Style,
    pub normal: Style,
    pub critical: Style,
}

/// For one urgency. What is not set comes from the theme.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Style {
    /// In seconds, for programs that do not ask for a time. 0 is never.
    pub timeout: Option<u32>,
    pub background: Option<Color>,
    pub text: Option<Color>,
    pub border: Option<Color>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Position {
    TopLeft,
    Top,
    #[default]
    TopRight,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            position: Position::default(),
            output: None,
            above_fullscreen: false,
            width: 360,
            margin: 10,
            gap: 8,
            max_visible: 5,
            body_lines: 6,
            icon_size: 48,
            icon_theme: "Adwaita".into(),
            history: 20,
            low: Style::default(),
            normal: Style::default(),
            critical: Style::default(),
        }
    }
}

impl Position {
    pub fn anchor(self) -> Anchor {
        match self {
            Self::TopLeft => Anchor::TOP | Anchor::LEFT,
            Self::Top => Anchor::TOP,
            Self::TopRight => Anchor::TOP | Anchor::RIGHT,
            Self::BottomLeft => Anchor::BOTTOM | Anchor::LEFT,
            Self::Bottom => Anchor::BOTTOM,
            Self::BottomRight => Anchor::BOTTOM | Anchor::RIGHT,
        }
    }

    pub fn is_bottom(self) -> bool {
        self.anchor().contains(Anchor::BOTTOM)
    }
}

/// The colours of a notification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub background: Color,
    pub text: Color,
    pub border: Color,
}

impl Config {
    fn style(&self, urgency: Urgency) -> &Style {
        match urgency {
            Urgency::Low => &self.low,
            Urgency::Normal => &self.normal,
            Urgency::Critical => &self.critical,
        }
    }

    pub fn look(&self, urgency: Urgency, theme: &Theme) -> Look {
        let style = self.style(urgency);
        let colors = &theme.colors;
        let (text, border) = match urgency {
            Urgency::Low => (colors.muted, colors.border),
            Urgency::Normal => (colors.text, colors.border),
            Urgency::Critical => (colors.text, colors.urgent),
        };
        Look {
            background: style.background.unwrap_or(colors.background),
            text: style.text.unwrap_or(text),
            border: style.border.unwrap_or(border),
        }
    }

    pub fn rules(&self) -> Rules {
        let timeout = |urgency, default| {
            let seconds = self.style(urgency).timeout.unwrap_or(default);
            (seconds > 0).then(|| Duration::from_secs(seconds.into()))
        };
        Rules {
            timeouts: [
                timeout(Urgency::Low, 5),
                timeout(Urgency::Normal, 5),
                timeout(Urgency::Critical, 0),
            ],
            history: self.history,
        }
    }
}

fn limited<'de, D: Deserializer<'de>>(
    deserializer: D,
    smallest: u32,
    largest: u32,
) -> Result<u32, D::Error> {
    let value = u32::deserialize(deserializer)?;
    if (smallest..=largest).contains(&value) {
        Ok(value)
    } else {
        let message = format!("must be from {smallest} to {largest}");
        Err(de::Error::custom(message))
    }
}

fn width<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    limited(deserializer, 150, 2000)
}

fn distance<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    limited(deserializer, 0, 1000)
}

fn icon_size<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    // At least 50 pixels are left for the text at the smallest width.
    limited(deserializer, 0, 64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_optional() {
        let config: Config = toml::from_str("").unwrap();
        assert_eq!(config, Config::default());
        let five = Some(Duration::from_secs(5));
        assert_eq!(config.rules().timeouts, [five, five, None]);
        let theme = Theme::default();
        let critical = config.look(Urgency::Critical, &theme);
        assert_eq!(critical.border, theme.colors.urgent);
    }

    #[test]
    fn styles_override_the_theme() {
        let text = "position = \"bottom-left\"\n[critical]\ntimeout = 9\n[low]\ntimeout = 0\n\
                    text = \"#112233\"";
        let config: Config = toml::from_str(text).unwrap();
        assert!(config.position.is_bottom());
        let timeouts = config.rules().timeouts;
        assert_eq!(timeouts[0], None);
        assert_eq!(timeouts[2], Some(Duration::from_secs(9)));
        let look = config.look(Urgency::Low, &Theme::default());
        assert_eq!(look.text, Color::rgb(0x11, 0x22, 0x33));
    }

    #[test]
    fn rejects_mistakes() {
        for bad in [
            "width = 0",
            "width = 100000",
            "margin = -1",
            "icon_size = 1000",
            "position = \"middle\"",
            "[high]\ntimeout = 1",
            "[low]\ntimeuot = 1",
        ] {
            assert!(toml::from_str::<Config>(bad).is_err(), "{bad}");
        }
    }
}
