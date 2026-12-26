//! Loads icons in the background, so that the window never waits for them.

use std::collections::HashMap;
use std::io;
use std::sync::mpsc;

use chick_common::theme::Color;
use chick_ui::calloop::channel;
use chick_ui::icon::{Loader, Picture, fit};
use chick_ui::{Canvas, Image, Rect};

/// For applications whose own icon is missing.
pub const FALLBACK: &str = "application-x-executable";

/// An icon that was looked for, by its name.
pub type Loaded = (String, Option<Picture>);

pub struct Icons {
    size: f32,
    requests: mpsc::Sender<String>,
    icons: HashMap<String, Icon>,
}

enum Icon {
    /// Not there yet, or there is none.
    Missing,
    Ready {
        picture: Picture,
        /// In logical pixels.
        size: (f32, f32),
        /// Resized for a scale and a colour of the text.
        image: Option<(f32, Color, Image)>,
    },
}

impl Icons {
    /// Pass what comes from the channel to [`add`](Self::add).
    pub fn new(loader: Loader, fallback: bool) -> io::Result<(Self, channel::Channel<Loaded>)> {
        let (requests, wanted) = mpsc::channel::<String>();
        let (results, loaded) = channel::channel();
        let size = loader.size as f32;
        let work = move || {
            for name in wanted {
                let mut picture = loader.named(&name);
                if picture.is_none() && fallback {
                    picture = loader.named(FALLBACK);
                }
                if results.send((name, picture)).is_err() {
                    return;
                }
            }
        };
        std::thread::Builder::new()
            .name("icons".into())
            .spawn(work)?;
        let icons = Self {
            size,
            requests,
            icons: HashMap::new(),
        };
        Ok((icons, loaded))
    }

    pub fn add(&mut self, (name, picture): Loaded) {
        if let Some(picture) = picture {
            let size = fit(picture.pixels.dimensions(), self.size);
            let icon = Icon::Ready {
                picture,
                size,
                image: None,
            };
            self.icons.insert(name, icon);
        }
    }

    /// Draws an icon in the middle of `area`, or asks for it if it is new.
    pub fn draw(&mut self, name: &str, canvas: &mut Canvas, area: Rect, text: Color) {
        if name.is_empty() {
            return;
        }
        let Some(icon) = self.icons.get_mut(name) else {
            self.icons.insert(name.into(), Icon::Missing);
            // The thread only ends with the program.
            let _ = self.requests.send(name.into());
            return;
        };
        let Icon::Ready {
            picture,
            size,
            image,
        } = icon
        else {
            return;
        };
        let scale = canvas.scale();
        if !matches!(image, Some((s, color, _)) if (*s, *color) == (scale, text)) {
            let resized = picture.to_image(*size, scale, text);
            *image = resized.map(|resized| (scale, text, resized));
        }
        if let Some((_, _, image)) = image {
            let x = area.x + (area.width - size.0) / 2.0;
            let y = area.y + (area.height - size.1) / 2.0;
            canvas.image(image, Rect::new(x, y, size.0, size.1));
        }
    }
}
