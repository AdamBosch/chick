//! Pixels: reading them from shared memory, turning them upright, and PNG.

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, ImageError};
use smithay_client_toolkit::reexports::client::protocol::wl_output::Transform;
use smithay_client_toolkit::reexports::client::protocol::wl_shm::Format;

use crate::rows;

/// Rows of RGBA pixels, not premultiplied.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

/// Turns pixels into premultiplied RGBA, in place. A whole row at once, so that
/// the format is not looked up for each pixel.
pub type ReadPixels = fn(&mut [[u8; 4]]);

fn read_each(pixels: &mut [[u8; 4]], read: impl Fn([u8; 4]) -> [u8; 4]) {
    for pixel in pixels {
        *pixel = read(*pixel);
    }
}

/// How to read a format with 4 bytes for each pixel. `None` for others.
///
/// The names of formats start at the highest bits, and pixels are little endian,
/// so the bytes are the other way round.
pub fn reader(format: Format) -> Option<ReadPixels> {
    Some(match format {
        Format::Argb8888 => |row| read_each(row, |[b, g, r, a]| [r, g, b, a]),
        Format::Xrgb8888 => |row| read_each(row, |[b, g, r, _]| [r, g, b, 255]),
        Format::Abgr8888 => |_| {},
        Format::Xbgr8888 => |row| read_each(row, |[r, g, b, _]| [r, g, b, 255]),
        Format::Rgba8888 => |row| read_each(row, |[a, b, g, r]| [r, g, b, a]),
        Format::Rgbx8888 => |row| read_each(row, |[_, b, g, r]| [r, g, b, 255]),
        Format::Bgra8888 => |row| read_each(row, |[a, r, g, b]| [r, g, b, a]),
        Format::Bgrx8888 => |row| read_each(row, |[_, r, g, b]| [r, g, b, 255]),
        // What outputs with 10 bits for each colour may offer.
        Format::Xrgb2101010 | Format::Argb2101010 => |row| {
            read_each(row, |bytes| {
                let [high, middle, low] = ten_bits(bytes);
                [high, middle, low, 255]
            });
        },
        Format::Xbgr2101010 | Format::Abgr2101010 => |row| {
            read_each(row, |bytes| {
                let [high, middle, low] = ten_bits(bytes);
                [low, middle, high, 255]
            });
        },
        _ => return None,
    })
}

/// The best format for a source. Windows can be see-through, outputs cannot.
pub fn choose_format(offered: &[Format], transparent: bool) -> Option<Format> {
    let (alpha, opaque) = (
        [
            Format::Argb8888,
            Format::Abgr8888,
            Format::Bgra8888,
            Format::Rgba8888,
        ],
        [
            Format::Xrgb8888,
            Format::Xbgr8888,
            Format::Bgrx8888,
            Format::Rgbx8888,
        ],
    );
    let deep = [
        Format::Xrgb2101010,
        Format::Xbgr2101010,
        Format::Argb2101010,
        Format::Abgr2101010,
    ];
    let (first, second) = if transparent {
        (alpha, opaque)
    } else {
        (opaque, alpha)
    };
    let mut wanted = first.into_iter().chain(second).chain(deep);
    wanted.find(|format| offered.contains(format))
}

/// The three colours of a pixel with 10 bits each, the highest first.
fn ten_bits(bytes: [u8; 4]) -> [u8; 3] {
    let pixel = u32::from_le_bytes(bytes);
    [22, 12, 2].map(|shift| (pixel >> shift) as u8)
}

impl Picture {
    /// Fully transparent. `None` if it would be absurdly large.
    pub fn empty(width: u32, height: u32) -> Option<Self> {
        let length = width.checked_mul(height)?.checked_mul(4)?;
        // As much as fits in one shared memory pool.
        i32::try_from(length).ok()?;
        Some(Self {
            width,
            height,
            pixels: vec![0; length as usize],
        })
    }

    /// Reads a buffer of `width` by `height` pixels without padding.
    ///
    /// `transform` is what was done to the contents, which is undone here.
    /// `None` if there are too few bytes.
    pub fn from_buffer(
        bytes: &[u8],
        (width, height): (u32, u32),
        read: ReadPixels,
        transform: Transform,
        opaque: bool,
    ) -> Option<Self> {
        let turned = matches!(
            transform,
            Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
        );
        let (across, down) = if turned {
            (height, width)
        } else {
            (width, height)
        };
        let mut picture = Self::empty(across, down)?;
        let bytes = bytes.get(..picture.pixels.len())?;
        if bytes.is_empty() {
            return Some(picture);
        }
        let source = bytes.as_chunks::<4>().0;
        let (width, height) = (width as usize, height as usize);
        // The pixel in the corner that is upright at the top left, and the steps
        // from there to the next pixel and to the next row.
        let (last_column, last_row) = (width - 1, (height - 1) * width);
        let (right, down) = (1, width as isize);
        let (start, next, next_row) = match transform {
            Transform::_90 => (last_row, -down, right),
            Transform::_180 => (last_row + last_column, -right, -down),
            Transform::_270 => (last_column, down, -right),
            Transform::Flipped => (last_column, -right, down),
            Transform::Flipped90 => (0, down, right),
            Transform::Flipped180 => (last_row, right, -down),
            Transform::Flipped270 => (last_row + last_column, -down, -right),
            _ => (0, right, down),
        };
        rows::for_each(&mut picture.pixels, across as usize * 4, |y, row| {
            let row = row.as_chunks_mut::<4>().0;
            let start = start.wrapping_add_signed(next_row * y as isize);
            if next == 1 {
                row.copy_from_slice(&source[start..start + row.len()]);
            } else {
                for (x, pixel) in row.iter_mut().enumerate() {
                    *pixel = source[start.wrapping_add_signed(next * x as isize)];
                }
            }
            read(row);
            // Outputs may leave anything in the alpha channel.
            if opaque {
                row.iter_mut().for_each(|pixel| pixel[3] = 255);
            } else {
                row.iter_mut().for_each(|pixel| *pixel = unmultiply(*pixel));
            }
        });
        Some(picture)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The bytes of all rows, to write to.
    pub(super) fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// `length` pixels of a row from `x` on. `None` if some are not in the
    /// picture.
    pub(super) fn part(&self, x: i64, y: i64, length: usize) -> Option<&[[u8; 4]]> {
        let y = usize::try_from(y)
            .ok()
            .filter(|&y| y < self.height as usize)?;
        let row = &self.pixels.as_chunks::<4>().0[y * self.width as usize..][..self.width as usize];
        row.get(usize::try_from(x).ok()?..)?.get(..length)
    }

    /// The nearest pixel, for positions that are not in the picture.
    pub fn pixel(&self, x: i64, y: i64) -> [u8; 4] {
        let x = x.clamp(0, i64::from(self.width) - 1) as usize;
        let y = y.clamp(0, i64::from(self.height) - 1) as usize;
        let index = y * self.width as usize + x;
        self.pixels.as_chunks::<4>().0[index]
    }

    /// The part of a row from `start` to `end`, to write to.
    pub fn row_mut(&mut self, y: u32, start: u32, end: u32) -> &mut [[u8; 4]] {
        let row = y as usize * self.width as usize;
        &mut self.pixels.as_chunks_mut::<4>().0[row + start as usize..row + end as usize]
    }

    /// Encodes it, without alpha if nothing is see-through.
    pub fn png(&self) -> Result<Vec<u8>, ImageError> {
        let mut png = Vec::new();
        // Better compression takes seconds for large screens. Trying all filters makes
        // a whole screenshot take twice as long, for files that are about 10% smaller.
        let encoder = PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Up);
        let pixels = self.pixels.as_chunks::<4>().0;
        if pixels.iter().all(|pixel| pixel[3] == 255) {
            let opaque: Vec<u8> = pixels.iter().flat_map(|&[r, g, b, _]| [r, g, b]).collect();
            encoder.write_image(&opaque, self.width, self.height, ExtendedColorType::Rgb8)?;
        } else {
            let color = ExtendedColorType::Rgba8;
            encoder.write_image(&self.pixels, self.width, self.height, color)?;
        }
        Ok(png)
    }
}

/// Wayland multiplies colours with alpha, PNG does not.
fn unmultiply([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    if a == 255 || a == 0 {
        return if a == 0 { [0; 4] } else { [r, g, b, a] };
    }
    let alpha = u16::from(a);
    let divide = |color: u8| ((u16::from(color) * 255 + alpha / 2) / alpha).min(255) as u8;
    [divide(r), divide(g), divide(b), a]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer of numbered pixels, turned upright and read as rows.
    fn upright(size: (u32, u32), numbers: &[u8], transform: Transform) -> Vec<Vec<u8>> {
        let bytes: Vec<u8> = numbers.iter().flat_map(|&n| [n, 0, 0, 0]).collect();
        let read = reader(Format::Xbgr8888).unwrap();
        let picture = Picture::from_buffer(&bytes, size, read, transform, true).unwrap();
        let rows = picture.pixels.chunks(picture.width as usize * 4);
        rows.map(|row| row.iter().step_by(4).copied().collect())
            .collect()
    }

    #[test]
    fn undoes_rotation() {
        // Upright, these are the rows 1 2 3 and 4 5 6.
        let expected = [[1, 2, 3], [4, 5, 6]];
        let wide = (3, 2);
        let tall = (2, 3);
        for (transform, size, buffer) in [
            (Transform::Normal, wide, [1, 2, 3, 4, 5, 6]),
            // Counter-clockwise, as in the core protocol.
            (Transform::_90, tall, [3, 6, 2, 5, 1, 4]),
            (Transform::_180, wide, [6, 5, 4, 3, 2, 1]),
            (Transform::_270, tall, [4, 1, 5, 2, 6, 3]),
            // Mirrored first, then turned.
            (Transform::Flipped, wide, [3, 2, 1, 6, 5, 4]),
            (Transform::Flipped90, tall, [1, 4, 2, 5, 3, 6]),
            (Transform::Flipped180, wide, [4, 5, 6, 1, 2, 3]),
            (Transform::Flipped270, tall, [6, 3, 5, 2, 4, 1]),
        ] {
            assert_eq!(upright(size, &buffer, transform), expected, "{transform:?}");
        }
    }

    #[test]
    fn reads_formats() {
        let read = |format, pixel: u32| {
            let mut row = [pixel.to_le_bytes()];
            reader(format).unwrap()(&mut row);
            row[0]
        };
        assert_eq!(read(Format::Argb8888, 0x80112233), [0x11, 0x22, 0x33, 0x80]);
        assert_eq!(read(Format::Xbgr8888, 0x80332211), [0x11, 0x22, 0x33, 255]);
        assert_eq!(read(Format::Rgba8888, 0x11223380), [0x11, 0x22, 0x33, 0x80]);
        assert_eq!(read(Format::Bgrx8888, 0x33221180), [0x11, 0x22, 0x33, 255]);
        let deep = (0x11 << 22) | (0x22 << 12) | (0x33 << 2);
        assert_eq!(read(Format::Xrgb2101010, deep), [0x11, 0x22, 0x33, 255]);
        assert_eq!(read(Format::Xbgr2101010, deep), [0x33, 0x22, 0x11, 255]);
        assert!(reader(Format::Rgb565).is_none());
    }

    #[test]
    fn chooses_formats() {
        let offered = [Format::Rgb565, Format::Argb8888, Format::Xbgr8888];
        assert_eq!(choose_format(&offered, true), Some(Format::Argb8888));
        assert_eq!(choose_format(&offered, false), Some(Format::Xbgr8888));
        assert_eq!(choose_format(&offered[..1], false), None);
        // All that can be chosen can also be read.
        for format in [Format::Abgr2101010, Format::Rgbx8888] {
            let chosen = choose_format(&[format], true).unwrap();
            assert!(reader(chosen).is_some());
        }
    }

    #[test]
    fn keeps_transparency_only_if_asked() {
        let read = reader(Format::Argb8888).unwrap();
        // Half see-through red.
        let bytes = [0, 0, 100, 128];
        let one = |opaque| {
            let normal = Transform::Normal;
            Picture::from_buffer(&bytes, (1, 1), read, normal, opaque).unwrap()
        };
        assert_eq!(one(false).pixels, [199, 0, 0, 128]);
        assert_eq!(one(true).pixels, [100, 0, 0, 255]);
        for (opaque, channels) in [(true, 3), (false, 4)] {
            let png = image::load_from_memory(&one(opaque).png().unwrap()).unwrap();
            assert_eq!(png.color().channel_count(), channels);
            assert_eq!(png.to_rgba8().into_raw(), one(opaque).pixels);
        }
    }

    #[test]
    fn refuses_bad_sizes() {
        let read = reader(Format::Argb8888).unwrap();
        let bad = Picture::from_buffer(&[0; 4], (2, 1), read, Transform::Normal, true);
        assert!(bad.is_none());
        assert!(Picture::empty(u32::MAX, u32::MAX).is_none());
    }
}
