//! Loading TOML config files.

use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use toml::Spanned;
use toml::de::{DeTable, DeValue};

use crate::paths::{self, PathError};

/// A config file could not be loaded. The message is meant for the user.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot find the config directory: {0}")]
    Path(#[from] PathError),
    #[error("cannot read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("{}:{line}: {}{message}", path.display(), key_prefix(key))]
    Invalid {
        path: PathBuf,
        /// Counted from 1.
        line: usize,
        /// Dotted path to the key. `None` for syntax errors and for problems
        /// with the file as a whole.
        key: Option<String>,
        message: String,
    },
}

fn key_prefix(key: &Option<String>) -> String {
    key.as_ref().map(|k| format!("`{k}`: ")).unwrap_or_default()
}

/// Loads `<config dir>/<program>.toml`, for example `chick-bar.toml`.
///
/// A missing file gives `T::default()`. Put `#[serde(default,
/// deny_unknown_fields)]` on `T` and the structs inside it, so that files may
/// set only some keys and typing mistakes are reported.
pub fn load<T: DeserializeOwned + Default>(program: &str) -> Result<T, ConfigError> {
    load_file(&paths::config_dir()?.join(format!("{program}.toml")))
}

/// Like [`load`], for a specific file, such as one given with `--config`.
///
/// A missing file still gives the defaults.
pub fn load_file<T: DeserializeOwned + Default>(path: &Path) -> Result<T, ConfigError> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text, path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            tracing::debug!("no config at {}, using defaults", path.display());
            Ok(T::default())
        }
        Err(source) => Err(ConfigError::Read {
            path: path.to_owned(),
            source,
        }),
    }
}

/// `path` is only used in errors.
fn parse<T: DeserializeOwned>(text: &str, path: &Path) -> Result<T, ConfigError> {
    toml::from_str(text).map_err(|error| invalid(text, path, &error))
}

fn invalid(text: &str, path: &Path, error: &toml::de::Error) -> ConfigError {
    let start = error.span().map_or(0, |span| span.start);
    // The error only knows the place. This fails for syntax errors, which have no key.
    let document = DeTable::parse(text).ok();
    ConfigError::Invalid {
        path: path.to_owned(),
        line: line_at(text, start),
        key: document.and_then(|document| key_in_table(document.get_ref(), start)),
        message: error.message().to_owned(),
    }
}

/// Dotted path to what is at `offset` in the file.
fn key_in_table(table: &DeTable, offset: usize) -> Option<String> {
    table.iter().find_map(|(key, value)| {
        let inner = match key.span().contains(&offset) {
            true => String::new(),
            false => key_in_value(value, offset)?,
        };
        Some(join(key.get_ref(), &inner))
    })
}

/// Empty if it is the value itself.
fn key_in_value(value: &Spanned<DeValue>, offset: usize) -> Option<String> {
    let inner = match value.get_ref() {
        // The place of a table can be only its header, so always look inside.
        DeValue::Table(table) => key_in_table(table, offset),
        DeValue::Array(items) => (items.iter().enumerate()).find_map(|(index, item)| {
            let inner = key_in_value(item, offset)?;
            Some(join(&format!("[{index}]"), &inner))
        }),
        _ => None,
    };
    inner.or_else(|| value.span().contains(&offset).then(String::new))
}

fn join(outer: &str, inner: &str) -> String {
    let dot = if inner.is_empty() || inner.starts_with('[') {
        ""
    } else {
        "."
    };
    format!("{outer}{dot}{inner}")
}

/// The line, counted from 1, that holds the byte at `offset`.
fn line_at(text: &str, offset: usize) -> usize {
    let before = text.bytes().take(offset);
    before.filter(|&byte| byte == b'\n').count() + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct Sample {
        name: String,
        clock: Clock,
    }

    #[derive(Debug, Default, PartialEq, Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct Clock {
        interval: u32,
        zones: Vec<String>,
    }

    impl Default for Sample {
        fn default() -> Self {
            Self {
                name: "bar".into(),
                clock: Clock::default(),
            }
        }
    }

    fn sample(text: &str) -> Result<Sample, ConfigError> {
        parse(text, Path::new("test.toml"))
    }

    fn message(text: &str) -> String {
        sample(text).unwrap_err().to_string()
    }

    #[test]
    fn missing_file_gives_defaults() {
        let path = Path::new("/nonexistent/chick/test.toml");
        assert_eq!(load_file::<Sample>(path).unwrap(), Sample::default());
    }

    #[test]
    fn unreadable_file_is_an_error() {
        // A directory exists but cannot be read as a file.
        let path = Path::new(env!("CARGO_MANIFEST_DIR"));
        let error = load_file::<Sample>(path).unwrap_err();
        assert!(matches!(error, ConfigError::Read { .. }), "{error}");
    }

    #[test]
    fn reads_a_file_from_disk() {
        // Any real TOML file will do: this one has keys Sample does not know.
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
        let error = load_file::<Sample>(path).unwrap_err();
        assert!(matches!(error, ConfigError::Invalid { .. }), "{error}");
    }

    #[test]
    fn empty_and_partial_files_keep_other_defaults() {
        assert_eq!(sample("").unwrap(), Sample::default());
        let partial = sample("[clock]\ninterval = 5").unwrap();
        assert_eq!(partial.name, "bar");
        assert_eq!(partial.clock.interval, 5);
    }

    #[test]
    fn wrong_type_names_line_and_key() {
        let text = message("name = \"x\"\n\n[clock]\ninterval = \"soon\"\n");
        assert!(
            text.starts_with("test.toml:4: `clock.interval`: "),
            "{text}"
        );
    }

    #[test]
    fn wrong_list_item_names_its_index_and_line() {
        let text = message("[clock]\nzones = [\n  \"UTC\",\n  7,\n]\n");
        assert!(
            text.starts_with("test.toml:4: `clock.zones[1]`: "),
            "{text}"
        );
    }

    #[test]
    fn unknown_key_is_named() {
        let text = message("[clock]\ninterval = 1\nintervall = 2\n");
        assert!(text.starts_with("test.toml:3: "), "{text}");
        assert!(text.contains("intervall"), "{text}");
    }

    #[test]
    fn syntax_error_names_line() {
        let text = message("name = \"x\"\n[clock\n");
        assert!(text.starts_with("test.toml:2: "), "{text}");
    }

    #[test]
    fn finds_keys_in_every_kind_of_table() {
        for (text, key) in [
            ("clock = 3", "clock"),
            ("clock.interval = -1", "clock.interval"),
            ("clock = { interval = -1 }", "clock.interval"),
            ("clock = { zones = [\"a\", 1] }", "clock.zones[1]"),
            ("[clock]\nother = 1", "clock.other"),
            ("other = 1", "other"),
        ] {
            let text = message(text);
            assert!(text.contains(&format!(": `{key}`: ")), "{text}");
        }
    }
}
