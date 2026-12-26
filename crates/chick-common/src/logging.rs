//! Logging setup. Programs log with the macros from the `tracing` crate.

use std::io::{self, IsTerminal};

use tracing_subscriber::filter::LevelFilter;

const VARIABLE: &str = "CHICK_LOG";
const DEFAULT: LevelFilter = LevelFilter::INFO;

/// Starts logging to stderr. Call it once, first thing in `main`.
///
/// `CHICK_LOG` sets the level: `off`, `error`, `warn`, `info` (the default),
/// `debug` or `trace`. Calling this again does nothing.
pub fn init() {
    let value = std::env::var_os(VARIABLE).unwrap_or_default();
    let value = value.to_string_lossy();
    let level = parse_level(&value);

    let started = tracing_subscriber::fmt()
        .with_max_level(level.unwrap_or(DEFAULT))
        .with_writer(io::stderr)
        // It would report failed writes to stderr too, and panic when that fails.
        // A program must not end because nobody reads its log.
        .log_internal_errors(false)
        .with_ansi(io::stderr().is_terminal())
        .try_init()
        .is_ok();

    if started && level.is_none() {
        tracing::warn!(
            "ignoring {VARIABLE}={value:?}: expected off, error, warn, info, debug or trace"
        );
    }
}

/// Returns `None` if the value is not a known level.
fn parse_level(value: &str) -> Option<LevelFilter> {
    match value.trim().to_ascii_lowercase().as_str() {
        "" => Some(DEFAULT),
        "off" => Some(LevelFilter::OFF),
        "error" => Some(LevelFilter::ERROR),
        "warn" => Some(LevelFilter::WARN),
        "info" => Some(LevelFilter::INFO),
        "debug" => Some(LevelFilter::DEBUG),
        "trace" => Some(LevelFilter::TRACE),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_levels() {
        assert_eq!(parse_level(""), Some(LevelFilter::INFO));
        assert_eq!(parse_level("off"), Some(LevelFilter::OFF));
        assert_eq!(parse_level(" Debug "), Some(LevelFilter::DEBUG));
        assert_eq!(parse_level("loud"), None);
    }

    #[test]
    fn init_twice_is_harmless() {
        init();
        init();
    }
}
