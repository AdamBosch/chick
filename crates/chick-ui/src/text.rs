//! Fonts and text layout.

use std::borrow::Cow;
use std::fmt;

use chick_common::theme::{self, Color};
use cosmic_text::{
    Attrs, Buffer, CacheKey, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, LayoutRun,
    Metrics, Shaping, Style, SwashCache, SwashImage, Weight, Wrap,
};

/// Height of a line, as a multiple of the font size.
const LINE_HEIGHT: f32 = 1.3;

/// The largest font size, in logical pixels.
const MAX_SIZE: f32 = 1000.0;

/// The installed fonts and a cache of drawn glyphs.
///
/// Creating this reads all installed fonts, which is slow. Do it once, and only
/// in programs that show text.
pub struct Fonts {
    system: FontSystem,
    cache: SwashCache,
    font: theme::Font,
}

/// How to lay out a piece of text. The default is one line in the theme's font.
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    /// `None` uses the theme's size.
    pub size: Option<f32>,
    pub bold: bool,
    /// Text that does not fit is wrapped or cut off with "…".
    pub max_width: Option<f32>,
    /// With 1, line breaks in the text become spaces.
    pub max_lines: usize,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            size: None,
            bold: false,
            max_width: None,
            max_lines: 1,
        }
    }
}

/// A part of a text with a look of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// Instead of the colour the text is drawn with.
    pub color: Option<Color>,
}

/// Marks the glyphs to underline.
pub(crate) const UNDERLINE: usize = 1;

/// Text that is ready to draw, at any scale. Keep it while the text is the
/// same, because layout takes longer than drawing.
pub struct Text {
    buffer: Buffer,
    max_lines: usize,
    width: f32,
    height: f32,
}

#[derive(Clone, Copy, Default)]
struct Look {
    bold: bool,
    italic: bool,
    underline: bool,
    color: Option<Color>,
}

impl Fonts {
    pub fn new(font: &theme::Font) -> Self {
        Self {
            system: FontSystem::new(),
            cache: SwashCache::new(),
            font: font.clone(),
        }
    }

    /// Characters the font does not have are taken from other fonts.
    ///
    /// This takes time for long texts. Shorten those from other programs first.
    pub fn layout(&mut self, text: &str, style: &TextStyle) -> Text {
        self.layout_parts(&[(text, Look::default())], style)
    }

    /// Like [`layout`](Self::layout), for text with several looks.
    /// [`TextStyle::bold`] makes all of it bold.
    pub fn layout_spans(&mut self, spans: &[Span], style: &TextStyle) -> Text {
        let look = |span: &Span| Look {
            bold: span.bold,
            italic: span.italic,
            underline: span.underline,
            color: span.color,
        };
        let parts: Vec<_> = (spans.iter())
            .map(|span| (span.text.as_str(), look(span)))
            .collect();
        self.layout_parts(&parts, style)
    }

    fn layout_parts(&mut self, parts: &[(&str, Look)], style: &TextStyle) -> Text {
        let size = style.size.unwrap_or(self.font.size);
        // Zero and absurdly large sizes make `cosmic-text` panic or hang.
        let size = if size.is_finite() {
            size.clamp(1.0, MAX_SIZE)
        } else {
            theme::Font::default().size
        };
        let max_lines = style.max_lines.max(1);

        let mut buffer = Buffer::new_empty(Metrics::relative(size, LINE_HEIGHT));
        buffer.set_size(style.max_width.map(|width| width.max(0.0)), None);
        buffer.set_wrap(if max_lines == 1 {
            Wrap::None
        } else {
            Wrap::WordOrGlyph
        });
        if style.max_width.is_some() {
            let limit = EllipsizeHeightLimit::Lines(max_lines);
            buffer.set_ellipsize(Ellipsize::End(limit));
        }

        let plain = Attrs::new().family(Family::Name(&self.font.family));
        let attrs = |look: &Look| {
            let mut attrs = plain.clone();
            if look.bold || style.bold {
                attrs = attrs.weight(Weight::BOLD);
            }
            if look.italic {
                attrs = attrs.style(Style::Italic);
            }
            if look.underline {
                attrs = attrs.metadata(UNDERLINE);
            }
            if let Some(Color { r, g, b, a }) = look.color {
                attrs = attrs.color(cosmic_text::Color::rgba(r, g, b, a));
            }
            attrs
        };
        let parts = parts.iter().map(|(text, look)| {
            let text = if max_lines == 1 && text.contains(['\n', '\r']) {
                Cow::from(text.replace("\r\n", " ").replace(['\n', '\r'], " "))
            } else {
                Cow::from(*text)
            };
            (text, attrs(look))
        });
        let parts: Vec<_> = parts.collect();
        let spans = parts.iter().map(|(text, attrs)| (&**text, attrs.clone()));
        buffer.set_rich_text(spans, &plain, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.system, false);

        let mut text = Text {
            buffer,
            max_lines,
            width: 0.0,
            height: 0.0,
        };
        let sizes = text
            .lines()
            .map(|(line, skip)| (line.line_w - skip, line.line_height));
        (text.width, text.height) = sizes.fold((0.0, 0.0), |(width, height), line| {
            (f32::max(width, line.0), height + line.1)
        });
        text
    }

    pub(crate) fn glyph(&mut self, key: CacheKey) -> Option<&SwashImage> {
        self.cache.get_image(&mut self.system, key).as_ref()
    }
}

impl Text {
    /// Width of the longest line, in logical pixels.
    pub fn width(&self) -> f32 {
        self.width
    }

    /// Height of all lines, in logical pixels.
    pub fn height(&self) -> f32 {
        self.height
    }

    /// The lines to draw, each with the width to leave out at its start.
    pub(crate) fn lines(&self) -> impl Iterator<Item = (LayoutRun<'_>, f32)> {
        let mut paragraph = None;
        self.buffer
            .layout_runs()
            .take(self.max_lines)
            .map(move |line| {
                let wrapped = paragraph.replace(line.line_i) == Some(line.line_i);
                let skip = if wrapped { leading_space(&line) } else { 0.0 };
                (line, skip)
            })
    }
}

/// `cosmic-text` 0.19 drops the space where it wraps a line, except before the
/// last line if that is cut off with "…".
fn leading_space(line: &LayoutRun) -> f32 {
    if line.rtl {
        return 0.0;
    }
    let is_space = |text: &str| !text.is_empty() && text.chars().all(char::is_whitespace);
    let glyphs = line.glyphs.iter();
    glyphs
        .take_while(|glyph| line.text.get(glyph.start..glyph.end).is_some_and(is_space))
        .map(|glyph| glyph.w)
        .sum()
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Text")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `None` on machines without fonts, where there is nothing to measure.
    fn fonts() -> Option<Fonts> {
        let mut fonts = Fonts::new(&theme::Font::default());
        let has_fonts = fonts.layout("M", &TextStyle::default()).width() > 0.0;
        if !has_fonts {
            eprintln!("skipped: no fonts installed");
        }
        has_fonts.then_some(fonts)
    }

    const LONG: &str = "The quick brown fox jumps over the lazy dog";

    #[test]
    fn size_and_length_change_the_width() {
        let Some(mut fonts) = fonts() else { return };
        let plain = TextStyle::default();
        let big = TextStyle {
            size: Some(28.0),
            ..plain.clone()
        };
        let short = fonts.layout("abc", &plain);
        assert!(fonts.layout("abcdef", &plain).width() > short.width());
        assert!(fonts.layout("abc", &big).width() > 1.9 * short.width());
        assert!((short.height() - 14.0 * LINE_HEIGHT).abs() < 0.01);
    }

    #[test]
    fn one_line_is_cut_to_the_width() {
        let Some(mut fonts) = fonts() else { return };
        let style = TextStyle {
            max_width: Some(100.0),
            ..Default::default()
        };
        for text in [LONG, "The quick\nbrown fox\r\njumps over"] {
            let text = fonts.layout(text, &style);
            assert_eq!(text.lines().count(), 1);
            assert!(text.width() > 50.0 && text.width() <= 100.0, "{text:?}");
        }
    }

    #[test]
    fn wraps_up_to_the_line_limit() {
        let Some(mut fonts) = fonts() else { return };
        let mut style = TextStyle {
            max_width: Some(100.0),
            max_lines: 2,
            ..Default::default()
        };
        let cut = fonts.layout(LONG, &style);
        assert_eq!(cut.lines().count(), 2);
        assert!(cut.width() <= 100.0);
        assert_eq!(fonts.layout("a\nb\nc\nd", &style).lines().count(), 2);

        style.max_lines = 20;
        let all = fonts.layout(LONG, &style);
        assert!(all.lines().count() > 2);
        assert!(all.height() > cut.height());
    }

    #[test]
    fn wrapped_lines_start_at_the_left() {
        let Some(mut fonts) = fonts() else { return };
        // Several widths, since it depends on where the line is wrapped.
        for width in 60..160 {
            let style = TextStyle {
                max_width: Some(width as f32),
                max_lines: 2,
                ..Default::default()
            };
            for (line, skip) in fonts.layout(LONG, &style).lines() {
                let is_space = |start| line.text[start..].starts_with(' ');
                let first = line.glyphs.iter().find(|glyph| !is_space(glyph.start));
                assert!((first.unwrap().x - skip).abs() < 0.01, "at width {width}");
            }
        }
    }

    #[test]
    fn spans_make_one_text() {
        let Some(mut fonts) = fonts() else { return };
        let span = |text: &str, underline| Span {
            text: text.into(),
            underline,
            ..Span::default()
        };
        let style = TextStyle::default();
        let spans = [span("one ", false), span("two\n", true), span("six", false)];
        let text = fonts.layout_spans(&spans, &style);
        assert_eq!(text.lines().count(), 1);
        assert_eq!(text.width(), fonts.layout("one two six", &style).width());
        let (line, _) = text.lines().next().unwrap();
        let marked = line.glyphs.iter().filter(|g| g.metadata == UNDERLINE);
        assert_eq!(marked.count(), 4);

        let red = Span {
            color: Some(Color::rgb(255, 0, 0)),
            ..span("red", false)
        };
        let text = fonts.layout_spans(&[span("not ", false), red], &style);
        let (line, _) = text.lines().next().unwrap();
        let colored = line.glyphs.iter().filter(|g| g.color_opt.is_some());
        assert_eq!(colored.count(), 3);

        let two = TextStyle {
            max_lines: 2,
            ..style
        };
        assert_eq!(fonts.layout_spans(&spans, &two).lines().count(), 2);
        assert_eq!(fonts.layout_spans(&[], &two).width(), 0.0);
    }

    #[test]
    fn odd_input_does_not_panic() {
        let Some(mut fonts) = fonts() else { return };
        for size in [0.0, -3.0, f32::NAN, f32::INFINITY] {
            for max_width in [None, Some(0.0), Some(-1.0), Some(f32::NAN)] {
                let style = TextStyle {
                    size: Some(size),
                    max_width,
                    max_lines: 0,
                    ..Default::default()
                };
                fonts.layout("a\u{0}\u{202e}b\t👩‍👩‍👧\n\n", &style);
            }
        }
        assert_eq!(fonts.layout("", &TextStyle::default()).width(), 0.0);
    }

    #[test]
    fn survives_absurd_sizes() {
        let mut fonts = Fonts::new(&theme::Font {
            size: f32::INFINITY,
            ..theme::Font::default()
        });
        for size in [None, Some(0.0), Some(-1.0), Some(1e30), Some(f32::NAN)] {
            let style = TextStyle {
                size,
                max_width: Some(-10.0),
                ..TextStyle::default()
            };
            let height = fonts.layout("text", &style).height();
            assert!((0.0..=MAX_SIZE * LINE_HEIGHT).contains(&height), "{size:?}");
        }
    }
}
