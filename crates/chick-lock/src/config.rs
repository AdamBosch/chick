//! The config file.

use chick_common::theme::Color;
use jiff::ZonedDateTime;
use serde::{Deserialize, Deserializer, de};

/// `chick-lock.toml`.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// In the format of `strftime`. Updated once a minute. Empty hides it.
    #[serde(deserialize_with = "format")]
    pub time: String,
    #[serde(deserialize_with = "format")]
    pub date: String,
    /// `None` uses the theme's background.
    pub color: Option<Color>,
    /// For accounts without a password. Otherwise Enter does nothing until
    /// something is typed, so that it does not count as a wrong password.
    pub allow_empty_password: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            time: "%H:%M".into(),
            date: "%a, %-d %b".into(),
            color: None,
            allow_empty_password: false,
        }
    }
}

/// Formats a time. The format was checked when the config was loaded.
pub fn show(format: &str, time: &ZonedDateTime) -> String {
    jiff::fmt::strtime::format(format, time).unwrap_or_default()
}

fn format<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let format = String::deserialize(deserializer)?;
    match jiff::fmt::strtime::format(&format, &ZonedDateTime::now()) {
        Ok(_) => Ok(format),
        Err(error) => Err(de::Error::custom(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_optional() {
        assert_eq!(toml::from_str::<Config>("").unwrap(), Config::default());
        let config: Config = toml::from_str("time = \"\"\ncolor = \"#102030\"").unwrap();
        assert_eq!(config.time, "");
        assert_eq!(config.color, Some(Color::rgb(0x10, 0x20, 0x30)));
        assert_eq!(config.date, Config::default().date);
    }

    #[test]
    fn rejects_mistakes() {
        for bad in [
            "tiem = \"x\"",
            "time = \"%\"",
            "date = 4",
            "color = \"red\"",
        ] {
            assert!(toml::from_str::<Config>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn default_formats() {
        let time: ZonedDateTime = "2026-03-01T07:05[Europe/Stockholm]".parse().unwrap();
        let config = Config::default();
        assert_eq!(show(&config.time, &time), "07:05");
        assert_eq!(show(&config.date, &time), "Sun, 1 Mar");
    }
}
