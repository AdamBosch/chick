//! Images that come with notifications, as pixels. `chick_ui::icon` does the
//! others.

use chick_ui::icon::{Loader, Picture};
use image::{DynamicImage, RgbImage, RgbaImage};

const LARGEST_SIDE: u32 = 8192;

/// An image that came with the notification.
#[derive(Debug, Clone, Default)]
pub struct RawImage {
    pub width: i32,
    pub height: i32,
    /// Bytes from one row to the next.
    pub stride: i32,
    pub has_alpha: bool,
    pub bits: i32,
    pub channels: i32,
    pub data: Vec<u8>,
}

impl RawImage {
    /// Checks everything, since it comes from any program.
    pub fn load(self, loader: &Loader) -> Option<Picture> {
        if loader.size == 0 {
            return None;
        }
        let size = (self.width, self.height);
        let Some(pixels) = decode(self) else {
            tracing::warn!("ignoring a malformed image of {size:?} pixels");
            return None;
        };
        Some(Picture {
            pixels: loader.shrink(pixels),
            symbolic: false,
        })
    }
}

fn decode(image: RawImage) -> Option<RgbaImage> {
    let side = |length: i32| {
        let length = u32::try_from(length).ok()?;
        (1..=LARGEST_SIDE).contains(&length).then_some(length)
    };
    let (width, height) = (side(image.width)?, side(image.height)?);
    let channels = if image.has_alpha { 4 } else { 3 };
    if image.bits != 8 || image.channels != channels {
        return None;
    }
    let row = width as usize * channels as usize;
    let stride = usize::try_from(image.stride).ok().filter(|s| *s >= row)?;
    // The last row may leave out the unused bytes at its end.
    let needed = stride * (height as usize - 1) + row;
    let data = image.data.get(..needed)?;
    let pixels: Vec<u8> = data
        .chunks(stride)
        .flat_map(|r| &r[..row])
        .copied()
        .collect();
    if image.has_alpha {
        RgbaImage::from_raw(width, height, pixels)
    } else {
        let image = RgbImage::from_raw(width, height, pixels)?;
        Some(DynamicImage::from(image).into_rgba8())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(width: i32, height: i32, stride: i32, channels: i32, data: &[u8]) -> RawImage {
        RawImage {
            width,
            height,
            stride,
            has_alpha: channels == 4,
            bits: 8,
            channels,
            data: data.into(),
        }
    }

    #[test]
    fn reads_raw_images() {
        // Two rows of one pixel, with a byte of padding between them.
        let image = decode(raw(1, 2, 4, 3, &[1, 2, 3, 0, 4, 5, 6])).unwrap();
        assert_eq!(image.into_raw(), [1, 2, 3, 255, 4, 5, 6, 255]);
        let image = decode(raw(1, 1, 4, 4, &[1, 2, 3, 4])).unwrap();
        assert_eq!(image.into_raw(), [1, 2, 3, 4]);
    }

    #[test]
    fn rejects_malformed_raw_images() {
        let data = [0; 64];
        for (width, height, stride, channels) in [
            (0, 1, 4, 4),
            (1, -1, 4, 4),
            (2, 1, 4, 4),
            (4, 5, 16, 4),
            (1, 1, -4, 4),
            (1, 1, 4, 2),
            (i32::MAX, i32::MAX, i32::MAX, 4),
            (1, 2, i32::MAX, 4),
        ] {
            let image = raw(width, height, stride, channels, &data);
            assert!(decode(image).is_none(), "{width}x{height}, {stride}");
        }
        let deep = RawImage {
            bits: 16,
            ..raw(1, 1, 8, 4, &data)
        };
        assert!(decode(deep).is_none());
    }
}
