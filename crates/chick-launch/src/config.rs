//! The config file.

use serde::{Deserialize, Deserializer, de};

/// `chick-launch.toml`. Sizes are in logical pixels.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    #[serde(deserialize_with = "width")]
    pub width: u32,
    /// How many entries to show at once.
    #[serde(deserialize_with = "lines")]
    pub lines: usize,
    pub prompt: String,
    /// The longer side. 0 shows no icons.
    #[serde(deserialize_with = "icon_size")]
    pub icon_size: u32,
    pub icon_theme: String,
    /// Runs programs that need a terminal, whose command is added at the end.
    /// Empty looks for one.
    pub terminal: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            width: 480,
            lines: 10,
            prompt: "> ".into(),
            icon_size: 24,
            icon_theme: "Adwaita".into(),
            terminal: Vec::new(),
        }
    }
}

pub const WIDTHS: (u32, u32) = (100, 4000);
pub const LINES: (u32, u32) = (1, 100);

/// Also for the command line.
pub fn in_range(value: u32, (least, most): (u32, u32)) -> Result<u32, String> {
    if (least..=most).contains(&value) {
        Ok(value)
    } else {
        Err(format!("must be from {least} to {most}"))
    }
}

fn number<'de, D: Deserializer<'de>>(from: D, range: (u32, u32)) -> Result<u32, D::Error> {
    in_range(u32::deserialize(from)?, range).map_err(de::Error::custom)
}

fn width<'de, D: Deserializer<'de>>(from: D) -> Result<u32, D::Error> {
    number(from, WIDTHS)
}

fn lines<'de, D: Deserializer<'de>>(from: D) -> Result<usize, D::Error> {
    number(from, LINES).map(|lines| lines as usize)
}

fn icon_size<'de, D: Deserializer<'de>>(from: D) -> Result<u32, D::Error> {
    number(from, (0, 64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_partial_file() {
        let config: Config = toml::from_str("lines = 5\nterminal = [\"foot\", \"-e\"]").unwrap();
        assert_eq!((config.lines, config.width), (5, 480));
        assert_eq!(config.terminal, ["foot", "-e"]);
    }

    #[test]
    fn rejects_mistakes() {
        for text in ["lines = 0", "width = 5", "icon_size = 65", "colour = 1"] {
            assert!(toml::from_str::<Config>(text).is_err(), "{text}");
        }
    }
}
