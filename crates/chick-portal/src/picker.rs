//! Asks the user what to share, or what to take a picture of.

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use chick_common::theme::Theme;
use chick_ui::calloop::channel::Channel;
use chick_ui::{
    Anchor, App, BTN_LEFT, BTN_RIGHT, Canvas, CursorIcon, Fonts, KeyboardEvent,
    KeyboardInteractivity, Keysym, Layer, LayerOptions, PointerEvent, PointerKind, Rect, SurfaceId,
    Text, TextStyle, Ui, markup,
};

const WIDTH: f32 = 560.0;
/// More are reached by scrolling.
const MOST_LINES: usize = 10;
/// Between the border and what is inside.
const PADDING: f32 = 12.0;
/// Around the contents of a line.
const LINE_PADDING: (f32, f32) = (8.0, 6.0);
const GAP: f32 = 10.0;
/// In characters. More would not fit.
const LONGEST: usize = 300;

/// The window can open while the user types or clicks somewhere else. That must
/// not count as an answer.
const DELAY: Duration = Duration::from_millis(500);

/// One picker at a time. Others wait here.
static OPEN: Mutex<()> = Mutex::new(());

pub struct Question {
    /// What the program wants to do.
    pub title: String,
    pub items: Vec<Item>,
    /// A box to tick, and whether it is ticked at first.
    pub tick: Option<(String, bool)>,
}

pub struct Item {
    pub title: String,
    /// Shown next to it.
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    /// The position in [`Question::items`].
    pub item: usize,
    pub ticked: bool,
}

/// Waits until the user has decided. `None` if they do not want it, or if
/// something arrives through `cancel`.
pub fn ask(question: Question, cancel: Channel<()>) -> Result<Option<Answer>, String> {
    let _open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    let theme = Theme::load().unwrap_or_else(|error| {
        tracing::warn!("using the default theme: {error}");
        Theme::default()
    });
    let mut fonts = Fonts::new(&theme.font);
    let line = fonts.layout("Ag", &TextStyle::default()).height();
    let menu = Menu::new(question.items.len(), MOST_LINES);
    let frame = Frame {
        line: (line + 2.0 * LINE_PADDING.1).ceil(),
        lines: menu.lines,
        tick: question.tick.is_some(),
    };
    let picker = chick_ui::run(|ui: &mut Ui<Picker>| {
        let surface = ui.layer_surface(LayerOptions {
            layer: Layer::Overlay,
            anchor: Anchor::empty(),
            size: frame.size(),
            keyboard: KeyboardInteractivity::Exclusive,
            ..LayerOptions::new("chick-portal")
        });
        if let Some(surface) = surface {
            ui.set_cursor(surface, CursorIcon::Default);
        }
        ui.loop_handle()
            .insert_source(cancel, |_, (), state| {
                state.app.answer = None;
                state.ui.exit();
            })
            .map_err(|error| chick_ui::Error::EventLoop(error.error))?;
        Ok::<_, chick_ui::Error>(Picker {
            ticked: question.tick.as_ref().is_some_and(|(_, ticked)| *ticked),
            question,
            theme,
            fonts,
            menu,
            frame,
            shown: None,
            scrolled: 0.0,
            answer: None,
        })
    });
    picker
        .map(|picker| picker.answer)
        .map_err(|error| error.to_string())
}

/// Which line is selected, and which ones are visible.
#[derive(Debug, PartialEq)]
struct Menu {
    count: usize,
    lines: usize,
    /// The first visible one.
    top: usize,
    /// None at first, so that nothing is chosen by accident.
    selected: Option<usize>,
}

impl Menu {
    fn new(count: usize, most: usize) -> Self {
        Self {
            count,
            lines: count.min(most),
            top: 0,
            selected: None,
        }
    }

    /// Goes around at the ends.
    fn step(&mut self, down: bool) {
        if self.count == 0 {
            return;
        }
        let last = self.count - 1;
        let next = match self.selected {
            None if down => 0,
            None => last,
            Some(index) if down => (index + 1) % self.count,
            Some(index) => index.checked_sub(1).unwrap_or(last),
        };
        self.selected = Some(next);
        self.top = self
            .top
            .min(next)
            .max((next + 1).saturating_sub(self.lines));
    }

    /// Moves what is visible, without selecting something else.
    fn scroll(&mut self, lines: i64) {
        let most = (self.count - self.lines) as i64;
        self.top = (self.top as i64 + lines).clamp(0, most) as usize;
    }

    /// The item in a visible line.
    fn at(&self, line: usize) -> Option<usize> {
        Some(self.top + line).filter(|&index| line < self.lines && index < self.count)
    }
}

/// Where everything is.
#[derive(Debug, Clone, Copy)]
struct Frame {
    line: f32,
    lines: usize,
    tick: bool,
}

impl Frame {
    fn size(&self) -> (u32, u32) {
        let hint = self.row(1 + self.lines + usize::from(self.tick));
        let height = hint.y + hint.height + PADDING;
        (WIDTH as u32, height.ceil() as u32)
    }

    fn row(&self, index: usize) -> Rect {
        let y = PADDING + index as f32 * self.line;
        Rect::new(PADDING, y, WIDTH - 2.0 * PADDING, self.line)
    }

    fn title(&self) -> Rect {
        self.row(0)
    }

    fn item(&self, line: usize) -> Rect {
        self.row(1 + line)
    }

    fn tick(&self) -> Option<Rect> {
        self.tick.then(|| self.row(1 + self.lines))
    }

    fn hint(&self) -> Rect {
        self.row(1 + self.lines + usize::from(self.tick))
    }

    fn line_at(&self, point: (f64, f64)) -> Option<usize> {
        (0..self.lines).find(|&line| self.item(line).contains(point))
    }
}

struct Picker {
    question: Question,
    theme: Theme,
    fonts: Fonts,
    menu: Menu,
    frame: Frame,
    ticked: bool,
    /// When it was first drawn.
    shown: Option<Instant>,
    /// Parts of a line that were not scrolled yet.
    scrolled: f64,
    answer: Option<Answer>,
}

impl Picker {
    fn choose(&mut self, ui: &mut Ui<Self>, item: Option<usize>) {
        let seen = self.shown.is_some_and(|shown| shown.elapsed() >= DELAY);
        if let Some(item) = item
            && seen
        {
            self.answer = Some(Answer {
                item,
                ticked: self.ticked,
            });
            ui.exit();
        }
    }

    fn change_tick(&mut self) {
        if self.question.tick.is_some() {
            self.ticked = !self.ticked;
        }
    }

    fn text(&mut self, text: &str, width: f32, bold: bool) -> Text {
        let style = TextStyle {
            max_width: Some(width.max(0.0)),
            bold,
            ..TextStyle::default()
        };
        // Titles are from other programs, and may have line breaks.
        let text = markup::clean(text, LONGEST).replace('\n', " ");
        self.fonts.layout(&text, &style)
    }
}

impl App for Picker {
    fn closed(&mut self, ui: &mut Ui<Self>, _: SurfaceId) {
        ui.exit();
    }

    fn pointer(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: PointerEvent) {
        let line = self.frame.line_at(event.position);
        let item = line.and_then(|line| self.menu.at(line));
        match event.kind {
            // Not when it only happens to be where the window opens.
            PointerKind::Motion => {
                if item.is_none() || self.menu.selected == item {
                    return;
                }
                self.menu.selected = item;
            }
            PointerKind::Press(BTN_LEFT) => {
                let tick = self.frame.tick();
                if tick.is_some_and(|tick| tick.contains(event.position)) {
                    self.change_tick();
                } else {
                    self.choose(ui, item);
                }
            }
            PointerKind::Press(BTN_RIGHT) => ui.exit(),
            PointerKind::Scroll(scroll) => {
                self.scrolled += if scroll.clicks.1 != 0.0 {
                    scroll.clicks.1
                } else {
                    scroll.pixels.1 / f64::from(self.frame.line)
                };
                let lines = self.scrolled.trunc();
                self.scrolled -= lines;
                self.menu.scroll(lines as i64);
            }
            _ => return,
        }
        ui.redraw(surface);
    }

    fn keyboard(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: KeyboardEvent) {
        let (KeyboardEvent::Press(key) | KeyboardEvent::Repeat(key)) = &event else {
            return;
        };
        match key.keysym {
            Keysym::Escape => ui.exit(),
            Keysym::Down | Keysym::Tab | Keysym::j => self.menu.step(true),
            Keysym::Up | Keysym::ISO_Left_Tab | Keysym::k => self.menu.step(false),
            Keysym::space if matches!(event, KeyboardEvent::Press(_)) => self.change_tick(),
            // Only a new press, or a key held down since before would do it.
            Keysym::Return | Keysym::KP_Enter if matches!(event, KeyboardEvent::Press(_)) => {
                self.choose(ui, self.menu.selected);
            }
            _ => return,
        }
        ui.redraw(surface);
    }

    fn draw(&mut self, _: SurfaceId, canvas: &mut Canvas) {
        self.shown.get_or_insert_with(Instant::now);
        let colors = self.theme.colors.clone();
        let border = self.theme.border.clone();
        let (width, height) = canvas.size();
        let window = Rect::new(0.0, 0.0, width, height);
        let radius = border.radius as f32;
        canvas.rounded_rect(window, radius, colors.background);
        let left = |area: Rect| area.x + LINE_PADDING.0;
        let space = |area: Rect| area.width - 2.0 * LINE_PADDING.0;
        let middle = |area: Rect, text: &Text| area.y + (area.height - text.height()) / 2.0;

        let area = self.frame.title();
        let title = self.question.title.clone();
        let title = self.text(&title, space(area), true);
        let y = middle(area, &title);
        canvas.text(&mut self.fonts, &title, left(area), y, colors.text);

        for line in 0..self.menu.lines {
            let Some(index) = self.menu.at(line) else {
                break;
            };
            let area = self.frame.item(line);
            if self.menu.selected == Some(index) {
                let radius = (radius / 2.0).min(area.height / 2.0);
                canvas.rounded_rect(area, radius, colors.surface);
            }
            let item = &self.question.items[index];
            let (title, detail) = (item.title.clone(), item.detail.clone());
            let detail = self.text(&detail, space(area) / 2.0, false);
            let title = self.text(&title, space(area) - detail.width() - GAP, false);
            let y = middle(area, &title);
            canvas.text(&mut self.fonts, &title, left(area), y, colors.text);
            let x = area.x + area.width - LINE_PADDING.0 - detail.width();
            canvas.text(&mut self.fonts, &detail, x, y, colors.muted);
        }

        if let (Some(area), Some((label, _))) = (self.frame.tick(), &self.question.tick) {
            let label = label.clone();
            let size = (area.height - 2.0 * LINE_PADDING.1).min(14.0);
            let y = area.y + (area.height - size) / 2.0;
            let mark = Rect::new(left(area), y, size, size);
            canvas.border(mark, 2.0, 1.0, colors.border);
            if self.ticked {
                canvas.rounded_rect(mark.inset(3.0), 1.0, colors.accent);
            }
            let label = self.text(&label, space(area) - size - GAP, false);
            let (x, y) = (mark.x + size + GAP, middle(area, &label));
            canvas.text(&mut self.fonts, &label, x, y, colors.text);
        }

        let area = self.frame.hint();
        let hidden = self.menu.count - self.menu.lines;
        let mut hint = "Enter or click: choose   Esc: refuse".to_owned();
        if self.frame.tick {
            hint.push_str("   Space: remember");
        }
        if hidden > 0 {
            hint.push_str(&format!("   {} in all", self.menu.count));
        }
        let hint = self.text(&hint, space(area), false);
        let y = middle(area, &hint);
        canvas.text(&mut self.fonts, &hint, left(area), y, colors.muted);

        canvas.border(window, radius, border.width as f32, colors.border);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_nothing_until_asked() {
        let mut menu = Menu::new(3, 10);
        assert_eq!((menu.selected, menu.lines), (None, 3));
        menu.step(true);
        assert_eq!(menu.selected, Some(0));
        menu.step(false);
        assert_eq!(menu.selected, Some(2));
        menu.step(true);
        assert_eq!(menu.selected, Some(0));
        let mut none = Menu::new(0, 10);
        none.step(true);
        none.scroll(1);
        assert_eq!((none.selected, none.at(0)), (None, None));
    }

    #[test]
    fn keeps_the_selection_visible() {
        let mut menu = Menu::new(5, 2);
        for (down, selected, top) in [
            (true, 0, 0),
            (true, 1, 0),
            (true, 2, 1),
            (false, 1, 1),
            (false, 0, 0),
            (false, 4, 3),
        ] {
            menu.step(down);
            assert_eq!((menu.selected, menu.top), (Some(selected), top));
        }
        menu.scroll(-2);
        assert_eq!((menu.selected, menu.top, menu.at(1)), (Some(4), 1, Some(2)));
        menu.scroll(100);
        assert_eq!((menu.top, menu.at(2)), (3, None));
    }

    #[test]
    fn finds_lines_by_position() {
        let mut frame = Frame {
            line: 20.0,
            lines: 2,
            tick: true,
        };
        // Title, two items, the box and the hint.
        assert_eq!(frame.size(), (560, 124));
        assert_eq!(frame.line_at((100.0, 20.0)), None);
        assert_eq!(frame.line_at((100.0, 33.0)), Some(0));
        assert_eq!(frame.line_at((100.0, 71.0)), Some(1));
        assert_eq!(frame.line_at((100.0, 73.0)), None);
        assert!(
            frame
                .tick()
                .is_some_and(|tick| tick.contains((100.0, 73.0)))
        );
        frame.tick = false;
        assert_eq!(frame.size(), (560, 104));
    }
}
