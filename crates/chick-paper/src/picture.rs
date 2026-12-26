//! Decoding images and fitting them to an output. All sizes are in physical
//! pixels.

use std::path::Path;

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageReader, ImageResult, RgbaImage};

use crate::config::Mode;

type Size = (u32, u32);

/// An image at its final size, and where its top-left corner goes.
#[derive(Debug, PartialEq)]
pub struct Placed {
    pub pixels: RgbaImage,
    pub position: Size,
}

/// Reads an image file, turned the way its metadata says.
pub fn load(path: &Path) -> ImageResult<DynamicImage> {
    // Go by the content, since file names are often wrong.
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// Fits an image to an output. The result never sticks out of the output.
/// Neither size may contain a zero.
pub fn place(image: DynamicImage, mode: Mode, output: Size) -> Placed {
    let size = image.dimensions();
    match mode {
        Mode::Fill => {
            let part = cover(size, output);
            Placed {
                pixels: resize(crop_middle(image, part), output),
                position: (0, 0),
            }
        }
        Mode::Fit => {
            let inside = contain(size, output);
            Placed {
                pixels: resize(image, inside),
                position: middle(output, inside),
            }
        }
        Mode::Centre => {
            let part = (size.0.min(output.0), size.1.min(output.1));
            Placed {
                pixels: crop_middle(image, part).into_rgba8(),
                position: middle(output, part),
            }
        }
        Mode::Tile => {
            let tile = image.into_rgba8();
            Placed {
                pixels: RgbaImage::from_fn(output.0, output.1, |x, y| {
                    *tile.get_pixel(x % size.0, y % size.1)
                }),
                position: (0, 0),
            }
        }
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

fn crop_middle(image: DynamicImage, part: Size) -> DynamicImage {
    let size = image.dimensions();
    if part == size {
        return image;
    }
    let (x, y) = middle(size, part);
    image.crop_imm(x, y, part.0, part.1)
}

fn resize(image: DynamicImage, size: Size) -> RgbaImage {
    if image.dimensions() == size {
        return image.into_rgba8();
    }
    let resized = image.resize_exact(size.0, size.1, FilterType::Lanczos3);
    resized.into_rgba8()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    const SCREEN: Size = (1920, 1080);

    /// Every pixel tells its own position.
    fn numbered(width: u32, height: u32) -> DynamicImage {
        RgbaImage::from_fn(width, height, |x, y| Rgba([x as u8, y as u8, 0, 255])).into()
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
    fn bad_files_are_errors() {
        assert!(load(Path::new("/nonexistent.png")).is_err());
        let text = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"));
        assert!(load(text).is_err());
    }
}
