//! The config file.

use serde::{Deserialize, Deserializer, de};

/// `chick-idle.toml`. Commands are run by `sh`. An empty one does nothing.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Locks the screen: before sleep, and on `loginctl lock-session`.
    pub lock: String,
    /// Sleep waits until this has ended.
    pub before_sleep: String,
    pub after_sleep: String,
    /// For `loginctl unlock-session`.
    pub on_unlock: String,
    pub listeners: Vec<Listener>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            lock: "chick-lock --ready-fd $READY_FD".into(),
            before_sleep: String::new(),
            after_sleep: String::new(),
            on_unlock: String::new(),
            listeners: Vec::new(),
        }
    }
}

/// What to do after some time without input.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listener {
    /// In seconds.
    #[serde(deserialize_with = "timeout")]
    pub timeout: u32,
    #[serde(default)]
    pub on_timeout: String,
    /// Only runs if the timeout was reached.
    #[serde(default)]
    pub on_resume: String,
    #[serde(default)]
    pub only_on_battery: bool,
}

/// The protocol counts milliseconds in 32 bits.
const LONGEST: u32 = u32::MAX / 1000;

fn timeout<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let seconds = u32::deserialize(deserializer)?;
    if (1..=LONGEST).contains(&seconds) {
        Ok(seconds)
    } else {
        Err(de::Error::custom(format!(
            "the timeout must be from 1 to {LONGEST} seconds"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_but_the_timeout_is_optional() {
        assert_eq!(toml::from_str::<Config>("").unwrap(), Config::default());
        let config: Config = toml::from_str("lock = \"\"\n[[listeners]]\ntimeout = 60").unwrap();
        assert_eq!(config.lock, "");
        let listener = Listener {
            timeout: 60,
            on_timeout: String::new(),
            on_resume: String::new(),
            only_on_battery: false,
        };
        assert_eq!(config.listeners, [listener]);
    }

    #[test]
    fn rejects_mistakes() {
        for bad in [
            "locker = \"x\"",
            "[[listeners]]\non_timeout = \"x\"",
            "[[listeners]]\ntimeout = 0",
            "[[listeners]]\ntimeout = 4294968",
            "[[listeners]]\ntimeout = 5\non_timeuot = \"x\"",
        ] {
            assert!(toml::from_str::<Config>(bad).is_err(), "{bad}");
        }
    }
}
