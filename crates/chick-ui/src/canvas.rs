//! Drawing shapes, images and text.

use chick_common::theme::Color;
use cosmic_text::SwashContent;
use tiny_skia::{
    FillRule, FilterQuality, Paint, Path, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Transform,
};

use crate::text::{Fonts, Text, UNDERLINE};

/// An area in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether a point, such as the pointer position, is inside.
    pub fn contains(&self, (x, y): (f64, f64)) -> bool {
        let inside = |point: f64, start: f32, length: f32| {
            point >= f64::from(start) && point < f64::from(start + length)
        };
        inside(x, self.x, self.width) && inside(y, self.y, self.height)
    }

    /// Smaller by `distance` on every side.
    pub fn inset(&self, distance: f32) -> Self {
        Self {
            x: self.x + distance,
            y: self.y + distance,
            width: (self.width - 2.0 * distance).max(0.0),
            height: (self.height - 2.0 * distance).max(0.0),
        }
    }
}

/// A decoded image.
///
/// Scaling a much larger image down while drawing is slow and looks rough. If
/// it is drawn often, resize it to its final size in physical pixels first.
#[derive(Clone)]
pub struct Image {
    pixels: Pixmap,
    /// Hides everything below it, so it can be copied.
    opaque: bool,
}

impl Image {
    /// From rows of RGBA pixels, not premultiplied. Returns `None` if the
    /// length of `pixels` does not match the size, or if a side is zero.
    pub fn from_rgba(width: u32, height: u32, mut pixels: Vec<u8>) -> Option<Self> {
        let size = tiny_skia::IntSize::from_wh(width, height)?;
        let (colors, _) = pixels.as_chunks_mut::<4>();
        // Without an early end, which makes it several times faster.
        let opaque = colors.iter().fold(255, |all, color| all & color[3]) == 255;
        for color in colors {
            let [r, g, b, a] = *color;
            *color = if opaque {
                [b, g, r, a]
            } else {
                [multiply(b, a), multiply(g, a), multiply(r, a), a]
            };
        }
        let pixels = Pixmap::from_vec(pixels, size)?;
        Some(Self { pixels, opaque })
    }

    pub fn width(&self) -> u32 {
        self.pixels.width()
    }

    pub fn height(&self) -> u32 {
        self.pixels.height()
    }
}

/// Where a surface is drawn. All positions are in logical pixels.
///
/// Edges of rectangles, borders and images are moved to the nearest physical
/// pixel, so that they stay sharp at any scale.
pub struct Canvas<'a> {
    // Wayland wants the bytes in the order BGRA, but `tiny-skia` thinks they
    // are RGBA. It treats all colour channels alike, so instead of converting
    // every frame, red and blue are swapped in the colours that go in.
    pixels: PixmapMut<'a>,
    size: (f32, f32),
    scale: f32,
    next_frame: bool,
}

impl<'a> Canvas<'a> {
    /// Clears `bytes`. Returns `None` if they do not match `pixels`, the size
    /// in physical pixels.
    pub(crate) fn new(
        bytes: &'a mut [u8],
        pixels: (u32, u32),
        size: (f32, f32),
        scale: f32,
    ) -> Option<Self> {
        bytes.fill(0);
        Some(Self {
            pixels: PixmapMut::from_bytes(bytes, pixels.0, pixels.1)?,
            size,
            scale,
            next_frame: false,
        })
    }

    /// Width and height of the surface.
    pub fn size(&self) -> (f32, f32) {
        self.size
    }

    /// Physical pixels per logical pixel.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Asks to draw again for the next frame. For animations: call it on every
    /// frame until the animation is done.
    pub fn request_frame(&mut self) {
        self.next_frame = true;
    }

    pub(crate) fn wants_next_frame(&self) -> bool {
        self.next_frame
    }

    pub fn rect(&mut self, rect: Rect, color: Color) {
        if let Some(rect) = self.snap(rect) {
            let paint = solid(color);
            self.pixels
                .fill_rect(rect, &paint, Transform::identity(), None);
        }
    }

    pub fn rounded_rect(&mut self, rect: Rect, radius: f32, color: Color) {
        if radius <= 0.0 {
            return self.rect(rect, color);
        }
        let mut path = PathBuilder::new();
        if let Some(rect) = self.snap(rect) {
            push_rounded(&mut path, rect, radius * self.scale);
        }
        self.fill(path.finish(), color);
    }

    /// A border along the inside of `rect`. `radius` is that of the outer edge,
    /// so the same values fit a [`rounded_rect`](Self::rounded_rect).
    pub fn border(&mut self, rect: Rect, radius: f32, width: f32, color: Color) {
        let Some(outer) = self.snap(rect).filter(|_| width > 0.0) else {
            return;
        };
        let width = (width * self.scale).round().max(1.0);
        let radius = (radius * self.scale).max(0.0);

        let mut path = PathBuilder::new();
        push_rounded(&mut path, outer, radius);
        let inner = tiny_skia::Rect::from_ltrb(
            outer.left() + width,
            outer.top() + width,
            outer.right() - width,
            outer.bottom() - width,
        );
        // Without an inside, the border covers everything.
        if let Some(inner) = inner {
            push_rounded(&mut path, inner, (radius - width).max(0.0));
        }
        self.fill(path.finish(), color);
    }

    /// Stretches an image to fill `rect`.
    pub fn image(&mut self, image: &Image, rect: Rect) {
        let Some(rect) = self.snap(rect) else {
            return;
        };
        let scale_x = rect.width() / image.width() as f32;
        let scale_y = rect.height() / image.height() as f32;
        if scale_x == 1.0 && scale_y == 1.0 {
            return self.copy(image, (rect.x() as i32, rect.y() as i32));
        }
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..Default::default()
        };
        let transform = Transform::from_row(scale_x, 0.0, 0.0, scale_y, rect.x(), rect.y());
        self.pixels
            .draw_pixmap(0, 0, image.pixels.as_ref(), &paint, transform, None);
    }

    /// Draws an image that has the right size already.
    fn copy(&mut self, image: &Image, corner: (i32, i32)) {
        let source = image.pixels.data();
        self.rows(corner, (image.width(), image.height()), |row, target| {
            let start = 4 * (row.start + row.line * image.width() as usize);
            let source = &source[start..start + target.len()];
            if image.opaque {
                return target.copy_from_slice(source);
            }
            let (source, target) = (source.as_chunks().0, target.as_chunks_mut().0);
            for (target, source) in target.iter_mut().zip(source) {
                blend(target, *source);
            }
        });
    }

    /// Calls `draw` for each line of an area that is on the canvas, with the bytes
    /// there.
    fn rows(
        &mut self,
        (left, top): (i32, i32),
        (width, height): (u32, u32),
        mut draw: impl FnMut(Row, &mut [u8]),
    ) {
        let canvas_width = self.pixels.width() as usize;
        let columns = visible(left, width, canvas_width);
        let lines = visible(top, height, self.pixels.height() as usize);
        if columns.is_empty() {
            return;
        }
        let x = (i64::from(left) + columns.start as i64) as usize;
        let target = self.pixels.data_mut();
        for line in lines {
            let y = (i64::from(top) + line as i64) as usize;
            let start = 4 * (y * canvas_width + x);
            let row = Row {
                line,
                start: columns.start,
            };
            draw(row, &mut target[start..start + 4 * columns.len()]);
        }
    }

    /// Draws text with its top-left corner at `x`, `y`. Emoji keep their own
    /// colours.
    pub fn text(&mut self, fonts: &mut Fonts, text: &Text, x: f32, y: f32, color: Color) {
        for (line, skip) in text.lines() {
            let left = (x - skip) * self.scale;
            // Whole pixels, or horizontal strokes get blurry.
            let baseline = ((y + line.line_y) * self.scale).round();
            for glyph in line.glyphs {
                let color = glyph.color_opt.map_or(color, |own| {
                    let [r, g, b, a] = own.as_rgba();
                    Color { r, g, b, a }
                });
                if glyph.metadata == UNDERLINE {
                    let start = x - skip + glyph.x;
                    let below = y + line.line_y + 0.12 * glyph.font_size;
                    let thickness = (glyph.font_size / 14.0).max(1.0 / self.scale);
                    self.rect(Rect::new(start, below, glyph.w, thickness), color);
                }
                let glyph = glyph.physical((left, baseline), self.scale);
                if let Some(image) = fonts.glyph(glyph.cache_key) {
                    let placement = image.placement;
                    let corner = (glyph.x + placement.left, glyph.y - placement.top);
                    let size = (placement.width, placement.height);
                    self.glyph(corner, size, image.content, &image.data, color);
                }
            }
        }
    }

    fn glyph(
        &mut self,
        corner: (i32, i32),
        size: (u32, u32),
        content: SwashContent,
        data: &[u8],
        color: Color,
    ) {
        let width = size.0 as usize;
        match content {
            SwashContent::Mask => self.rows(corner, size, |row, target| {
                let source = data.iter().skip(row.line * width + row.start);
                for (target, &coverage) in target.as_chunks_mut().0.iter_mut().zip(source) {
                    let a = multiply(color.a, coverage);
                    blend(target, premultiply(Color { a, ..color }));
                }
            }),
            SwashContent::Color | SwashContent::SubpixelMask => {
                self.rows(corner, size, |row, target| {
                    let source = data.as_chunks().0.iter();
                    let source = source.skip(row.line * width + row.start);
                    for (target, &[r, g, b, a]) in target.as_chunks_mut().0.iter_mut().zip(source) {
                        let a = multiply(a, color.a);
                        blend(target, premultiply(Color { r, g, b, a }));
                    }
                });
            }
        }
    }

    fn fill(&mut self, path: Option<Path>, color: Color) {
        if let Some(path) = path {
            let paint = solid(color);
            // Even-odd leaves out the inside of borders.
            let rule = FillRule::EvenOdd;
            self.pixels
                .fill_path(&path, &paint, rule, Transform::identity(), None);
        }
    }

    /// To physical pixels, with the edges on whole ones. `None` if nothing is
    /// left to draw.
    fn snap(&self, rect: Rect) -> Option<tiny_skia::Rect> {
        let edge = |position: f32| (position * self.scale).round();
        let rect = tiny_skia::Rect::from_ltrb(
            edge(rect.x),
            edge(rect.y),
            edge(rect.x + rect.width),
            edge(rect.y + rect.height),
        )?;
        (rect.width() > 0.0 && rect.height() > 0.0).then_some(rect)
    }
}

/// A line of an area, and the first column of it that is on the canvas.
struct Row {
    line: usize,
    start: usize,
}

/// The part of `length` pixels from `start` on that is on a canvas.
fn visible(start: i32, length: u32, canvas: usize) -> std::ops::Range<usize> {
    let start = i64::from(start);
    let end = (canvas as i64 - start).clamp(0, i64::from(length));
    (-start).clamp(0, end) as usize..end as usize
}

fn solid(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.b, color.g, color.r, color.a);
    paint
}

/// Adds a rounded rectangle to a path, in physical pixels.
fn push_rounded(path: &mut PathBuilder, rect: tiny_skia::Rect, radius: f32) {
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    if radius <= 0.0 {
        return path.push_rect(rect);
    }
    let (left, top, right, bottom) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    // Distance from corner to control point that makes a curve nearly round.
    let near = radius * (1.0 - 0.552_284_8);

    path.move_to(left + radius, top);
    path.line_to(right - radius, top);
    path.cubic_to(right - near, top, right, top + near, right, top + radius);
    path.line_to(right, bottom - radius);
    path.cubic_to(
        right,
        bottom - near,
        right - near,
        bottom,
        right - radius,
        bottom,
    );
    path.line_to(left + radius, bottom);
    path.cubic_to(
        left + near,
        bottom,
        left,
        bottom - near,
        left,
        bottom - radius,
    );
    path.line_to(left, top + radius);
    path.cubic_to(left, top + near, left + near, top, left + radius, top);
    path.close();
}

/// To BGRA, multiplied by the alpha.
fn premultiply(Color { r, g, b, a }: Color) -> [u8; 4] {
    [multiply(b, a), multiply(g, a), multiply(r, a), a]
}

/// Draws one premultiplied BGRA pixel over another.
fn blend(target: &mut [u8; 4], source: [u8; 4]) {
    let rest = 255 - source[3];
    for (target, source) in target.iter_mut().zip(source) {
        *target = source.saturating_add(multiply(*target, rest));
    }
}

/// Multiplies two values where 255 stands for 1.
fn multiply(a: u8, b: u8) -> u8 {
    ((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::TextStyle;
    use chick_common::theme::Font;

    const RED: Color = Color::rgb(255, 0, 0);
    /// `RED` in the byte order of the buffer.
    const RED_BYTES: [u8; 4] = [0, 0, 255, 255];
    const EMPTY: [u8; 4] = [0; 4];

    /// Draws on a canvas of `side` physical pixels and returns a way to look
    /// at them.
    fn draw(side: u32, scale: f32, draw: impl FnOnce(&mut Canvas)) -> impl Fn(u32, u32) -> [u8; 4] {
        // Filled, to check that old contents are cleared.
        let mut bytes = vec![0xaa; (side * side * 4) as usize];
        let logical = side as f32 / scale;
        let mut canvas = Canvas::new(&mut bytes, (side, side), (logical, logical), scale).unwrap();
        draw(&mut canvas);
        move |x, y| {
            let start = ((y * side + x) * 4) as usize;
            bytes[start..start + 4].try_into().unwrap()
        }
    }

    #[test]
    fn rect_uses_wayland_byte_order() {
        let at = draw(4, 1.0, |c| c.rect(Rect::new(1.0, 1.0, 2.0, 2.0), RED));
        assert_eq!(at(1, 1), RED_BYTES);
        assert_eq!(at(2, 2), RED_BYTES);
        assert_eq!(at(0, 0), EMPTY);
        assert_eq!(at(3, 3), EMPTY);
    }

    #[test]
    fn edges_are_sharp_at_fractional_scales() {
        // 1.5 to 4.5 physical pixels, so both edges would be blurred.
        let at = draw(8, 1.5, |c| c.rect(Rect::new(1.0, 1.0, 2.0, 2.0), RED));
        for x in 0..8 {
            let pixel = at(x, 3);
            assert!(pixel == RED_BYTES || pixel == EMPTY, "{x}: {pixel:?}");
        }
    }

    #[test]
    fn neighbours_touch_without_gap_or_overlap() {
        let clear = Color { a: 128, ..RED };
        let at = draw(15, 1.5, |c| {
            for i in 0..10 {
                c.rect(Rect::new(i as f32, 0.0, 1.0, 10.0), clear);
            }
        });
        for x in 0..15 {
            assert_eq!(at(x, 0), at(0, 0), "{x}");
        }
    }

    #[test]
    fn transparent_colors_are_premultiplied() {
        let half = Color { a: 128, ..RED };
        let at = draw(2, 1.0, |c| c.rect(Rect::new(0.0, 0.0, 2.0, 2.0), half));
        assert_eq!(at(0, 0), [0, 0, 128, 128]);
    }

    #[test]
    fn rounded_corners_are_cut() {
        let at = draw(20, 1.0, |c| {
            c.rounded_rect(Rect::new(0.0, 0.0, 20.0, 20.0), 8.0, RED);
        });
        for (x, y) in [(0, 0), (19, 0), (0, 19), (19, 19)] {
            assert_eq!(at(x, y), EMPTY);
        }
        for (x, y) in [(10, 0), (0, 10), (19, 10), (10, 19), (10, 10)] {
            assert_eq!(at(x, y), RED_BYTES);
        }
    }

    #[test]
    fn border_is_inside_and_hollow() {
        for radius in [0.0, 5.0] {
            let at = draw(20, 1.0, |c| {
                c.border(Rect::new(0.0, 0.0, 20.0, 20.0), radius, 2.0, RED);
            });
            assert_eq!(at(10, 0), RED_BYTES);
            assert_eq!(at(10, 1), RED_BYTES);
            assert_eq!(at(10, 2), EMPTY);
            assert_eq!(at(10, 10), EMPTY);
            assert_eq!(at(18, 10), RED_BYTES);
        }
    }

    #[test]
    fn border_never_disappears_or_overflows() {
        let area = Rect::new(0.0, 0.0, 10.0, 10.0);
        let at = draw(10, 1.0, |c| c.border(area, 0.0, 0.2, RED));
        assert_eq!(at(5, 0), RED_BYTES);
        let at = draw(10, 1.0, |c| c.border(area, 0.0, 50.0, RED));
        assert_eq!(at(5, 5), RED_BYTES);
    }

    #[test]
    fn odd_values_draw_nothing() {
        let at = draw(4, 1.0, |c| {
            c.rect(Rect::new(0.0, 0.0, 0.0, 4.0), RED);
            c.rect(Rect::new(0.0, 0.0, -2.0, 4.0), RED);
            c.rect(Rect::new(f32::NAN, 0.0, 4.0, 4.0), RED);
            c.rounded_rect(Rect::new(0.0, 0.0, 0.0, 0.0), 4.0, RED);
            c.border(Rect::new(0.0, 0.0, 4.0, 4.0), 1.0, 0.0, RED);
        });
        for (x, y) in [(0, 0), (1, 1), (3, 3)] {
            assert_eq!(at(x, y), EMPTY);
        }
    }

    #[test]
    fn images_keep_their_colors() {
        let pixels = [[255, 0, 0, 255], [0, 0, 255, 128]].concat();
        let image = Image::from_rgba(2, 1, pixels).unwrap();
        let at = draw(4, 1.0, |c| c.image(&image, Rect::new(1.0, 1.0, 2.0, 1.0)));
        assert_eq!(at(1, 1), RED_BYTES);
        assert_eq!(at(2, 1), [128, 0, 0, 128]);
        assert_eq!(at(0, 0), EMPTY);
        assert_eq!(at(3, 1), EMPTY);
    }

    #[test]
    fn images_stretch_to_the_whole_area() {
        let image = Image::from_rgba(1, 1, vec![255, 0, 0, 255]).unwrap();
        let at = draw(6, 1.5, |c| c.image(&image, Rect::new(0.0, 0.0, 4.0, 4.0)));
        for (x, y) in [(0, 0), (5, 5), (3, 2)] {
            assert_eq!(at(x, y), RED_BYTES);
        }
    }

    #[test]
    fn rejects_images_of_the_wrong_length() {
        assert!(Image::from_rgba(2, 2, vec![0; 15]).is_none());
        assert!(Image::from_rgba(0, 2, vec![]).is_none());
    }

    #[test]
    fn text_is_drawn_and_clipped() {
        let mut fonts = Fonts::new(&Font::default());
        let text = fonts.layout("MMMM", &TextStyle::default());
        if text.width() == 0.0 {
            eprintln!("skipped: no fonts installed");
            return;
        }
        // Partly outside on every side.
        for (x, y) in [(-5.0, -5.0), (10.0, 10.0), (100.0, 0.0)] {
            let _ = draw(20, 1.0, |c| c.text(&mut fonts, &text, x, y, RED));
        }
        let at = draw(20, 1.0, |c| c.text(&mut fonts, &text, 0.0, 0.0, RED));
        let drawn = (0..400).filter(|i| at(i % 20, i / 20)[2] > 200).count();
        assert!(drawn > 10, "{drawn}");
    }

    #[test]
    fn blends_over_what_is_there() {
        let mut pixel = [255, 255, 255, 255];
        blend(&mut pixel, premultiply(Color { a: 0, ..RED }));
        assert_eq!(pixel, [255; 4]);
        blend(&mut pixel, premultiply(RED));
        assert_eq!(pixel, RED_BYTES);
        let mut pixel = [255, 255, 255, 255];
        blend(&mut pixel, premultiply(Color { a: 128, ..RED }));
        assert_eq!(pixel, [127, 127, 255, 255]);
    }

    #[test]
    fn rect_contains_and_inset() {
        let rect = Rect::new(10.0, 10.0, 20.0, 10.0);
        assert!(rect.contains((10.0, 10.0)));
        assert!(!rect.contains((30.0, 15.0)));
        assert_eq!(rect.inset(2.0), Rect::new(12.0, 12.0, 16.0, 6.0));
        assert_eq!(rect.inset(50.0).width, 0.0);
    }

    #[test]
    fn images_are_cut_at_the_edges() {
        let colors = [
            [10, 0, 0, 255],
            [20, 0, 0, 255],
            [30, 0, 0, 255],
            [40, 0, 0, 255],
        ];
        let image = Image::from_rgba(2, 2, colors.concat()).unwrap();
        let shown = |x, y| {
            let place = Rect::new(x, y, 2.0, 2.0);
            let image = image.clone();
            draw(2, 1.0, move |canvas| canvas.image(&image, place))
        };
        let red = |pixels: &dyn Fn(u32, u32) -> [u8; 4]| {
            [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, y)| pixels(x, y)[2])
        };
        assert_eq!(red(&shown(0.0, 0.0)), [10, 20, 30, 40]);
        assert_eq!(red(&shown(-1.0, -1.0)), [40, 0, 0, 0]);
        assert_eq!(red(&shown(1.0, 1.0)), [0, 0, 0, 10]);
        for far in [-2.0, 2.0, -1e9, 1e9] {
            assert_eq!(red(&shown(far, 0.0)), [0; 4]);
            assert_eq!(red(&shown(0.0, far)), [0; 4]);
        }

        // One that lets something through is mixed with what is below.
        let half = Image::from_rgba(1, 1, vec![0, 0, 0, 128]).unwrap();
        let pixels = draw(1, 1.0, |canvas| {
            canvas.rect(Rect::new(0.0, 0.0, 1.0, 1.0), RED);
            canvas.image(&half, Rect::new(0.0, 0.0, 1.0, 1.0));
        });
        assert_eq!(pixels(0, 0), [0, 0, 127, 255]);
    }
}
