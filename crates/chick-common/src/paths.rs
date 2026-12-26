//! The directories chick programs use, following the XDG base directory spec.
//!
//! These functions only work out paths. They do not create anything.

use std::ffi::OsString;
use std::path::PathBuf;

const APP_DIR: &str = "chick";

/// A directory could not be worked out from the environment.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("neither {0} nor HOME is set to an absolute path")]
    NoHome(&'static str),
    #[error("XDG_RUNTIME_DIR is not set to an absolute path")]
    NoRuntimeDir,
}

/// Config files: `$XDG_CONFIG_HOME/chick`, or `~/.config/chick`.
pub fn config_dir() -> Result<PathBuf, PathError> {
    home_based(env, "XDG_CONFIG_HOME", ".config")
}

/// Data to keep between runs, such as history: `$XDG_STATE_HOME/chick`, or
/// `~/.local/state/chick`.
pub fn state_dir() -> Result<PathBuf, PathError> {
    home_based(env, "XDG_STATE_HOME", ".local/state")
}

/// Data that is safe to delete: `$XDG_CACHE_HOME/chick`, or `~/.cache/chick`.
pub fn cache_dir() -> Result<PathBuf, PathError> {
    home_based(env, "XDG_CACHE_HOME", ".cache")
}

/// Sockets and other files for this login: `$XDG_RUNTIME_DIR/chick`.
///
/// There is no fallback, because other places may be readable by other users.
pub fn runtime_dir() -> Result<PathBuf, PathError> {
    runtime(env)
}

/// Where programs install shared data, such as icons, the most important first:
/// `$XDG_DATA_HOME` and `$XDG_DATA_DIRS`, or their defaults.
pub fn data_dirs() -> Vec<PathBuf> {
    data(env)
}

fn env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// Reads a path variable. The XDG spec says to ignore relative paths.
fn absolute(env: impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    env(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

fn home_based(
    env: impl Fn(&str) -> Option<OsString>,
    variable: &'static str,
    fallback: &str,
) -> Result<PathBuf, PathError> {
    absolute(&env, variable)
        .or_else(|| absolute(&env, "HOME").map(|home| home.join(fallback)))
        .map(|base| base.join(APP_DIR))
        .ok_or(PathError::NoHome(variable))
}

fn runtime(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, PathError> {
    absolute(env, "XDG_RUNTIME_DIR")
        .map(|base| base.join(APP_DIR))
        .ok_or(PathError::NoRuntimeDir)
}

fn data(env: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let home = absolute(&env, "XDG_DATA_HOME")
        .or_else(|| absolute(&env, "HOME").map(|home| home.join(".local/share")));
    let shared = env("XDG_DATA_DIRS").filter(|value| !value.is_empty());
    let shared = shared.unwrap_or("/usr/local/share:/usr/share".into());
    let shared = std::env::split_paths(&shared).filter(|path| path.is_absolute());
    home.into_iter().chain(shared).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.into())
        }
    }

    fn config(vars: &[(&str, &str)]) -> Result<PathBuf, PathError> {
        home_based(fake(vars), "XDG_CONFIG_HOME", ".config")
    }

    #[test]
    fn xdg_variable_wins_over_home() {
        let vars = [("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home/me")];
        assert_eq!(config(&vars), Ok("/xdg/chick".into()));
    }

    #[test]
    fn falls_back_to_home() {
        let expected = Ok("/home/me/.config/chick".into());
        assert_eq!(config(&[("HOME", "/home/me")]), expected);
        for ignored in ["", "relative/path"] {
            let vars = [("XDG_CONFIG_HOME", ignored), ("HOME", "/home/me")];
            assert_eq!(config(&vars), expected);
        }
    }

    #[test]
    fn missing_variables_are_errors() {
        assert_eq!(config(&[]), Err(PathError::NoHome("XDG_CONFIG_HOME")));
        assert_eq!(
            runtime(fake(&[("HOME", "/home/me")])),
            Err(PathError::NoRuntimeDir)
        );
    }

    #[test]
    fn data_dirs_start_at_home() {
        let paths = |vars: &[(&str, &str)]| data(fake(vars));
        assert_eq!(
            paths(&[("HOME", "/me")]),
            ["/me/.local/share", "/usr/local/share", "/usr/share"].map(PathBuf::from)
        );
        let vars = [("XDG_DATA_HOME", "/data"), ("XDG_DATA_DIRS", "/a:b:/c")];
        assert_eq!(paths(&vars), ["/data", "/a", "/c"].map(PathBuf::from));
    }

    #[test]
    fn runtime_dir_uses_its_variable() {
        let vars = [("XDG_RUNTIME_DIR", "/run/user/1000")];
        assert_eq!(runtime(fake(&vars)), Ok("/run/user/1000/chick".into()));
    }
}
