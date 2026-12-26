//! Wallpaper daemon. Replaces: hyprpaper, swaybg.

mod config;
mod picture;

use std::collections::HashMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use calloop::signals::{Signal, Signals};
use chick_common::config::{ConfigError, load_file};
use chick_common::theme::Theme;
use chick_common::{logging, paths};
use chick_ui::{App, Canvas, Image, Layer, LayerOptions, Output, Rect, SurfaceId, Ui};

use crate::config::{Config, Mode};

const USAGE: &str = "\
Shows a wallpaper on every output.

Usage: chick-paper [--config FILE]

Options:
  -c, --config FILE  Use this instead of ~/.config/chick/chick-paper.toml
  -h, --help         Show this help
  -V, --version      Show the version

Send SIGHUP to load the config and the images again.";

struct Paper {
    config_path: PathBuf,
    settings: Settings,
    shown: HashMap<SurfaceId, Shown>,
    /// The images on screen, so that outputs of the same size share the work.
    /// `None` if one could not be loaded, to report that only once.
    pictures: HashMap<PictureKey, Option<Rc<Picture>>>,
}

struct Settings {
    config: Config,
    theme: Theme,
}

/// The wallpaper of one output.
struct Shown {
    output: Option<String>,
    /// What was drawn last.
    picture: Option<PictureKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PictureKey {
    path: PathBuf,
    mode: Mode,
    /// Of the output, in physical pixels.
    size: (u32, u32),
}

/// An image at its final size, in physical pixels.
struct Picture {
    image: Image,
    position: (u32, u32),
}

impl Settings {
    fn load(path: &Path) -> Result<Self, ConfigError> {
        let mut config: Config = load_file(path)?;
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let base = path.parent().unwrap_or(Path::new(""));
        config.resolve_paths(base, home.as_deref());
        let theme = Theme::load()?;
        Ok(Self { config, theme })
    }
}

impl Paper {
    /// Keeps the current wallpaper if the config has a mistake.
    fn reload(&mut self, ui: &mut Ui<Self>) {
        match Settings::load(&self.config_path) {
            Ok(settings) => {
                tracing::info!("loaded the config again");
                self.settings = settings;
                // The files may have changed too.
                self.pictures.clear();
                ui.redraw_all();
            }
            Err(error) => tracing::error!("keeping the old config: {error}"),
        }
    }

    fn picture(&mut self, key: &PictureKey) -> Option<Rc<Picture>> {
        if let Some(known) = self.pictures.get(key) {
            return known.clone();
        }
        let picture = Picture::load(key).map(Rc::new);
        self.pictures.insert(key.clone(), picture.clone());
        picture
    }

    /// Forgets images that are on no output any more.
    fn drop_unused(&mut self) {
        let shown = &self.shown;
        self.pictures
            .retain(|key, _| shown.values().any(|s| s.picture.as_ref() == Some(key)));
    }
}

impl Picture {
    fn load(key: &PictureKey) -> Option<Self> {
        let path = key.path.display();
        let image = match picture::load(&key.path) {
            Ok(image) if image.width() > 0 && image.height() > 0 => image,
            Ok(_) => {
                tracing::error!("cannot show {path}: it is empty");
                return None;
            }
            Err(error) => {
                tracing::error!("cannot load {path}: {error}");
                return None;
            }
        };
        tracing::debug!("loaded {path} for {:?} pixels", key.size);
        // This also frees the image at its full size.
        let placed = picture::place(image, key.mode, key.size);
        let (width, height) = placed.pixels.dimensions();
        Some(Self {
            image: Image::from_rgba(width, height, placed.pixels.into_raw())?,
            position: placed.position,
        })
    }
}

impl App for Paper {
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        let surface = ui.layer_surface(LayerOptions {
            output: Some(output.id),
            layer: Layer::Background,
            // Also cover the space behind bars.
            exclusive_zone: -1,
            click_through: true,
            ..LayerOptions::new("chick-paper")
        });
        if let Some(surface) = surface {
            let shown = Shown {
                output: output.name.clone(),
                picture: None,
            };
            self.shown.insert(surface, shown);
        }
    }

    fn closed(&mut self, _ui: &mut Ui<Self>, surface: SurfaceId) {
        self.shown.remove(&surface);
        self.drop_unused();
    }

    // Loading an image here blocks for a moment. That is fine, as nothing else
    // needs an answer, and it avoids showing an empty background first.
    fn draw(&mut self, surface: SurfaceId, canvas: &mut Canvas) {
        let Some(shown) = self.shown.get(&surface) else {
            return;
        };
        let wallpaper = self.settings.config.wallpaper(shown.output.as_deref());

        let (width, height) = canvas.size();
        let scale = canvas.scale();
        let physical = |length: f32| ((length * scale).round() as u32).max(1);
        let key = wallpaper.image.map(|path| PictureKey {
            path,
            mode: wallpaper.mode,
            size: (physical(width), physical(height)),
        });
        let picture = key.as_ref().and_then(|key| self.picture(key));

        let theme = &self.settings.theme;
        let color = wallpaper.color.unwrap_or(theme.colors.background);
        canvas.rect(Rect::new(0.0, 0.0, width, height), color);
        if let Some(picture) = picture {
            let logical = |length: u32| length as f32 / scale;
            let rect = Rect::new(
                logical(picture.position.0),
                logical(picture.position.1),
                logical(picture.image.width()),
                logical(picture.image.height()),
            );
            canvas.image(&picture.image, rect);
        }

        if let Some(shown) = self.shown.get_mut(&surface) {
            shown.picture = key;
        }
        self.drop_unused();
    }
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Run { config: Option<PathBuf> },
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut config = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-c" | "--config") => {
                let path = args.next().ok_or("--config needs a file")?;
                config = Some(path.into());
            }
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-V" | "--version") => return Ok(Command::Version),
            _ => return Err(format!("unknown argument {arg:?}, see --help")),
        }
    }
    Ok(Command::Run { config })
}

fn run(config: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    let config_path = match config {
        Some(path) => path,
        None => paths::config_dir()?.join("chick-paper.toml"),
    };
    let settings = Settings::load(&config_path)?;
    chick_ui::run(|ui: &mut Ui<Paper>| {
        let hangup = Signals::new(&[Signal::SIGHUP])?;
        ui.loop_handle()
            .insert_source(hangup, |_, _, state| state.app.reload(&mut state.ui))
            .map_err(|error| error.error)?;
        Ok::<_, Box<dyn Error>>(Paper {
            config_path,
            settings,
            shown: HashMap::new(),
            pictures: HashMap::new(),
        })
    })?;
    Ok(())
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run { config }) => {
            logging::init();
            run(config)
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Command::Version) => {
            println!("chick-paper {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chick-paper: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(Into::into))
    }

    #[test]
    fn reads_the_command_line() {
        assert_eq!(parse(&[]), Ok(Command::Run { config: None }));
        let config = Some("a.toml".into());
        assert_eq!(parse(&["-c", "a.toml"]), Ok(Command::Run { config }));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        assert!(parse(&["--config"]).is_err());
        assert!(parse(&["a.png"]).is_err());
    }
}
