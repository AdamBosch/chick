//! Lays out and draws the window.

use chick_common::theme::{Color, Theme};
use chick_ui::{Canvas, Fonts, Rect, Span, Text, TextStyle};

use crate::config::Config;
use crate::icons::Icons;
use crate::menu::Menu;

/// Between the border and what is inside.
const PADDING: f32 = 8.0;
/// Around the contents of a line.
const LINE_PADDING: (f32, f32) = (8.0, 5.0);
/// Between things next to each other.
const GAP: f32 = 10.0;
/// Laying out more takes long, and it would not fit.
const LONGEST: usize = 400;

/// Where everything is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    width: f32,
    /// Of the input and of every entry.
    line: f32,
    lines: usize,
    icon: f32,
}

impl Frame {
    /// `text` is the height of a line of text.
    pub fn new(config: &Config, text: f32) -> Self {
        Self {
            width: config.width as f32,
            line: (text.max(config.icon_size as f32) + 2.0 * LINE_PADDING.1).ceil(),
            lines: config.lines,
            icon: config.icon_size as f32,
        }
    }

    /// Of the whole window, in logical pixels.
    pub fn size(&self) -> (u32, u32) {
        let height = self.list() + self.lines as f32 * self.line + PADDING;
        (self.width as u32, height.ceil() as u32)
    }

    fn input(&self) -> Rect {
        Rect::new(PADDING, PADDING, self.width - 2.0 * PADDING, self.line)
    }

    /// Where the entries start.
    fn list(&self) -> f32 {
        2.0 * PADDING + self.line + 1.0
    }

    /// An entry, counted from the first visible one.
    fn entry(&self, index: usize) -> Rect {
        let y = self.list() + index as f32 * self.line;
        Rect::new(PADDING, y, self.width - 2.0 * PADDING, self.line)
    }

    /// The visible entry below a point.
    pub fn entry_at(&self, point: (f64, f64)) -> Option<usize> {
        (0..self.lines).find(|&index| self.entry(index).contains(point))
    }

    pub fn line_height(&self) -> f32 {
        self.line
    }
}

struct Line {
    title: Text,
    icon: String,
}

pub struct View {
    theme: Theme,
    prompt: String,
    pub frame: Frame,
    /// The visible entries, and the first of their places. `None` after a
    /// change.
    lines: Option<(usize, Vec<Line>)>,
}

impl View {
    pub fn new(theme: Theme, prompt: String, frame: Frame) -> Self {
        Self {
            theme,
            prompt,
            frame,
            lines: None,
        }
    }

    /// Call it when other entries are found.
    pub fn changed(&mut self) {
        self.lines = None;
    }

    /// Without `icons` there is no space for them. `message` is shown in place
    /// of the count.
    pub fn draw(
        &mut self,
        canvas: &mut Canvas,
        fonts: &mut Fonts,
        menu: &mut Menu,
        icons: Option<&mut Icons>,
        message: Option<&str>,
    ) {
        let colors = self.theme.colors.clone();
        let (width, height) = canvas.size();
        let window = Rect::new(0.0, 0.0, width, height);
        let radius = self.theme.border.radius as f32;
        canvas.rounded_rect(window, radius, colors.background);

        self.draw_input(canvas, fonts, menu, message);
        let line = Rect::new(0.0, self.frame.list() - PADDING / 2.0 - 1.0, width, 1.0);
        canvas.rect(line, colors.surface);
        self.draw_entries(canvas, fonts, menu, icons);

        canvas.border(
            window,
            radius,
            self.theme.border.width as f32,
            colors.border,
        );
    }

    fn draw_input(
        &self,
        canvas: &mut Canvas,
        fonts: &mut Fonts,
        menu: &Menu,
        message: Option<&str>,
    ) {
        let colors = &self.theme.colors;
        let area = self.frame.input();
        let (left, right) = (
            area.x + LINE_PADDING.0,
            area.x + area.width - LINE_PADDING.0,
        );
        let middle = |height: f32| area.y + (area.height - height) / 2.0;

        let count = format!("{}/{}", menu.found(), menu.len());
        let (text, color, share) = match message {
            Some(message) => (message, colors.urgent, 0.75),
            None => (&*count, colors.muted, 0.5),
        };
        let side = cut(fonts, text, (right - left) * share);
        let end = right - side.width();
        canvas.text(fonts, &side, end, middle(side.height()), color);
        let end = end - GAP;

        let prompt = cut(fonts, &self.prompt, (right - left) / 3.0);
        canvas.text(fonts, &prompt, left, middle(prompt.height()), colors.accent);
        // Spaces at the end count too, so that it can be "> ".
        let start = left + prompt.width();

        let (before, after) = menu.input.parts();
        let mut before = before;
        let mut typed = fonts.layout(tail(before), &TextStyle::default());
        // Only the end of a long text, where the cursor is.
        while typed.width() > (end - start).max(0.0) {
            let count = before.chars().count();
            let Some((index, _)) = before.char_indices().nth(1 + count / 20) else {
                break;
            };
            before = &before[index..];
            typed = fonts.layout(tail(before), &TextStyle::default());
        }
        let y = middle(typed.height());
        canvas.text(fonts, &typed, start, y, colors.text);
        let cursor = start + typed.width();
        let caret = Rect::new(cursor, y, 1.0, typed.height());
        canvas.rect(caret, colors.accent);
        if !after.is_empty() {
            let rest = cut(fonts, after, end - cursor - 1.0);
            canvas.text(fonts, &rest, cursor + 1.0, y, colors.text);
        }
    }

    fn draw_entries(
        &mut self,
        canvas: &mut Canvas,
        fonts: &mut Fonts,
        menu: &mut Menu,
        mut icons: Option<&mut Icons>,
    ) {
        let colors = &self.theme.colors;
        let visible = menu.visible();
        let frame = self.frame;
        let icon_space = if icons.is_some() {
            frame.icon + GAP
        } else {
            0.0
        };
        let old = (self.lines.take()).filter(|(top, _)| *top == visible.start);
        let (_, lines) = self.lines.insert(old.unwrap_or_else(|| {
            let width = frame.entry(0).width - 2.0 * LINE_PADDING.0 - icon_space;
            let lines = visible.clone().filter_map(|place| {
                let (item, marks) = menu.at(place)?;
                let spans = highlight(&item.title, &marks, colors.accent);
                let style = TextStyle {
                    max_width: Some(width),
                    ..TextStyle::default()
                };
                Some(Line {
                    title: fonts.layout_spans(&spans, &style),
                    icon: item.icon.clone(),
                })
            });
            (visible.start, lines.collect())
        }));

        for (index, line) in lines.iter().enumerate() {
            let area = frame.entry(index);
            if menu.is_selected(visible.start + index) {
                let radius = (self.theme.border.radius as f32 / 2.0).min(area.height / 2.0);
                canvas.rounded_rect(area, radius, colors.surface);
            }
            let left = area.x + LINE_PADDING.0;
            if let Some(icons) = &mut icons {
                let place = Rect::new(left, area.y, frame.icon, area.height);
                icons.draw(&line.icon, canvas, place, colors.text);
            }
            let y = area.y + (area.height - line.title.height()) / 2.0;
            canvas.text(fonts, &line.title, left + icon_space, y, colors.text);
        }
    }
}

fn cut(fonts: &mut Fonts, text: &str, width: f32) -> Text {
    let style = TextStyle {
        max_width: Some(width),
        ..TextStyle::default()
    };
    fonts.layout(&printable(text.chars().take(LONGEST)), &style)
}

/// The end of a long text.
fn tail(text: &str) -> &str {
    let start = text.char_indices().rev().take(LONGEST).last();
    &text[start.map_or(0, |(index, _)| index)..]
}

/// Tabs and the like have no useful width.
fn printable(text: impl Iterator<Item = char>) -> String {
    text.map(|char| if char.is_control() { ' ' } else { char })
        .collect()
}

/// Splits a title into parts, with the marked characters in another colour.
fn highlight(title: &str, marks: &[bool], color: Color) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    let mut last = None;
    let title = printable(title.chars().take(LONGEST));
    for (index, char) in title.chars().enumerate() {
        let marked = marks.get(index).copied().unwrap_or(false);
        match spans.last_mut() {
            Some(span) if last == Some(marked) => span.text.push(char),
            _ => spans.push(Span {
                text: char.into(),
                color: marked.then_some(color),
                ..Span::default()
            }),
        }
        last = Some(marked);
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_entries_by_position() {
        let config = Config {
            lines: 2,
            width: 200,
            icon_size: 0,
            ..Config::default()
        };
        let frame = Frame::new(&config, 20.0);
        let (width, height) = frame.size();
        assert_eq!((width, height), (200, 115));
        let at = |x: f64, y: f64| frame.entry_at((x, y));
        assert_eq!(at(100.0, 20.0), None);
        assert_eq!(at(100.0, 48.0), Some(0));
        assert_eq!(at(100.0, 78.0), Some(1));
        assert_eq!(at(100.0, 110.0), None);
        assert_eq!(at(2.0, 60.0), None);
    }

    #[test]
    fn splits_at_marks() {
        let color = Theme::default().colors.accent;
        let marks = [false, true, true, false];
        let spans = highlight("a\tbé", &marks, color);
        let parts: Vec<_> = (spans.iter())
            .map(|span| (&*span.text, span.color.is_some()))
            .collect();
        assert_eq!(parts, [("a", false), (" b", true), ("é", false)]);
        assert_eq!(highlight("ab", &[], color).len(), 1);
        assert!(highlight("", &[], color).is_empty());
    }

    #[test]
    fn keeps_the_end() {
        assert_eq!(tail("abc"), "abc");
        assert_eq!(tail(""), "");
        let long = "é".repeat(LONGEST + 5);
        assert_eq!(tail(&long).chars().count(), LONGEST);
    }
}
