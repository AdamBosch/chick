//! Resizing pictures, with a Lanczos filter in whole numbers.
//!
//! The `image` crate has the same filter, but is some 6 times slower on one thread. The loops
//! here are written so that the compiler turns them into vector instructions
//! that multiply eight `i16` at once, for which the weights are repeated. Measure them after a change.

use std::f32::consts::PI;
use std::ops::Range;
use std::thread;

/// Weights are multiples of 1 / 2^14, so that 1.0 fits in an `i16`.
const WEIGHT_BITS: u32 = 14;
/// Kept behind the point between the two passes. The filter can go beyond black
/// and white by about a third, which also has to fit in an `i16`.
const EXTRA_BITS: u32 = 6;
/// Rows or pixels that are handled together.
const GROUP: usize = 4;
/// Values added up together, so that they stay in the fastest cache. Whole
/// pixels with 3 and with 4 bytes, and whole vectors.
const BLOCK: usize = 1536;
/// More hardly help, as memory is the limit then.
const MAX_THREADS: usize = 4;

/// The same weight for all values that are handled at once.
type Weight = [i16; 8];

/// Part of a picture. Its pixels have 3 or 4 bytes: red, green, blue, and alpha.
pub struct View<'a> {
    pub pixels: &'a [u8],
    pub channels: usize,
    /// Of the whole picture, in pixels.
    pub width: usize,
    pub columns: Range<usize>,
    pub rows: Range<usize>,
}

impl View<'_> {
    /// The part as it is.
    pub fn to_rgba(&self) -> Vec<u8> {
        let mut result = Vec::with_capacity(self.columns.len() * self.rows.len() * 4);
        for row in self.rows.clone() {
            let start = (row * self.width + self.columns.start) * self.channels;
            let row = &self.pixels[start..][..self.columns.len() * self.channels];
            if self.channels == 4 {
                result.extend_from_slice(row);
            } else {
                let pixels = row.as_chunks::<3>().0.iter();
                result.extend(pixels.flat_map(|&[r, g, b]| [r, g, b, 255]));
            }
        }
        result
    }
}

/// Which pixels make up each pixel of the result, along one axis.
struct Filter {
    /// The first pixel for each pixel of the result.
    starts: Vec<usize>,
    /// `taps` for each pixel of the result, Some at
    /// the end may be zero, for pixels beyond the edge.
    weights: Vec<Weight>,
    /// A multiple of [`GROUP`].
    taps: usize,
}

/// Stretches a part to the given size, as RGBA. No length may be zero.
pub fn resize(view: &View, (width, height): (usize, usize)) -> Vec<u8> {
    let across = Filter::new(view.columns.len(), width);
    let down = Filter::new(view.rows.len(), height);
    let mut result = vec![0; width * height * 4];

    let threads = thread::available_parallelism().map_or(1, usize::from);
    let rows = height.div_ceil(threads.min(MAX_THREADS));
    thread::scope(|scope| {
        let mut bands = result.chunks_mut(rows * width * 4).enumerate();
        let first = bands.next();
        for (index, band) in bands {
            let (across, down) = (&across, &down);
            scope.spawn(move || resize_rows(view, across, down, index * rows, band));
        }
        if let Some((_, band)) = first {
            resize_rows(view, &across, &down, 0, band);
        }
    });
    result
}

/// Fills `band` with the rows of the result from `first` on.
fn resize_rows(view: &View, across: &Filter, down: &Filter, first: usize, band: &mut [u8]) {
    let columns = view.columns.len();
    // One row at its old width. Opaque, unless there is alpha to replace that.
    let mut between = vec![[255 << EXTRA_BITS; 4]; columns.max(across.taps)];
    for (index, row) in band.chunks_exact_mut(across.starts.len() * 4).enumerate() {
        let (start, weights) = down.at(first + index);
        add_rows(view, start, weights, &mut between[..columns]);
        for (index, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (start, weights) = across.at(index);
            *pixel = add_pixels(&between[start..], weights);
        }
    }
}

fn add_pixels(pixels: &[[i16; 4]], weights: &[Weight]) -> [u8; 4] {
    const BITS: u32 = WEIGHT_BITS + EXTRA_BITS;
    let mut sums = [1 << (BITS - 1); 4];
    let pairs = pixels.as_chunks::<2>().0.iter();
    for ([a, b], [for_a, for_b]) in pairs.zip(weights.as_chunks::<2>().0) {
        for i in 0..4 {
            sums[i] += multiply(a[i], for_a[i]) + multiply(b[i], for_b[i]);
        }
    }
    sums.map(|sum| (sum >> BITS).clamp(0, 255) as u8)
}

/// Adds up rows of the part. Without alpha, that of `result` stays.
fn add_rows(view: &View, start: usize, weights: &[Weight], result: &mut [[i16; 4]]) {
    const BITS: u32 = WEIGHT_BITS - EXTRA_BITS;
    let channels = view.channels;
    let first = view.columns.start * channels;
    let mut sums = [0; BLOCK];
    for (index, result) in result.chunks_mut(BLOCK / channels).enumerate() {
        let sums = &mut sums[..result.len() * channels];
        sums.fill(1 << (BITS - 1));
        for (group, weights) in weights.as_chunks::<GROUP>().0.iter().enumerate() {
            let rows = std::array::from_fn(|row| {
                let row = (start + group * GROUP + row).min(view.rows.len() - 1);
                let row = (view.rows.start + row) * view.width * channels;
                &view.pixels[row + first + index * BLOCK..][..sums.len()]
            });
            add_group(sums, rows, weights);
        }
        let value = |sum: i32| (sum >> BITS) as i16;
        if channels == 4 {
            for (pixel, sums) in result.iter_mut().zip(sums.as_chunks::<4>().0) {
                *pixel = sums.map(value);
            }
        } else {
            for (pixel, &[r, g, b]) in result.iter_mut().zip(sums.as_chunks::<3>().0) {
                *pixel = [value(r), value(g), value(b), pixel[3]];
            }
        }
    }
}

/// Adds rows, which are as long as the sums.
fn add_group(sums: &mut [i32], [a, b, c, d]: [&[u8]; GROUP], weights: &[Weight; GROUP]) {
    let add = |sums: &mut [i32], a: &[u8], b: &[u8], c: &[u8], d: &[u8]| {
        let part = |value: u8, weight| multiply(i16::from(value), weight);
        for (i, sum) in sums.iter_mut().enumerate() {
            *sum += part(a[i], weights[0][i]) + part(b[i], weights[1][i]);
            *sum += part(c[i], weights[2][i]) + part(d[i], weights[3][i]);
        }
    };
    let (sums, rest) = sums.as_chunks_mut::<8>();
    let [a, b, c, d] = [a, b, c, d].map(|row| row.as_chunks::<8>());
    for ((((sums, a), b), c), d) in sums.iter_mut().zip(a.0).zip(b.0).zip(c.0).zip(d.0) {
        add(sums, a, b, c, d);
    }
    add(rest, a.1, b.1, c.1, d.1);
}

fn multiply(value: i16, weight: i16) -> i32 {
    i32::from(value) * i32::from(weight)
}

impl Filter {
    fn new(from: usize, to: usize) -> Self {
        let ratio = from as f32 / to as f32;
        // When enlarging, the filter covers pixels of the source.
        let scale = ratio.max(1.0);
        let reach = 3.0 * scale;
        // The weights right at both ends are zero.
        let taps = ((2.0 * reach).ceil() as usize).next_multiple_of(GROUP);

        let mut starts = Vec::with_capacity(to);
        let mut weights = Vec::with_capacity(to * taps);
        let mut exact = vec![0.0_f32; taps];
        for index in 0..to {
            // The middle of the pixel, where whole numbers are middles too.
            let middle = (index as f32 + 0.5) * ratio - 0.5;
            let start = ((middle - reach).ceil().max(0.0) as usize).min(from.saturating_sub(taps));
            for (position, weight) in (start..).zip(&mut exact) {
                *weight = if position < from {
                    lanczos((position as f32 - middle) / scale)
                } else {
                    0.0
                };
            }
            let sum: f32 = exact.iter().sum();
            let one = 1 << WEIGHT_BITS;
            let whole = |weight: &f32| (weight / sum * one as f32).round() as i32;
            // Rounding must not change the brightness, so the largest makes up
            // for the others.
            let missing = one - exact.iter().map(whole).sum::<i32>();
            let largest = (0..taps).max_by(|&a, &b| exact[a].total_cmp(&exact[b]));
            weights.extend(exact.iter().enumerate().map(|(index, weight)| {
                let extra = if Some(index) == largest { missing } else { 0 };
                [(whole(weight) + extra) as i16; 8]
            }));
            starts.push(start);
        }
        Self {
            starts,
            weights,
            taps,
        }
    }

    fn at(&self, index: usize) -> (usize, &[Weight]) {
        let weights = &self.weights[index * self.taps..][..self.taps];
        (self.starts[index], weights)
    }
}

/// A sharp filter that reaches 3 pixels to each side.
fn lanczos(x: f32) -> f32 {
    if x == 0.0 {
        1.0
    } else if x.abs() < 3.0 {
        let x = x * PI;
        3.0 * x.sin() * (x / 3.0).sin() / (x * x)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::imageops::{self, FilterType};
    use image::{DynamicImage, RgbaImage};

    /// Smooth, with hard edges and changing alpha.
    fn sample(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let edge = if (x / 7 + y / 5) % 2 == 0 { 255 } else { 0 };
            image::Rgba([(x * 3) as u8, edge, (x + y) as u8, 255 - (y % 200) as u8])
        })
    }

    #[test]
    fn matches_the_image_crate() {
        for (from, to) in [
            ((200, 120), (100, 60)),
            ((200, 120), (77, 119)),
            ((50, 40), (130, 90)),
            ((300, 7), (3, 7)),
            ((1, 1), (5, 4)),
            ((2, 9), (1, 1)),
        ] {
            let source = sample(from.0, from.1);
            let opaque = DynamicImage::from(source.clone()).into_rgb8();
            for (pixels, channels) in [(source.as_raw(), 4), (opaque.as_raw(), 3)] {
                let view = View {
                    pixels,
                    channels,
                    width: from.0 as usize,
                    columns: 0..from.0 as usize,
                    rows: 0..from.1 as usize,
                };
                let ours = resize(&view, (to.0 as usize, to.1 as usize));
                let mut theirs = imageops::resize(&source, to.0, to.1, FilterType::Lanczos3);
                if channels == 3 {
                    theirs.pixels_mut().for_each(|pixel| pixel[3] = 255);
                }
                assert_eq!(ours.len(), theirs.len());
                let differences = ours.iter().zip(theirs.iter()).map(|(a, b)| a.abs_diff(*b));
                let largest = differences.max().unwrap();
                assert!(largest <= 2, "{from:?} to {to:?}: {largest}");
            }
        }
    }

    #[test]
    fn keeps_plain_colors() {
        for to in [1, 3, 999, 2500] {
            let pixels = [255, 128, 1].repeat(1000);
            let view = View {
                pixels: &pixels,
                channels: 3,
                width: 1000,
                columns: 100..900,
                rows: 0..1,
            };
            let result = resize(&view, (to, 2));
            assert_eq!(result, [255, 128, 1, 255].repeat(to * 2));
        }
    }
}
