//! The letters on the windows in the overview. Drawn here, because reading all fonts for
//! 26 letters takes too long and too much memory.

use chick_common::theme::{Color, Colors};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::utils::Transform;

/// All in logical pixels.
pub const SIZE: (i32, i32) = (42, 48);
const BORDER: f32 = 4.0;
const RADIUS: f32 = 6.0;
/// Of one step in [`strokes`].
const STEP: (f32, f32) = (1.6, 1.5);
/// Half of how thick the lines are.
const THICKNESS: f32 = 1.5;

/// What a label looks like. If that stays the same, so does the picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Design {
    pub letter: char,
    /// For high resolutions.
    pub scale: i32,
    border: Color,
    fill: Color,
    text: Color,
}

impl Design {
    pub fn new(letter: char, scale: i32, focused: bool, colors: &Colors) -> Self {
        let (fill, text) = match focused {
            true => (colors.accent, colors.background),
            false => (colors.background, colors.text),
        };
        Self {
            letter,
            scale: scale.clamp(1, 8),
            border: colors.accent,
            fill,
            text,
        }
    }

    fn size(&self) -> (i32, i32) {
        (SIZE.0 * self.scale, SIZE.1 * self.scale)
    }

    /// Blue, green, red and alpha for each pixel.
    fn pixels(&self) -> Vec<u8> {
        let (width, height) = self.size();
        let scale = self.scale as f32;
        let mix = |from: [f32; 4], to: [f32; 4], part: f32| {
            let mut both = from.into_iter().zip(to);
            [(); 4].map(|()| both.next().map_or(0.0, |(a, b)| a + (b - a) * part))
        };
        // How much of a pixel is inside, from its distance to the edge.
        let part = |distance: f32| (0.5 - distance * scale).clamp(0.0, 1.0);
        let [border, fill, text] = [self.border, self.fill, self.text].map(channels);
        let lines = strokes(self.letter);
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let at = |value: i32, size: i32| (value as f32 + 0.5) / scale - size as f32 / 2.0;
                let (x, y) = (at(x, SIZE.0), at(y, SIZE.1));
                let mut color = mix(border, fill, part(box_distance(x, y, BORDER)));
                color = mix(color, text, part(letter_distance(lines, x, y) - THICKNESS));
                color = mix([0.0; 4], color, part(box_distance(x, y, 0.0)));
                pixels.extend(color.map(|value| (value * 255.0).round() as u8));
            }
        }
        pixels
    }
}

/// Multiplied by alpha, as the renderer wants it.
fn channels(Color { r, g, b, a }: Color) -> [f32; 4] {
    let alpha = f32::from(a) / 255.0;
    let part = |value: u8| f32::from(value) / 255.0 * alpha;
    [part(b), part(g), part(r), alpha]
}

pub struct Label {
    pub design: Design,
    pub buffer: MemoryRenderBuffer,
}

impl Label {
    pub fn new(design: Design) -> Self {
        Self {
            design,
            buffer: MemoryRenderBuffer::from_slice(
                &design.pixels(),
                Fourcc::Argb8888,
                design.size(),
                design.scale,
                Transform::Normal,
                None,
            ),
        }
    }
}

/// From the edge of the box, or of one that is smaller by `inset`. Negative inside.
fn box_distance(x: f32, y: f32, inset: f32) -> f32 {
    let radius = (RADIUS - inset).max(0.0);
    let edge = |value: f32, size: i32| value.abs() - size as f32 / 2.0 + inset + radius;
    let (x, y) = (edge(x, SIZE.0), edge(y, SIZE.1));
    x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - radius
}

fn letter_distance(lines: &[&[(i8, i8)]], x: f32, y: f32) -> f32 {
    let place = |&(x, y): &(i8, i8)| {
        let (x, y) = (f32::from(x) - 4.0, f32::from(y) - 6.0);
        (x * STEP.0, y * STEP.1)
    };
    let parts = lines.iter().flat_map(|line| line.windows(2));
    let distances = parts.filter_map(|ends| match ends {
        [from, to] => Some(line_distance((x, y), place(from), place(to))),
        _ => None,
    });
    distances.fold(f32::INFINITY, f32::min)
}

fn line_distance(point: (f32, f32), from: (f32, f32), to: (f32, f32)) -> f32 {
    let (x, y) = (point.0 - from.0, point.1 - from.1);
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let length = dx * dx + dy * dy;
    let along = match length > 0.0 {
        true => ((x * dx + y * dy) / length).clamp(0.0, 1.0),
        false => 0.0,
    };
    (x - along * dx).hypot(y - along * dy)
}

/// The lines of a letter, from (0, 0) at the top left to (8, 12).
fn strokes(letter: char) -> &'static [&'static [(i8, i8)]] {
    match letter {
        'a' => &[&[(0, 12), (4, 0), (8, 12)], &[(1, 8), (7, 8)]],
        'b' => &[
            &[(0, 6), (5, 6), (7, 5), (7, 1), (5, 0), (0, 0), (0, 12)],
            &[(0, 12), (6, 12), (8, 11), (8, 7), (5, 6)],
        ],
        'c' => &[&[
            (8, 2),
            (6, 0),
            (2, 0),
            (0, 2),
            (0, 10),
            (2, 12),
            (6, 12),
            (8, 10),
        ]],
        'd' => &[&[(0, 0), (5, 0), (8, 3), (8, 9), (5, 12), (0, 12), (0, 0)]],
        'e' => &[&[(8, 0), (0, 0), (0, 12), (8, 12)], &[(0, 6), (6, 6)]],
        'f' => &[&[(8, 0), (0, 0), (0, 12)], &[(0, 6), (6, 6)]],
        'g' => &[&[
            (8, 2),
            (6, 0),
            (2, 0),
            (0, 2),
            (0, 10),
            (2, 12),
            (6, 12),
            (8, 10),
            (8, 6),
            (5, 6),
        ]],
        'h' => &[&[(0, 0), (0, 12)], &[(8, 0), (8, 12)], &[(0, 6), (8, 6)]],
        'i' => &[&[(1, 0), (7, 0)], &[(4, 0), (4, 12)], &[(1, 12), (7, 12)]],
        'j' => &[&[(3, 0), (7, 0), (7, 10), (5, 12), (2, 12), (0, 10)]],
        'k' => &[&[(0, 0), (0, 12)], &[(8, 0), (0, 7)], &[(3, 5), (8, 12)]],
        'l' => &[&[(0, 0), (0, 12), (8, 12)]],
        'm' => &[&[(0, 12), (0, 0), (4, 6), (8, 0), (8, 12)]],
        'n' => &[&[(0, 12), (0, 0), (8, 12), (8, 0)]],
        'o' | 'q' => {
            const ROUND: &[(i8, i8)] = &[
                (2, 0),
                (6, 0),
                (8, 2),
                (8, 10),
                (6, 12),
                (2, 12),
                (0, 10),
                (0, 2),
                (2, 0),
            ];
            match letter {
                'o' => &[ROUND],
                _ => &[ROUND, &[(5, 9), (8, 12)]],
            }
        }
        'p' => &[&[(0, 12), (0, 0), (6, 0), (8, 2), (8, 5), (6, 7), (0, 7)]],
        'r' => &[
            &[(0, 12), (0, 0), (6, 0), (8, 2), (8, 5), (6, 7), (0, 7)],
            &[(4, 7), (8, 12)],
        ],
        's' => &[&[
            (8, 2),
            (6, 0),
            (2, 0),
            (0, 2),
            (0, 4),
            (2, 6),
            (6, 6),
            (8, 8),
            (8, 10),
            (6, 12),
            (2, 12),
            (0, 10),
        ]],
        't' => &[&[(0, 0), (8, 0)], &[(4, 0), (4, 12)]],
        'u' => &[&[(0, 0), (0, 10), (2, 12), (6, 12), (8, 10), (8, 0)]],
        'v' => &[&[(0, 0), (4, 12), (8, 0)]],
        'w' => &[&[(0, 0), (2, 12), (4, 5), (6, 12), (8, 0)]],
        'x' => &[&[(0, 0), (8, 12)], &[(8, 0), (0, 12)]],
        'y' => &[&[(0, 0), (4, 6), (8, 0)], &[(4, 6), (4, 12)]],
        'z' => &[&[(0, 0), (8, 0), (0, 12), (8, 12)]],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_letters_look_different() {
        let picture = |letter| Design::new(letter, 1, false, &Colors::default()).pixels();
        let mut all: Vec<_> = ('a'..='z').map(picture).collect();
        let empty = picture(' ');
        assert_eq!(empty.len(), (SIZE.0 * SIZE.1 * 4) as usize);
        assert!(all.iter().all(|other| *other != empty));
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 26);
    }

    #[test]
    fn has_a_border_and_round_corners() {
        let colors = Colors::default();
        for scale in [1, 2] {
            let design = Design::new('o', scale, false, &colors);
            let (pixels, (width, height)) = (design.pixels(), design.size());
            let at = |x: i32, y: i32| {
                let start = ((y * width + x) * 4) as usize;
                &pixels[start..start + 4]
            };
            assert_eq!(at(0, 0), [0; 4]);
            let Color { r, g, b, .. } = colors.accent;
            assert_eq!(at(width / 2, scale), [b, g, r, 255]);
            let Color { r, g, b, .. } = colors.background;
            assert_eq!(at(width / 2, height / 2), [b, g, r, 255]);
        }
    }
}
