//! Shared config loading, theme, paths and logging.
//!
//! ```no_run
//! use chick_common::{config, logging, theme::Theme};
//! use serde::Deserialize;
//!
//! #[derive(Debug, Deserialize)]
//! #[serde(default, deny_unknown_fields)]
//! struct Config {
//!     height: u32,
//! }
//!
//! impl Default for Config {
//!     fn default() -> Self {
//!         Self { height: 36 }
//!     }
//! }
//!
//! # fn main() -> Result<(), config::ConfigError> {
//! logging::init();
//! let config: Config = config::load(env!("CARGO_PKG_NAME"))?;
//! let theme = Theme::load()?;
//! # Ok(())
//! # }
//! ```

#[cfg(feature = "login")]
pub mod account;
pub mod config;
pub mod desktop;
pub mod logging;
#[cfg(feature = "login")]
pub mod pam;
#[cfg(feature = "login")]
pub mod password;
pub mod paths;
pub mod theme;
pub mod timer;
