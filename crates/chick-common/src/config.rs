//! Loading TOML config files.

use std::io;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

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
    let invalid = |error: &toml::de::Error, key: Option<String>| ConfigError::Invalid {
        path: path.to_owned(),
        line: line_at(text, error.span().map_or(0, |span| span.start)),
        key,
        message: error.message().to_owned(),
    };

    let document = toml::Deserializer::parse(text).map_err(|error| invalid(&error, None))?;
    serde_path_to_error::deserialize(document).map_err(|error| {
        let key = error.path().to_string();
        invalid(error.inner(), (key != ".").then_some(key))
    })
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
}
