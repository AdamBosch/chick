//! Pictures for the cursors that no client draws.

use std::collections::HashMap;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::input::pointer::CursorIcon;
use smithay::utils::{Logical, Point, Transform};
use xcursor::CursorTheme;
use xcursor::parser::{Image, parse_xcursor};

pub struct CursorPicture {
    pub buffer: MemoryRenderBuffer,
    /// The part of it that points.
    pub hotspot: Point<f64, Logical>,
}

/// Reads them when they are needed for the first time.
pub struct Cursors {
    theme: CursorTheme,
    size: u32,
    /// By scale, too.
    pictures: HashMap<(CursorIcon, i32), CursorPicture>,
}

impl Cursors {
    /// Uses the same environment variables as everything else.
    pub fn new() -> Self {
        let name = std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".to_owned());
        let size = std::env::var("XCURSOR_SIZE").ok();
        let size = size.and_then(|size| size.parse().ok());
        Self {
            theme: CursorTheme::load(&name),
            size: size.filter(|size| (1..=256).contains(size)).unwrap_or(24),
            pictures: HashMap::new(),
        }
    }

    /// The same without a scale, for others to draw.
    pub fn image(&self, name: &str) -> Image {
        let names = [name, "default", "left_ptr"].into_iter();
        let image = names.filter_map(|name| load(&self.theme, name, self.size));
        image.into_iter().next().unwrap_or_else(|| arrow(self.size))
    }

    pub fn get(&mut self, icon: CursorIcon, scale: i32) -> &CursorPicture {
        let (theme, size) = (&self.theme, self.size);
        self.pictures.entry((icon, scale)).or_insert_with(|| {
            let wanted = size * scale.unsigned_abs();
            let names = std::iter::once(icon.name())
                .chain(icon.alt_names().iter().copied())
                .chain(["default", "left_ptr"]);
            let image = names.into_iter().find_map(|name| load(theme, name, wanted));
            picture(&image.unwrap_or_else(|| arrow(wanted)), scale)
        })
    }
}

fn load(theme: &CursorTheme, name: &str, size: u32) -> Option<Image> {
    let content = std::fs::read(theme.load_icon(name)?).ok()?;
    let images = parse_xcursor(&content)?;
    // An animation has several of the same size. The first one has to do, since
    // showing all of them would keep the computer busy.
    let valid = images.into_iter().filter(is_valid);
    valid.min_by_key(|image| image.size.abs_diff(size))
}

fn is_valid(image: &Image) -> bool {
    let (w, h) = (image.width as usize, image.height as usize);
    (1..=1024).contains(&w) && (1..=1024).contains(&h) && image.pixels_rgba.len() >= w * h * 4
}

fn picture(image: &Image, scale: i32) -> CursorPicture {
    let hotspot = Point::<f64, Logical>::from((f64::from(image.xhot), f64::from(image.yhot)));
    CursorPicture {
        buffer: MemoryRenderBuffer::from_slice(
            // The bytes as they are in the file, whatever the name says.
            &image.pixels_rgba,
            Fourcc::Argb8888,
            (image.width as i32, image.height as i32),
            scale,
            Transform::Normal,
            None,
        ),
        hotspot: hotspot.downscale(f64::from(scale)),
    }
}

/// For when there is no theme: a white triangle with a black edge.
fn arrow(size: u32) -> Image {
    let (width, height) = (size * 2 / 3, size);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            // As wide as it is far from the top, and cut off towards the bottom.
            let right = y.min((height - y - 1) * 2);
            let edge = (size / 16).max(1);
            pixels.extend_from_slice(&if x > right {
                [0, 0, 0, 0]
            } else if x < edge || x + edge > right {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 255]
            });
        }
    }
    Image {
        size,
        width,
        height,
        xhot: 0,
        yhot: 0,
        delay: 0,
        pixels_argb: Vec::new(),
        pixels_rgba: pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_always_a_cursor() {
        for size in [1, 2, 24, 96] {
            let image = arrow(size);
            assert_eq!(
                image.pixels_rgba.len(),
                (image.width * image.height * 4) as usize
            );
        }
        assert!(is_valid(&arrow(24)));
        // The tip is where it points.
        assert_eq!(arrow(24).pixels_rgba[3], 255);
    }

    #[test]
    fn broken_files_are_ignored() {
        let mut image = arrow(24);
        image.pixels_rgba.pop();
        assert!(!is_valid(&image));
        image.width = 0;
        assert!(!is_valid(&image));
    }
}
