//! Decoding images and fitting them to an output. All sizes are in physical
//! pixels.

use std::path::Path;

use chick_ui::resize::{View, resize};
use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader, ImageResult, RgbaImage};

use crate::config::Mode;

type Size = (u32, u32);

/// An image as it is in the file.
pub struct Decoded {
    /// With 8 bits for each colour.
    image: DynamicImage,
    /// How to turn it to be upright.
    orientation: Orientation,
}

/// An image at its final size, and where its top-left corner goes.
#[derive(Debug, PartialEq)]
pub struct Placed {
    pub pixels: RgbaImage,
    pub position: Size,
}

/// Reads an image file.
pub fn load(path: &Path) -> ImageResult<Decoded> {
    // Go by the content, since file names are often wrong.
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let image = DynamicImage::from_decoder(decoder)?;
    let image = if image.color().has_alpha() {
        image.into_rgba8().into()
    } else {
        image.into_rgb8().into()
    };
    Ok(Decoded { image, orientation })
}

/// Fits an image to an output. The result never sticks out of the output.
/// Neither size may contain a zero.
pub fn place(image: Decoded, mode: Mode, output: Size) -> Placed {
    // Turned at the end, when there are fewer pixels.
    let shape = image.turn_size(output);
    let size = image.image.dimensions();
    let (part, inside) = match mode {
        Mode::Fill => (cover(size, shape), shape),
        Mode::Fit => (size, contain(size, shape)),
        Mode::Centre => {
            let part = (size.0.min(shape.0), size.1.min(shape.1));
            (part, part)
        }
        Mode::Tile => (size, size),
    };
    let mut pixels = DynamicImage::from(image.cut(part, inside));
    pixels.apply_orientation(image.orientation);
    let mut pixels = pixels.into_rgba8();
    if mode == Mode::Tile {
        let size = pixels.dimensions();
        let tile = pixels;
        pixels = RgbaImage::from_fn(output.0, output.1, |x, y| {
            *tile.get_pixel(x % size.0, y % size.1)
        });
    }
    Placed {
        position: middle(output, pixels.dimensions()),
        pixels,
    }
}

impl Decoded {
    pub fn is_empty(&self) -> bool {
        self.image.width() == 0 || self.image.height() == 0
    }

    /// From upright to how the file has it.
    fn turn_size(&self, (width, height): Size) -> Size {
        match self.orientation {
            Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH => (height, width),
            _ => (width, height),
        }
    }

    /// The `part` in the middle, stretched to `size`.
    fn cut(&self, part: Size, size: Size) -> RgbaImage {
        let start = middle(self.image.dimensions(), part);
        let view = View {
            pixels: self.image.as_bytes(),
            channels: self.image.color().channel_count().into(),
            width: self.image.width() as usize,
            columns: start.0 as usize..(start.0 + part.0) as usize,
            rows: start.1 as usize..(start.1 + part.1) as usize,
        };
        let pixels = if part == size {
            view.to_rgba()
        } else {
            resize(&view, (size.0 as usize, size.1 as usize))
        };
        RgbaImage::from_raw(size.0, size.1, pixels).unwrap_or_default()
    }
}

/// The largest part of `image` with the shape of `output`.
fn cover(image: Size, output: Size) -> Size {
    if is_wider(image, output) {
        (scale(image.1, output.0, output.1).min(image.0), image.1)
    } else {
        (image.0, scale(image.0, output.1, output.0).min(image.1))
    }
}

/// The largest size with the shape of `image` that fits in `output`.
fn contain(image: Size, output: Size) -> Size {
    if is_wider(image, output) {
        (output.0, scale(output.0, image.1, image.0).min(output.1))
    } else {
        (scale(output.1, image.0, image.1).min(output.0), output.1)
    }
}

fn is_wider(a: Size, b: Size) -> bool {
    u64::from(a.0) * u64::from(b.1) > u64::from(b.0) * u64::from(a.1)
}

/// `length * numerator / denominator`, rounded, and at least 1.
fn scale(length: u32, numerator: u32, denominator: u32) -> u32 {
    let denominator = u64::from(denominator);
    let value = (u64::from(length) * u64::from(numerator) + denominator / 2) / denominator;
    u32::try_from(value).unwrap_or(u32::MAX).max(1)
}

/// Where `inner` starts when it is in the middle of `outer`.
fn middle(outer: Size, inner: Size) -> Size {
    (
        outer.0.saturating_sub(inner.0) / 2,
        outer.1.saturating_sub(inner.1) / 2,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    const SCREEN: Size = (1920, 1080);

    /// Every pixel tells its own position.
    fn numbered(width: u32, height: u32) -> Decoded {
        let image = RgbaImage::from_fn(width, height, |x, y| Rgba([x as u8, y as u8, 0, 255]));
        Decoded {
            image: image.into(),
            orientation: Orientation::NoTransforms,
        }
    }

    fn at(placed: &Placed, x: u32, y: u32) -> (u8, u8) {
        let pixel = placed.pixels.get_pixel(x, y);
        (pixel[0], pixel[1])
    }

    #[test]
    fn cover_cuts_the_longer_side() {
        assert_eq!(cover((3840, 2160), SCREEN), (3840, 2160));
        assert_eq!(cover((4000, 3000), SCREEN), (4000, 2250));
        assert_eq!(cover((3000, 1080), SCREEN), (1920, 1080));
        assert_eq!(cover((1000, 1), (1, 1000)), (1, 1));
    }

    #[test]
    fn contain_keeps_the_shape() {
        assert_eq!(contain((3840, 2160), SCREEN), SCREEN);
        assert_eq!(contain((4000, 3000), SCREEN), (1440, 1080));
        assert_eq!(contain((3000, 1000), SCREEN), (1920, 640));
        assert_eq!(contain((100_000, 1), SCREEN), (1920, 1));
    }

    #[test]
    fn fill_covers_the_output() {
        for size in [(7, 5), (40, 5), (5, 40), (16, 9), (1, 1)] {
            let placed = place(numbered(size.0, size.1), Mode::Fill, (16, 9));
            assert_eq!(placed.pixels.dimensions(), (16, 9));
            assert_eq!(placed.position, (0, 0));
        }
    }

    #[test]
    fn fill_shows_the_middle() {
        let placed = place(numbered(30, 10), Mode::Fill, (10, 10));
        assert_eq!(at(&placed, 0, 0), (10, 0));
        assert_eq!(at(&placed, 9, 9), (19, 9));
    }

    #[test]
    fn fit_is_centred() {
        let placed = place(numbered(40, 20), Mode::Fit, (20, 20));
        assert_eq!(placed.pixels.dimensions(), (20, 10));
        assert_eq!(placed.position, (0, 5));
    }

    #[test]
    fn centre_does_not_resize() {
        let small = place(numbered(4, 2), Mode::Centre, (10, 10));
        assert_eq!(small.pixels.dimensions(), (4, 2));
        assert_eq!(small.position, (3, 4));

        // Too wide, but not high enough.
        let mixed = place(numbered(20, 4), Mode::Centre, (10, 10));
        assert_eq!(mixed.pixels.dimensions(), (10, 4));
        assert_eq!(mixed.position, (0, 3));
        assert_eq!(at(&mixed, 0, 0), (5, 0));
    }

    #[test]
    fn tile_repeats_from_the_corner() {
        let placed = place(numbered(4, 3), Mode::Tile, (10, 10));
        assert_eq!(placed.pixels.dimensions(), (10, 10));
        assert_eq!(at(&placed, 0, 0), (0, 0));
        assert_eq!(at(&placed, 9, 9), (1, 0));
        assert_eq!(at(&placed, 3, 5), (3, 2));
    }

    #[test]
    fn turns_like_the_image_crate() {
        for exif in 1..=8 {
            let orientation = Orientation::from_exif(exif).unwrap();
            let mut expected = numbered(5, 3).image;
            expected.apply_orientation(orientation);
            let size = (expected.width(), expected.height());
            let image = || Decoded {
                orientation,
                ..numbered(5, 3)
            };
            for (mode, output) in [
                (Mode::Fill, size),
                (Mode::Fit, size),
                (Mode::Centre, (9, 9)),
            ] {
                let placed = place(image(), mode, output);
                assert_eq!(placed.pixels.dimensions(), size, "{orientation:?} {mode:?}");
                assert_eq!(
                    placed.pixels,
                    *expected.as_rgba8().unwrap(),
                    "{orientation:?} {mode:?}"
                );
            }
            let tiled = place(image(), Mode::Tile, (size.0 * 2, 1));
            let row = &expected.as_bytes()[..size.0 as usize * 4];
            assert_eq!(*tiled.pixels, row.repeat(2), "{orientation:?}");
        }
    }

    #[test]
    fn reads_all_kinds_of_pixels() {
        let color = Rgba([200, 100, 50, 77]);
        let image = DynamicImage::from(RgbaImage::from_pixel(3, 2, color));
        let path = std::env::temp_dir().join(format!("chick-paper-{}.png", std::process::id()));
        for image in [
            image.to_luma8().into(),
            image.to_luma_alpha8().into(),
            image.to_rgb8().into(),
            image.clone(),
            image.to_luma16().into(),
            image.to_luma_alpha16().into(),
            image.to_rgb16().into(),
            DynamicImage::from(image.to_rgba16()),
        ] {
            image.save(&path).unwrap();
            let placed = place(load(&path).unwrap(), Mode::Centre, (9, 9));
            assert_eq!(placed.pixels.dimensions(), (3, 2));
            assert_eq!(placed.pixels, image.to_rgba8(), "{:?}", image.color());
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bad_files_are_errors() {
        assert!(load(Path::new("/nonexistent.png")).is_err());
        let text = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"));
        assert!(load(text).is_err());
    }
}
