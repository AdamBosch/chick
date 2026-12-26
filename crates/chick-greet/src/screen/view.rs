//! Where things are, and how they look.

use chick_common::theme::Theme;
use chick_ui::{Canvas, Fonts, Rect, Text, TextStyle};

use crate::form::{Field, Form, Status};

const WIDTH: f32 = 340.0;
const GAP: f32 = 12.0;

/// The places of everything on an output of this size.
#[derive(Debug, PartialEq)]
pub struct Places {
    user: Rect,
    password: Rect,
    session: Rect,
    reboot: Rect,
    power_off: Rect,
}

/// What a click hit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Field(Field),
    PreviousSession,
    NextSession,
}

impl Places {
    /// `size` is that of the font.
    pub fn new((width, height): (f32, f32), size: f32) -> Self {
        let line = (size * 2.6).round();
        let across = WIDTH.max(size * 20.0).min(width - 2.0 * GAP).max(1.0);
        let x = ((width - across) / 2.0).round();
        let y = (height / 2.0 - line).round();
        let row = |index: f32| Rect::new(x, y + index * (line + GAP), across, line);
        let button = (across - GAP) / 2.0;
        let bottom = (height - line - 3.0 * GAP).round();
        Self {
            user: row(0.0),
            password: row(1.0),
            session: row(2.0),
            reboot: Rect::new(x, bottom, button, line),
            power_off: Rect::new(x + button + GAP, bottom, button, line),
        }
    }

    pub fn hit(&self, position: (f64, f64)) -> Option<Hit> {
        if self.session.contains(position) {
            let middle = self.session.x + self.session.width / 2.0;
            return Some(match position.0 < f64::from(middle) {
                true => Hit::PreviousSession,
                false => Hit::NextSession,
            });
        }
        let fields = [
            (Field::User, self.user),
            (Field::Password, self.password),
            (Field::Reboot, self.reboot),
            (Field::PowerOff, self.power_off),
        ];
        let mut fields = fields.into_iter();
        let (field, _) = fields.find(|(_, rect)| rect.contains(position))?;
        Some(Hit::Field(field))
    }
}

pub struct View<'a, 'b> {
    pub canvas: &'a mut Canvas<'b>,
    pub fonts: &'a mut Fonts,
    pub theme: &'a Theme,
    pub form: &'a Form,
}

impl View<'_, '_> {
    pub fn draw(&mut self, time: &str, date: &str) {
        let (width, height) = self.canvas.size();
        let colors = self.theme.colors.clone();
        let size = self.theme.font.size;
        let all = Rect::new(0.0, 0.0, width, height);
        self.canvas.rect(all, colors.background);
        let places = Places::new((width, height), size);

        let time = self.line(time, size * 4.0, width);
        let date = self.line(date, size, width);
        let mut y = places.user.y - 3.0 * GAP - date.height();
        self.centre(&date, all, y, colors.muted);
        y -= time.height();
        self.centre(&time, all, y, colors.text);

        self.input(places.user, Field::User, "User name", &self.form.user);
        // How many there are is no secret here, unlike on a locked screen: it helps to
        // notice keys that did not arrive.
        let dots = "●".repeat(self.form.password_length().min(200));
        self.input(places.password, Field::Password, "Password", &dots);

        self.frame(places.session, Field::Session);
        let arrows = [("‹", 0.0), ("›", places.session.width - 3.0 * GAP)];
        for (arrow, x) in arrows {
            let arrow = self.line(arrow, size, width);
            let part = Rect {
                x: places.session.x + x,
                width: 3.0 * GAP,
                ..places.session
            };
            self.middle(&arrow, part, colors.muted);
        }
        let name = self.form.session().unwrap_or("No session");
        let name = self.line(name, size, places.session.width - 6.0 * GAP);
        self.middle(&name, places.session, colors.text);

        for (rect, field, label) in [
            (places.reboot, Field::Reboot, "Restart"),
            (places.power_off, Field::PowerOff, "Shut down"),
        ] {
            self.frame(rect, field);
            let label = self.line(label, size, rect.width - GAP);
            self.middle(&label, rect, colors.text);
        }

        let mut lines = match &self.form.status {
            Status::Idle => Vec::new(),
            Status::Busy(what) => vec![((*what).to_owned(), colors.accent)],
            Status::Problem(what) => vec![(what.clone(), colors.urgent)],
        };
        if self.form.caps_lock {
            lines.push(("Caps Lock is on".into(), colors.text));
        }
        // The wrong one is a common reason for a wrong password.
        if self.form.layout > 0 {
            let number = self.form.layout + 1;
            lines.push((format!("Keyboard layout {number}"), colors.text));
        }
        let mut y = places.session.y + places.session.height + 2.0 * GAP;
        let style = TextStyle {
            max_width: Some((width - 2.0 * GAP).min(600.0)),
            max_lines: 3,
            ..TextStyle::default()
        };
        for (line, color) in lines {
            let line = self.fonts.layout(&line, &style);
            self.centre(&line, all, y, color);
            y += line.height() + GAP / 2.0;
        }
    }

    fn line(&mut self, text: &str, size: f32, width: f32) -> Text {
        let style = TextStyle {
            size: Some(size),
            max_width: Some(width.max(1.0)),
            max_lines: 1,
            ..TextStyle::default()
        };
        self.fonts.layout(text, &style)
    }

    fn centre(&mut self, text: &Text, rect: Rect, y: f32, color: chick_common::theme::Color) {
        let x = rect.x + (rect.width - text.width()) / 2.0;
        self.canvas.text(self.fonts, text, x, y, color);
    }

    fn middle(&mut self, text: &Text, rect: Rect, color: chick_common::theme::Color) {
        let y = rect.y + (rect.height - text.height()) / 2.0;
        self.centre(text, rect, y, color);
    }

    fn frame(&mut self, rect: Rect, field: Field) {
        let colors = &self.theme.colors;
        let focused = self.form.focus == field;
        let (color, width) = match focused {
            true => (colors.accent, 2.0),
            false => (colors.border, 1.0),
        };
        let radius = (self.theme.border.radius as f32).min(rect.height / 2.0);
        self.canvas.rounded_rect(rect, radius, colors.surface);
        self.canvas.border(rect, radius, width, color);
    }

    /// `hint` is shown while it is empty.
    fn input(&mut self, rect: Rect, field: Field, hint: &str, text: &str) {
        self.frame(rect, field);
        let colors = &self.theme.colors;
        let (shown, color) = match text {
            "" => (hint, colors.muted),
            text => (text, colors.text),
        };
        let (accent, size) = (colors.accent, self.theme.font.size);
        let shown = self.line(shown, size, rect.width - 3.0 * GAP);
        let y = rect.y + (rect.height - shown.height()) / 2.0;
        let x = rect.x + GAP;
        self.canvas.text(self.fonts, &shown, x, y, color);
        if self.form.focus == field {
            let end = if text.is_empty() { 0.0 } else { shown.width() };
            let cursor = Rect::new(x + end + 1.0, y, 2.0, shown.height());
            self.canvas.rect(cursor, accent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn middle(rect: Rect) -> (f64, f64) {
        let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
        (x.into(), y.into())
    }

    #[test]
    fn finds_what_was_clicked() {
        let places = Places::new((1920.0, 1080.0), 14.0);
        let field = |rect| places.hit(middle(rect));
        assert_eq!(field(places.user), Some(Hit::Field(Field::User)));
        assert_eq!(field(places.password), Some(Hit::Field(Field::Password)));
        assert_eq!(field(places.reboot), Some(Hit::Field(Field::Reboot)));
        assert_eq!(field(places.power_off), Some(Hit::Field(Field::PowerOff)));
        let (x, y) = middle(places.session);
        assert_eq!(places.hit((x - 50.0, y)), Some(Hit::PreviousSession));
        assert_eq!(places.hit((x + 50.0, y)), Some(Hit::NextSession));
        assert_eq!(places.hit((5.0, 5.0)), None);
    }

    #[test]
    fn nothing_overlaps_on_usual_screens() {
        for size in [(1280.0, 720.0), (1920.0, 1080.0), (1080.0, 1920.0)] {
            for font in [8.0, 14.0, 24.0] {
                let places = Places::new(size, font);
                let rows = [places.user, places.password, places.session, places.reboot];
                for pair in rows.windows(2) {
                    assert!(pair[0].y + pair[0].height < pair[1].y, "{size:?} {font}");
                }
                assert!(places.reboot.y + places.reboot.height < size.1);
                assert!(places.user.x >= 0.0);
            }
        }
    }
}
