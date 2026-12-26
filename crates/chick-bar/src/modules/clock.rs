//! The time, with a calendar as the tooltip.

use std::io;
use std::rc::Rc;

use chick_common::timer::WallTimer;
use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::{BTN_LEFT, Span};
use jiff::civil::Date;
use jiff::{Timestamp, ZonedDateTime};

use super::{Item, Module, Slot, plain};
use crate::config;

pub struct Clock {
    /// The one in use is first.
    formats: [String; 2],
    timer: Rc<WallTimer>,
    text: String,
}

impl Clock {
    pub fn start(slot: Slot<Self>, config: &config::Clock) -> io::Result<Self> {
        let mut clock = Self {
            formats: [config.format.clone(), config.other_format.clone()],
            timer: slot.timer(Self::update)?,
            text: String::new(),
        };
        clock.update();
        Ok(clock)
    }

    /// Shows the current time, and sets the timer for when it changes.
    fn update(&mut self) {
        // Again if the clock is changed in between, but not forever.
        for _ in 0..3 {
            let now = ZonedDateTime::now();
            self.text = show(&self.formats[0], &now);
            let step = if has_seconds(&self.formats[0]) { 1 } else { 60 };
            let next = (now.timestamp().as_second().div_euclid(step) + 1) * step;
            let set = Timestamp::from_second(next)
                .map_err(io::Error::other)
                .and_then(|next| self.timer.set(next));
            match set {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => return tracing::error!("the clock stands still: {error}"),
            }
        }
    }
}

impl Module for Clock {
    fn view(&self, _: &WlOutput) -> Vec<Item> {
        vec![Item::new(&self.text).clickable(true)]
    }

    fn tooltip(&self, _: u32) -> Option<Vec<Span>> {
        Some(calendar(ZonedDateTime::now().date()))
    }

    fn press(&mut self, _: u32, button: u32) {
        if button == BTN_LEFT {
            self.formats.swap(0, 1);
            self.update();
        }
    }
}

/// The formats were checked when the config was loaded.
fn show(format: &str, time: &ZonedDateTime) -> String {
    jiff::fmt::strtime::format(format, time).unwrap_or_default()
}

/// Whether it has to be updated every second.
fn has_seconds(format: &str) -> bool {
    let at = |second| {
        let time = Timestamp::from_second(second).ok()?;
        Some(show(
            format,
            &time.to_zoned_datetime(jiff::tz::TimeZone::UTC),
        ))
    };
    at(0) != at(1)
}

/// The month of `today`, with weeks from Monday.
fn calendar(today: Date) -> Vec<Span> {
    let bold = |text: String| Span {
        text,
        bold: true,
        ..Span::default()
    };
    let mut spans = vec![bold(today.strftime("%B %Y").to_string())];
    let mut text = String::from("\nMo Tu We Th Fr Sa Su\n");
    let before = today.first_of_month().weekday().to_monday_zero_offset();
    text.push_str(&"   ".repeat(usize::try_from(before).unwrap_or(0)));
    for day in 1..=today.days_in_month() {
        if day == today.day() {
            spans.extend(plain(std::mem::take(&mut text)));
            spans.push(Span {
                underline: true,
                ..bold(format!("{day:2}"))
            });
        } else {
            text.push_str(&format!("{day:2}"));
        }
        if day < today.days_in_month() {
            let ends_week = (before + day) % 7 == 0;
            text.push(if ends_week { '\n' } else { ' ' });
        }
    }
    spans.extend(plain(text));
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use chick_ui::markup;

    #[test]
    fn knows_when_seconds_matter() {
        assert!(has_seconds("%H:%M:%S") && has_seconds("%T"));
        assert!(!has_seconds("%H:%M") && !has_seconds("%a, %d %b"));
    }

    #[test]
    fn shows_the_month() {
        let spans = calendar(Date::new(2026, 12, 26).unwrap());
        let expected = "\
December 2026
Mo Tu We Th Fr Sa Su
    1  2  3  4  5  6
 7  8  9 10 11 12 13
14 15 16 17 18 19 20
21 22 23 24 25 26 27
28 29 30 31";
        assert_eq!(markup::plain(&spans), expected);
        let today = spans.iter().find(|span| span.underline).unwrap();
        assert_eq!(today.text, "26");
        // Ends on a Sunday.
        let spans = calendar(Date::new(2026, 5, 31).unwrap());
        assert!(markup::plain(&spans).ends_with("30 31"));
    }
}
