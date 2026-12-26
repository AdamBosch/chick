//! The look shared by all programs, read from `theme.toml`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, de};

use crate::config::{self, ConfigError};

/// Colours, font and shape used by every program.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub colors: Colors,
    pub font: Font,
    pub border: Border,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Colors {
    pub background: Color,
    /// Raised or selected areas on top of the background.
    pub surface: Color,
    pub text: Color,
    /// Less important text.
    pub muted: Color,
    /// Focus, highlights and activity.
    pub accent: Color,
    /// Errors, low battery, critical notifications.
    pub urgent: Color,
    pub border: Color,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Font {
    pub family: String,
    /// In logical pixels, before output scaling.
    #[serde(deserialize_with = "font_size")]
    pub size: f32,
}

/// Sizes in logical pixels, before output scaling.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Border {
    pub width: u32,
    pub radius: u32,
}

impl Theme {
    /// Loads `theme.toml` from the config directory. Keys that are not set,
    /// or a missing file, use the built-in theme.
    pub fn load() -> Result<Self, ConfigError> {
        config::load("theme")
    }
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            background: Color::rgb(0x1e, 0x20, 0x27),
            surface: Color::rgb(0x38, 0x3c, 0x4a),
            text: Color::rgb(0xff, 0xff, 0xff),
            muted: Color::rgb(0x9a, 0xa0, 0xad),
            accent: Color::rgb(0x90, 0xb1, 0xb1),
            urgent: Color::rgb(0xeb, 0x4d, 0x4b),
            border: Color::rgb(0x7c, 0x81, 0x8c),
        }
    }
}

impl Default for Font {
    fn default() -> Self {
        Self {
            family: "JetBrainsMono Nerd Font".into(),
            size: 14.0,
        }
    }
}

impl Default for Border {
    fn default() -> Self {
        Self {
            width: 1,
            radius: 10,
        }
    }
}

fn font_size<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
    let size = f32::deserialize(deserializer)?;
    if size.is_finite() && size > 0.0 {
        Ok(size)
    } else {
        Err(de::Error::custom("font size must be greater than 0"))
    }
}

/// An sRGB colour. Alpha is not premultiplied; 255 is opaque.
///
/// Written as `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    /// An opaque colour.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid colour {0:?}, expected \"#rrggbb\" or \"#rrggbbaa\"")]
pub struct ColorError(String);

impl FromStr for Color {
    type Err = ColorError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || ColorError(text.to_owned());
        let digits = text.strip_prefix('#').ok_or_else(error)?;
        // `from_str_radix` accepts a leading `+`, so check the digits first.
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(error());
        }
        let value = u32::from_str_radix(digits, 16).map_err(|_| error())?;
        let [r, g, b, a] = match digits.len() {
            6 => (value << 8 | 0xff).to_be_bytes(),
            8 => value.to_be_bytes(),
            _ => return Err(error()),
        };
        Ok(Self { r, g, b, a })
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { r, g, b, a } = self;
        write!(f, "#{r:02x}{g:02x}{b:02x}")?;
        if *a != 255 {
            write!(f, "{a:02x}")?;
        }
        Ok(())
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_colors() {
        assert_eq!("#383c4a".parse(), Ok(Color::rgb(0x38, 0x3c, 0x4a)));
        let clear = Color {
            r: 0xff,
            g: 0,
            b: 1,
            a: 0x80,
        };
        assert_eq!("#FF000180".parse(), Ok(clear));
    }

    #[test]
    fn rejects_bad_colors() {
        for bad in [
            "",
            "#",
            "383c4a",
            "#fff",
            "#+83c4a",
            "#gggggg",
            "#383c4a000",
            "#ééé",
        ] {
            assert_eq!(bad.parse::<Color>(), Err(ColorError(bad.into())), "{bad}");
        }
    }

    #[test]
    fn color_display_round_trips() {
        for text in ["#383c4a", "#383c4a00"] {
            assert_eq!(text.parse::<Color>().unwrap().to_string(), text);
        }
    }

    #[test]
    fn partial_theme_keeps_other_defaults() {
        let theme: Theme =
            toml::from_str("[colors]\naccent = \"#112233\"\n[font]\nsize = 12").unwrap();
        assert_eq!(theme.colors.accent, Color::rgb(0x11, 0x22, 0x33));
        assert_eq!(theme.colors.text, Colors::default().text);
        assert_eq!(theme.font.size, 12.0);
        assert_eq!(theme.border, Border::default());
    }

    #[test]
    fn rejects_bad_sizes() {
        for bad in [
            "[font]\nsize = 0",
            "[font]\nsize = nan",
            "[border]\nradius = -1",
        ] {
            assert!(toml::from_str::<Theme>(bad).is_err(), "{bad}");
        }
    }
}
