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
pub struct Image(Pixmap);

impl Image {
    /// From rows of RGBA pixels, not premultiplied. Returns `None` if the
    /// length of `pixels` does not match the size, or if a side is zero.
    pub fn from_rgba(width: u32, height: u32, mut pixels: Vec<u8>) -> Option<Self> {
        let size = tiny_skia::IntSize::from_wh(width, height)?;
        for pixel in pixels.chunks_exact_mut(4) {
            let [r, g, b, a] = [pixel[0], pixel[1], pixel[2], pixel[3]];
            let premultiplied = [multiply(b, a), multiply(g, a), multiply(r, a), a];
            pixel.copy_from_slice(&premultiplied);
        }
        Pixmap::from_vec(pixels, size).map(Self)
    }

    pub fn width(&self) -> u32 {
        self.0.width()
    }

    pub fn height(&self) -> u32 {
        self.0.height()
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
        let exact = scale_x == 1.0 && scale_y == 1.0;
        let paint = PixmapPaint {
            quality: if exact {
                FilterQuality::Nearest
            } else {
                FilterQuality::Bilinear
            },
            ..Default::default()
        };
        let transform = Transform::from_row(scale_x, 0.0, 0.0, scale_y, rect.x(), rect.y());
        self.pixels
            .draw_pixmap(0, 0, image.0.as_ref(), &paint, transform, None);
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
        (left, top): (i32, i32),
        (width, height): (u32, u32),
        content: SwashContent,
        data: &[u8],
        color: Color,
    ) {
        let bytes_per_pixel = match content {
            SwashContent::Mask => 1,
            SwashContent::Color | SwashContent::SubpixelMask => 4,
        };
        let canvas_width = self.pixels.width() as usize;
        let canvas_height = self.pixels.height() as usize;
        let target = self.pixels.data_mut();

        let row_length = width as usize * bytes_per_pixel;
        if row_length == 0 {
            return;
        }
        let rows = data.chunks_exact(row_length).take(height as usize);
        for (row, line) in rows.enumerate() {
            let Some(y) = inside(top, row, canvas_height) else {
                continue;
            };
            for (column, source) in line.chunks_exact(bytes_per_pixel).enumerate() {
                let Some(x) = inside(left, column, canvas_width) else {
                    continue;
                };
                let source = match *source {
                    [coverage] => Color {
                        a: multiply(color.a, coverage),
                        ..color
                    },
                    [r, g, b, a] => Color {
                        r,
                        g,
                        b,
                        a: multiply(a, color.a),
                    },
                    _ => continue,
                };
                let start = (y * canvas_width + x) * 4;
                blend(&mut target[start..start + 4], source);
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

/// `start + offset`, if it is on the canvas.
fn inside(start: i32, offset: usize, length: usize) -> Option<usize> {
    let position = i64::from(start) + offset as i64;
    usize::try_from(position).ok().filter(|&p| p < length)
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

/// Draws one pixel over a premultiplied BGRA one.
fn blend(target: &mut [u8], source: Color) {
    let premultiplied = [
        multiply(source.b, source.a),
        multiply(source.g, source.a),
        multiply(source.r, source.a),
        source.a,
    ];
    for (target, source_channel) in target.iter_mut().zip(premultiplied) {
        *target = source_channel.saturating_add(multiply(*target, 255 - source.a));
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
        blend(&mut pixel, Color { a: 0, ..RED });
        assert_eq!(pixel, [255; 4]);
        blend(&mut pixel, RED);
        assert_eq!(pixel, RED_BYTES);
        let mut pixel = [255, 255, 255, 255];
        blend(&mut pixel, Color { a: 128, ..RED });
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
}
