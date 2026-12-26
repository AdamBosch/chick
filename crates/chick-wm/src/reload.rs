//! Reading the config again while running.

use std::path::PathBuf;

use chick_common::config::{self as files, ConfigError};
use chick_common::theme::Theme;
use smithay::input::keyboard::XkbConfig;

use crate::config::{Config, Input};
use crate::state::State;

/// Reads the config from its usual place, or from this file.
pub fn load(path: Option<&PathBuf>) -> Result<(Config, Theme), ConfigError> {
    Ok((load_config(path)?, Theme::load()?))
}

/// The same, but a file with a mistake counts as missing.
pub fn load_anyway(path: Option<&PathBuf>) -> (Config, Theme) {
    fn or_default<T: Default>(loaded: Result<T, ConfigError>) -> T {
        loaded.unwrap_or_else(|error| {
            tracing::error!("using the defaults: {error}");
            T::default()
        })
    }
    (or_default(load_config(path)), or_default(Theme::load()))
}

fn load_config(path: Option<&PathBuf>) -> Result<Config, ConfigError> {
    match path {
        Some(path) => files::load_file(path),
        None => files::load(env!("CARGO_PKG_NAME")),
    }
}

pub fn keymap(input: &Input) -> XkbConfig<'_> {
    XkbConfig {
        layout: &input.keyboard_layout,
        variant: &input.keyboard_variant,
        options: (!input.keyboard_options.is_empty()).then(|| input.keyboard_options.clone()),
        ..Default::default()
    }
}

fn same_keymap(a: &Input, b: &Input) -> bool {
    let keymap = |input: &Input| {
        (
            input.keyboard_layout.clone(),
            input.keyboard_variant.clone(),
            input.keyboard_options.clone(),
        )
    };
    keymap(a) == keymap(b)
}

impl State {
    /// If anything is wrong, the old config stays in use.
    pub fn reload(&mut self) -> Result<(), String> {
        let loaded = load(self.config_path.as_ref()).map_err(|error| error.to_string());
        let result = loaded.and_then(|(config, theme)| self.apply(config, theme));
        match &result {
            Ok(()) => tracing::info!("read the config again"),
            Err(error) => tracing::error!("keeping the old config: {error}"),
        }
        self.announce_reload(result.clone().err());
        result
    }

    fn apply(&mut self, mut config: Config, theme: Theme) -> Result<(), String> {
        // Not from the file, so it stays.
        config.kiosk = self.config.kiosk;
        // The only step that can fail comes first.
        if let Some(keyboard) = self.seat.get_keyboard() {
            let input = &config.input;
            if !same_keymap(input, &self.config.input) {
                keyboard
                    .set_xkb_config(self, keymap(input))
                    .map_err(|error| format!("cannot use the keyboard layout: {error}"))?;
            }
            let before = &self.config.input;
            if (input.repeat_rate, input.repeat_delay) != (before.repeat_rate, before.repeat_delay)
            {
                keyboard.change_repeat_info(input.repeat_rate.into(), input.repeat_delay.into());
            }
        }

        let old = std::mem::replace(&mut self.config, config);
        self.theme = theme;
        self.stop_repeat();
        self.modes = self.config.key_modes(self.backend.is_nested());
        self.always_binds = self.config.always_binds(self.backend.is_nested());
        if !self.modes.contains_key(&self.mode) {
            self.mode = chick_ipc::DEFAULT_MODE.to_owned();
        }

        // What was changed with an action stays, unless the config changed too.
        let options = self.config.options();
        let ratio_changed = options.master_ratio != self.options.master_ratio;
        self.options = options;
        let (before, layouts) = (old.workspace_layouts(), self.config.workspace_layouts());
        let homes = self.config.workspace_homes();
        if before.len() != layouts.len() || old.workspace_homes() != homes {
            self.workspaces.reconfigure(&layouts, &homes, &self.options);
        }
        for (index, workspace) in self.workspaces.all_mut().enumerate() {
            if ratio_changed {
                workspace.set_master_ratio(self.options.master_ratio);
            }
            if let (Some(before), Some(now)) = (before.get(index), layouts.get(index))
                && before != now
            {
                workspace.set_kind(*now);
            }
        }

        if old.input != self.config.input {
            self.backend.configure_devices(&self.config.input);
        }
        if old.outputs != self.config.outputs {
            self.reconfigure_outputs(&old);
        }
        self.place_screens();
        // Turning it off would end programs, so that waits for the next start.
        if self.config.xwayland && !self.config.kiosk && self.x11.display.is_none() {
            self.start_xwayland();
        }
        Ok(())
    }
}
