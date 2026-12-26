//! Prints the theme in use: `cargo run -p chick-common --example show-theme`

use std::process::ExitCode;

use chick_common::{logging, paths, theme::Theme};

fn main() -> ExitCode {
    logging::init();
    match Theme::load() {
        Ok(theme) => {
            tracing::info!("config directory: {:?}", paths::config_dir());
            println!("{theme:#?}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            tracing::error!("{error}");
            ExitCode::FAILURE
        }
    }
}
