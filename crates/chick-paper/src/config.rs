//! The config file, and what it means for each output.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chick_common::theme::Color;
use serde::Deserialize;

/// `chick-paper.toml`. The keys at the top are for all outputs.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    image: Option<PathBuf>,
    mode: Option<Mode>,
    color: Option<Color>,
    /// By connector, such as `eDP-1`.
    outputs: HashMap<String, OutputConfig>,
}

/// Changes for one output. Keys that are not set come from the top.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct OutputConfig {
    image: Option<PathBuf>,
    mode: Option<Mode>,
    color: Option<Color>,
}

/// How an image is placed on an output of another size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Cover the output and cut off what sticks out.
    #[default]
    Fill,
    /// Show the whole image, with bars where it does not reach.
    Fit,
    /// Do not resize: one image pixel is one screen pixel.
    #[serde(alias = "center")]
    Centre,
    /// Repeat from the top-left corner, without resizing.
    Tile,
}

/// What to show on one output.
#[derive(Debug, Clone, PartialEq)]
pub struct Wallpaper {
    pub image: Option<PathBuf>,
    pub mode: Mode,
    /// Behind the image. `None` means the theme's background.
    pub color: Option<Color>,
}

impl Config {
    pub fn wallpaper(&self, output: Option<&str>) -> Wallpaper {
        let own = output.and_then(|name| self.outputs.get(name));
        let image = own.and_then(|own| own.image.as_ref());
        Wallpaper {
            image: (image.or(self.image.as_ref()))
                // An empty path turns off the image for one output.
                .filter(|path| !path.as_os_str().is_empty())
                .cloned(),
            mode: (own.and_then(|own| own.mode))
                .or(self.mode)
                .unwrap_or_default(),
            color: own.and_then(|own| own.color).or(self.color),
        }
    }

    /// Makes image paths absolute: `~/` is the home directory, and relative
    /// paths start at `base`, the directory of the config file.
    pub fn resolve_paths(&mut self, base: &Path, home: Option<&Path>) {
        let own = self.outputs.values_mut().map(|own| &mut own.image);
        for path in own.chain([&mut self.image]).flatten() {
            if path.as_os_str().is_empty() {
                continue;
            }
            *path = match (path.strip_prefix("~"), home) {
                (Ok(rest), Some(home)) => home.join(rest),
                _ => base.join(&path),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(text: &str) -> Config {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn no_config_shows_only_a_colour() {
        let expected = Wallpaper {
            image: None,
            mode: Mode::Fill,
            color: None,
        };
        assert_eq!(Config::default().wallpaper(Some("eDP-1")), expected);
        assert_eq!(config("").wallpaper(None), expected);
    }

    #[test]
    fn outputs_change_only_the_keys_they_set() {
        let config = config(
            r##"
            image = "/all.png"
            mode = "fit"
            color = "#102030"
            [outputs.eDP-1]
            image = "/laptop.png"
            [outputs.HDMI-A-1]
            mode = "tile"
            color = "#ffffff"
            "##,
        );
        let all = Wallpaper {
            image: Some("/all.png".into()),
            mode: Mode::Fit,
            color: Some(Color::rgb(0x10, 0x20, 0x30)),
        };
        assert_eq!(config.wallpaper(None), all);
        assert_eq!(config.wallpaper(Some("DP-9")), all);
        let laptop = Wallpaper {
            image: Some("/laptop.png".into()),
            ..all.clone()
        };
        assert_eq!(config.wallpaper(Some("eDP-1")), laptop);
        let monitor = Wallpaper {
            mode: Mode::Tile,
            color: Some(Color::rgb(255, 255, 255)),
            ..all
        };
        assert_eq!(config.wallpaper(Some("HDMI-A-1")), monitor);
    }

    #[test]
    fn empty_path_turns_the_image_off() {
        let mut config = config("image = \"/all.png\"\n[outputs.eDP-1]\nimage = \"\"");
        config.resolve_paths(Path::new("/config"), None);
        assert_eq!(config.wallpaper(Some("eDP-1")).image, None);
        assert!(config.wallpaper(None).image.is_some());
    }

    #[test]
    fn paths_become_absolute() {
        let resolve = |path: &str| {
            let mut config = Config {
                image: Some(path.into()),
                ..Config::default()
            };
            config.resolve_paths(Path::new("/config"), Some(Path::new("/home/me")));
            config.image.unwrap()
        };
        assert_eq!(resolve("~/a.png"), Path::new("/home/me/a.png"));
        assert_eq!(resolve("a.png"), Path::new("/config/a.png"));
        assert_eq!(resolve("/a.png"), Path::new("/a.png"));
        assert_eq!(resolve("~a.png"), Path::new("/config/~a.png"));
    }

    #[test]
    fn both_spellings_of_centre_work() {
        for spelling in ["centre", "center"] {
            let config = config(&format!("mode = \"{spelling}\""));
            assert_eq!(config.wallpaper(None).mode, Mode::Centre);
        }
    }

    #[test]
    fn typing_mistakes_are_errors() {
        for text in [
            "mod = \"fit\"",
            "[outputs.a]\nmod = \"fit\"",
            "mode = \"x\"",
        ] {
            assert!(toml::from_str::<Config>(text).is_err(), "{text}");
        }
    }
}
