//! Decoding images and fitting them to an output. All sizes are in physical
//! pixels.

use std::path::Path;

use image::metadata::Orientation;
use image::{ColorType, ImageDecoder, ImageReader, ImageResult};

use crate::config::Mode;
use crate::resize::{View, resize};

type Size = (u32, u32);

/// An image as it is in the file.
pub struct Decoded {
    /// Before it is turned.
    size: Size,
    /// Bytes for each pixel: 3, or 4 with alpha.
    channels: usize,
    pixels: Vec<u8>,
    /// How to turn it to be upright.
    orientation: Orientation,
}

/// An image at its final size, and where its top-left corner goes.
#[derive(Debug, PartialEq)]
pub struct Placed {
    /// Rows of RGBA.
    pub pixels: Vec<u8>,
    pub size: Size,
    pub position: Size,
}

/// Reads an image file.
pub fn load(path: &Path) -> ImageResult<Decoded> {
    // Go by the content, since file names are often wrong.
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let size = decoder.dimensions();
    let color = decoder.color_type();
    let length = usize::try_from(decoder.total_bytes()).ok();
    let length = length.filter(|&length| isize::try_from(length).is_ok());
    let Some(length) = length else {
        let kind = image::error::LimitErrorKind::InsufficientMemory;
        let error = image::error::LimitError::from_kind(kind);
        return Err(image::ImageError::Limits(error));
    };
    let mut pixels = vec![0; length];
    decoder.read_image(&mut pixels)?;

    // Screens show 8 bits, and `u16` is in the order of the processor.
    if color.bytes_per_pixel() / color.channel_count() == 2 {
        let values = pixels.as_chunks::<2>().0.iter();
        let shorten = |&bytes| ((u32::from(u16::from_ne_bytes(bytes)) + 128) / 257) as u8;
        pixels = values.map(shorten).collect();
    }
    // The decoders have no formats besides these, grey ones and `u16`.
    if matches!(color, ColorType::L8 | ColorType::L16) {
        pixels = pixels.iter().flat_map(|&grey| [grey; 3]).collect();
    } else if matches!(color, ColorType::La8 | ColorType::La16) {
        let pairs = pixels.as_chunks::<2>().0.iter();
        pixels = pairs.flat_map(|&[l, a]| [l, l, l, a]).collect();
    }
    Ok(Decoded {
        size,
        channels: if color.has_alpha() { 4 } else { 3 },
        pixels,
        orientation,
    })
}

/// Fits an image to an output. The result never sticks out of the output.
/// Neither size may contain a zero.
pub fn place(image: Decoded, mode: Mode, output: Size) -> Placed {
    match mode {
        // Turned at the end, when there are fewer pixels.
        Mode::Fill => {
            let shape = image.turn_size(output);
            let pixels = image.cut(cover(image.size, shape), shape);
            Placed {
                pixels: turn(pixels, 4, shape, image.orientation),
                size: output,
                position: (0, 0),
            }
        }
        Mode::Fit => {
            let inside = contain(image.size, image.turn_size(output));
            let pixels = image.cut(image.size, inside);
            let size = image.turn_size(inside);
            Placed {
                pixels: turn(pixels, 4, inside, image.orientation),
                size,
                position: middle(output, size),
            }
        }
        Mode::Centre => {
            let image = image.upright();
            let part = (image.size.0.min(output.0), image.size.1.min(output.1));
            Placed {
                pixels: image.cut(part, part),
                size: part,
                position: middle(output, part),
            }
        }
        Mode::Tile => {
            let image = image.upright();
            let tile = image.cut(image.size, image.size);
            let row_length = image.size.0 as usize * 4;
            let mut pixels = Vec::with_capacity(output.0 as usize * output.1 as usize * 4);
            for row in tile
                .chunks_exact(row_length)
                .cycle()
                .take(output.1 as usize)
            {
                pixels.extend(row.iter().cycle().take(output.0 as usize * 4));
            }
            Placed {
                pixels,
                size: output,
                position: (0, 0),
            }
        }
    }
}

impl Decoded {
    pub fn is_empty(&self) -> bool {
        self.size.0 == 0 || self.size.1 == 0
    }

    /// From upright to how the file has it, or back.
    fn turn_size(&self, (width, height): Size) -> Size {
        match self.orientation {
            Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH => (height, width),
            _ => (width, height),
        }
    }

    fn upright(self) -> Self {
        Self {
            size: self.turn_size(self.size),
            channels: self.channels,
            pixels: turn(self.pixels, self.channels, self.size, self.orientation),
            orientation: Orientation::NoTransforms,
        }
    }

    /// The `part` in the middle, stretched to `size`, as RGBA.
    fn cut(&self, part: Size, size: Size) -> Vec<u8> {
        let start = middle(self.size, part);
        let view = View {
            pixels: &self.pixels,
            channels: self.channels,
            width: self.size.0 as usize,
            columns: start.0 as usize..(start.0 + part.0) as usize,
            rows: start.1 as usize..(start.1 + part.1) as usize,
        };
        if part == size {
            view.to_rgba()
        } else {
            resize(&view, (size.0 as usize, size.1 as usize))
        }
    }
}

/// Turns rows of pixels upright.
fn turn(pixels: Vec<u8>, channels: usize, size: Size, orientation: Orientation) -> Vec<u8> {
    let (width, height) = (size.0 as usize, size.1 as usize);
    // Where the pixels at the start are now, and the steps from there to the
    // next one and to the next row. In pixels.
    let (last_column, last_row) = (width - 1, (height - 1) * width);
    let (right, down) = (1, width as isize);
    let (start, next, next_row) = match orientation {
        Orientation::NoTransforms => return pixels,
        Orientation::Rotate90 => (last_row, -down, right),
        Orientation::Rotate180 => (last_row + last_column, -right, -down),
        Orientation::Rotate270 => (last_column, down, -right),
        Orientation::FlipHorizontal => (last_column, -right, down),
        Orientation::FlipVertical => (last_row, right, -down),
        Orientation::Rotate90FlipH => (0, down, right),
        Orientation::Rotate270FlipH => (last_row + last_column, -down, -right),
    };
    let columns = if next.abs() == 1 { width } else { height };
    let rows = width * height / columns;
    let mut turned = Vec::with_capacity(pixels.len());
    for row in 0..rows {
        let start = start.wrapping_add_signed(next_row * row as isize);
        for column in 0..columns {
            let index = start.wrapping_add_signed(next * column as isize) * channels;
            turned.extend_from_slice(&pixels[index..index + channels]);
        }
    }
    turned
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
    use image::{DynamicImage, Rgba, RgbaImage};

    const SCREEN: Size = (1920, 1080);

    /// Every pixel tells its own position.
    fn numbered(width: u32, height: u32) -> Decoded {
        let image = RgbaImage::from_fn(width, height, |x, y| Rgba([x as u8, y as u8, 0, 255]));
        Decoded {
            size: (width, height),
            channels: 4,
            pixels: image.into_raw(),
            orientation: Orientation::NoTransforms,
        }
    }

    fn at(placed: &Placed, x: u32, y: u32) -> (u8, u8) {
        let pixel = &placed.pixels[(y * placed.size.0 + x) as usize * 4..];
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
            assert_eq!(placed.size, (16, 9));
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
        assert_eq!(placed.size, (20, 10));
        assert_eq!(placed.position, (0, 5));
    }

    #[test]
    fn centre_does_not_resize() {
        let small = place(numbered(4, 2), Mode::Centre, (10, 10));
        assert_eq!(small.size, (4, 2));
        assert_eq!(small.position, (3, 4));

        // Too wide, but not high enough.
        let mixed = place(numbered(20, 4), Mode::Centre, (10, 10));
        assert_eq!(mixed.size, (10, 4));
        assert_eq!(mixed.position, (0, 3));
        assert_eq!(at(&mixed, 0, 0), (5, 0));
    }

    #[test]
    fn tile_repeats_from_the_corner() {
        let placed = place(numbered(4, 3), Mode::Tile, (10, 10));
        assert_eq!(placed.size, (10, 10));
        assert_eq!(at(&placed, 0, 0), (0, 0));
        assert_eq!(at(&placed, 9, 9), (1, 0));
        assert_eq!(at(&placed, 3, 5), (3, 2));
    }

    #[test]
    fn turns_like_the_image_crate() {
        for exif in 1..=8 {
            let orientation = Orientation::from_exif(exif).unwrap();
            let raw = numbered(5, 3).pixels;
            let mut expected: DynamicImage = RgbaImage::from_raw(5, 3, raw).unwrap().into();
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
                assert_eq!(placed.size, size, "{orientation:?} {mode:?}");
                assert_eq!(
                    placed.pixels,
                    expected.as_bytes(),
                    "{orientation:?} {mode:?}"
                );
            }
            let tiled = place(image(), Mode::Tile, (size.0 * 2, 1));
            let row = &expected.as_bytes()[..size.0 as usize * 4];
            assert_eq!(tiled.pixels, row.repeat(2), "{orientation:?}");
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
            assert_eq!(placed.size, (3, 2));
            assert_eq!(
                placed.pixels,
                image.to_rgba8().into_raw(),
                "{:?}",
                image.color()
            );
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
