//! Puts the pictures of outputs together, at the scales they have.

use super::picture::Picture;
use super::region::Region;
use crate::rows;

/// What an output showed.
pub struct Shot {
    /// Where the output is.
    pub area: Region,
    pub picture: Picture,
}

impl Shot {
    /// Physical pixels per logical pixel. The logical size may be rounded, so
    /// it can differ a little between the axes.
    fn scale(&self) -> (f64, f64) {
        (
            f64::from(self.picture.width()) / f64::from(self.area.width),
            f64::from(self.picture.height()) / f64::from(self.area.height),
        )
    }
}

/// Cuts out a region, which may span outputs. Places without an output are
/// transparent.
///
/// The result has the highest scale among the outputs involved, whose pixels
/// are copied as they are. Outputs with a lower scale are enlarged.
///
/// `None` if the region is not on any output, or too large.
pub fn compose(shots: &[Shot], region: Region) -> Option<Picture> {
    let region = region.intersection(&Region::around(shots.iter().map(|shot| shot.area))?)?;
    let involved = || {
        let shots = shots.iter();
        shots.filter_map(|shot| Some((shot, shot.area.intersection(&region)?)))
    };
    let (sharpest, _) = involved().max_by(|(a, _), (b, _)| a.scale().0.total_cmp(&b.scale().0))?;
    let scale = sharpest.scale();

    // Edges are rounded as seen from the sharpest output, so that they are on
    // its pixels.
    let across = |x: i64| ((x - i64::from(sharpest.area.x)) as f64 * scale.0).round() as i64;
    let down = |y: i64| ((y - i64::from(sharpest.area.y)) as f64 * scale.1).round() as i64;
    let (left, top) = (across(region.x.into()), down(region.y.into()));
    let length = |start: i64, end: i64| u32::try_from((end - start).max(1)).ok();
    let mut result = Picture::empty(
        length(left, across(region.right()))?,
        length(top, down(region.bottom()))?,
    )?;

    let (width, height) = (result.width(), result.height());
    for (shot, part) in involved() {
        let position =
            |edge: i64, start: i64, length: u32| (edge - start).clamp(0, i64::from(length)) as u32;
        let start = position(across(part.x.into()), left, width);
        // A region can be thinner than one pixel.
        let end = position(across(part.right()), left, width).max((start + 1).min(width));
        let first = position(down(part.y.into()), top, height);
        let last = position(down(part.bottom()), top, height).max((first + 1).min(height));

        // From the result to the picture of the output.
        let (x, y) = (
            left - across(shot.area.x.into()),
            top - down(shot.area.y.into()),
        );
        let own = shot.scale();
        let ratio = (own.0 / scale.0, own.1 / scale.1);
        let same = (ratio.0 - 1.0).abs() < 0.002 && (ratio.1 - 1.0).abs() < 0.002;
        let row_length = width as usize * 4;
        let part = first as usize * row_length..last as usize * row_length;
        rows::for_each(&mut result.pixels_mut()[part], row_length, |row, pixels| {
            let source_y = i64::from(first) + row as i64 + y;
            let pixels = &mut pixels.as_chunks_mut::<4>().0[start as usize..end as usize];
            let source_x = i64::from(start) + x;
            if same && let Some(source) = shot.picture.part(source_x, source_y, pixels.len()) {
                pixels.copy_from_slice(source);
                return;
            }
            for (source_x, pixel) in (source_x..).zip(pixels) {
                *pixel = if same {
                    shot.picture.pixel(source_x, source_y)
                } else {
                    // The middle of the pixel.
                    let source_x = (source_x as f64 + 0.5) * ratio.0 - 0.5;
                    let source_y = (source_y as f64 + 0.5) * ratio.1 - 0.5;
                    smooth(&shot.picture, source_x, source_y)
                };
            }
        });
    }
    Some(result)
}

/// The colour between four pixels. Pictures of outputs are opaque, so alpha
/// needs no care.
fn smooth(picture: &Picture, x: f64, y: f64) -> [u8; 4] {
    let (left, top) = (x.floor(), y.floor());
    let (right_part, bottom_part) = (x - left, y - top);
    let (left, top) = (left as i64, top as i64);
    let corners = [
        (0, 0, (1.0 - right_part) * (1.0 - bottom_part)),
        (1, 0, right_part * (1.0 - bottom_part)),
        (0, 1, (1.0 - right_part) * bottom_part),
        (1, 1, right_part * bottom_part),
    ];
    let mut sum = [0.0; 4];
    for (dx, dy, weight) in corners {
        let pixel = picture.pixel(left + dx, top + dy);
        for (sum, channel) in sum.iter_mut().zip(pixel) {
            *sum += f64::from(channel) * weight;
        }
    }
    sum.map(|channel| channel.round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each pixel has its position, and the mark of its output.
    fn shot(area: &str, scale: f64, mark: u8) -> Shot {
        let area: Region = area.parse().unwrap();
        let length = |logical: i32| (f64::from(logical) * scale).round() as u32;
        let (width, height) = (length(area.width), length(area.height));
        let mut picture = Picture::empty(width, height).unwrap();
        for y in 0..height {
            for (x, pixel) in picture.row_mut(y, 0, width).iter_mut().enumerate() {
                *pixel = [x as u8, y as u8, mark, 255];
            }
        }
        Shot { area, picture }
    }

    fn compose_text(shots: &[Shot], region: &str) -> Option<Picture> {
        compose(shots, region.parse().unwrap())
    }

    fn size(picture: &Picture) -> (u32, u32) {
        (picture.width(), picture.height())
    }

    #[test]
    fn cuts_exact_pixels() {
        let shots = [shot("0,0 100x50", 1.0, 1), shot("100,0 40x40", 1.5, 2)];
        let whole = compose_text(&shots, "0,0 100x50").unwrap();
        assert!(whole == shots[0].picture);
        let whole = compose_text(&shots, "100,0 40x40").unwrap();
        assert!(whole == shots[1].picture);

        let part = compose_text(&shots, "10,20 3x4").unwrap();
        assert_eq!(size(&part), (3, 4));
        assert_eq!(part.pixel(0, 0), [10, 20, 1, 255]);
        assert_eq!(part.pixel(2, 3), [12, 23, 1, 255]);

        // From 4.5 to 15 and from 0 to 3 physical pixels.
        let part = compose_text(&shots, "103,0 7x2").unwrap();
        assert_eq!(size(&part), (10, 3));
        assert_eq!(part.pixel(0, 0), [5, 0, 2, 255]);
        assert_eq!(part.pixel(9, 2), [14, 2, 2, 255]);
        // Up to the last pixel, and not further.
        let part = compose_text(&shots, "137,39 3x1").unwrap();
        let (width, height) = size(&part);
        let last = part.pixel(i64::from(width) - 1, i64::from(height) - 1);
        assert_eq!(last, [59, 59, 2, 255]);
        assert_eq!(part.pixel(0, 0), [56, 59, 2, 255]);
    }

    #[test]
    fn handles_rounded_logical_sizes() {
        // 1366 / 1.1 is not whole.
        let mut screen = shot("0,0 1242x698", 1.0, 1);
        screen.picture = Picture::empty(1366, 768).unwrap();
        let whole = compose_text(&[screen], "0,0 1242x698").unwrap();
        assert_eq!(size(&whole), (1366, 768));
    }

    #[test]
    fn spans_outputs_at_the_highest_scale() {
        // The second is lower down and to the left, at a negative position.
        let shots = [shot("0,0 20x20", 1.0, 100), shot("-20,10 20x20", 2.0, 200)];
        let both = compose_text(&shots, "-5,5 10x10").unwrap();
        assert_eq!(size(&both), (20, 20));
        // Nothing is above the second output.
        assert_eq!(both.pixel(0, 0), [0; 4]);
        assert_eq!(both.pixel(9, 9), [0; 4]);
        assert_eq!(both.pixel(0, 10), [30, 0, 200, 255]);
        assert_eq!(both.pixel(9, 19), [39, 9, 200, 255]);
        // Enlarged: between the pixels 0 and 1, but nearer to 0.
        assert_eq!(both.pixel(10, 0), [0, 5, 100, 255]);
        assert_eq!(both.pixel(19, 19), [4, 14, 100, 255]);
    }

    #[test]
    fn ignores_what_is_off_screen() {
        let shots = [shot("0,0 20x20", 1.0, 1), shot("30,0 20x20", 1.0, 1)];
        assert!(compose_text(&shots, "50,0 10x10").is_none());
        assert!(compose_text(&shots, "22,0 5x5").is_none());
        assert!(compose(&[], shots[0].area).is_none());
        let clipped = compose_text(&shots, "-10,-10 2147483647x15").unwrap();
        assert_eq!(size(&clipped), (50, 5));
    }
}
