//! Fixed text, or the output of a script.

use std::io;
use std::rc::Rc;

use chick_common::timer::WallTimer;
use chick_ui::calloop::channel::Sender;
use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::{BTN_LEFT, BTN_RIGHT, Span, markup};
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;

use super::{Item, Look, Module, Slot, plain};
use crate::config;
use crate::process::{self, Event, Script, Split};

const LONGEST_TEXT: usize = 300;
const LONGEST_TOOLTIP: usize = 5000;

/// In seconds, after a failure. Scripts often fail at the start of a session,
/// because there is no network yet.
const RETRY: u32 = 30;

pub struct Custom {
    config: config::Custom,
    output: Output,
    running: Option<Script>,
    timer: Rc<WallTimer>,
    messages: Sender<Message>,
}

enum Message {
    Script(Event),
    /// A command from a click has ended, and may have changed something.
    Clicked,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Output {
    text: Vec<Span>,
    tooltip: Vec<Span>,
    look: Look,
}

impl Custom {
    pub fn start(slot: Slot<Self>, config: config::Custom) -> io::Result<Self> {
        let mut custom = Self {
            output: Output {
                text: plain(&config.text),
                ..Output::default()
            },
            running: None,
            timer: slot.timer(Self::run)?,
            messages: slot.receive(Self::receive)?,
            config,
        };
        custom.run();
        Ok(custom)
    }

    /// Starts the script, unless it is still running.
    fn run(&mut self) {
        if self.config.exec.is_empty() || self.running.is_some() {
            return;
        }
        let split = match self.config.interval {
            Some(_) => Split::Whole,
            None => Split::Lines,
        };
        let messages = self.messages.clone();
        let report = move |event| messages.send(Message::Script(event)).is_ok();
        match Script::start(&self.config.exec, split, report) {
            Ok(script) => self.running = Some(script),
            Err(error) => {
                tracing::error!("cannot run {:?}: {error}", self.config.exec);
                self.run_after(RETRY);
            }
        }
    }

    fn run_after(&self, seconds: u32) {
        // At least one, or a script could keep the machine busy.
        let pause = SignedDuration::from_secs(seconds.max(1).into());
        // If the clock was changed, the timer goes off now, which is fine.
        if let Err(error) = self.timer.set(Timestamp::now() + pause) {
            tracing::error!("{:?} will not run again: {error}", self.config.exec);
        }
    }

    fn receive(&mut self, message: Message) {
        match message {
            Message::Script(Event::Output(text)) => {
                match parse(&text, self.config.json) {
                    Ok(output) => self.output = output,
                    // The text stays, because it is likely still right.
                    Err(error) => {
                        tracing::warn!("bad output from {:?}: {error}", self.config.exec);
                    }
                }
            }
            Message::Script(Event::Ended(success)) => {
                self.running = None;
                if !success {
                    tracing::warn!("{:?} failed", self.config.exec);
                }
                match (self.config.interval, success) {
                    (Some(seconds), true) => self.run_after(seconds),
                    (Some(seconds), false) => self.run_after(seconds.min(RETRY)),
                    (None, false) => self.run_after(RETRY),
                    (None, true) => {}
                }
            }
            Message::Clicked => self.run(),
        }
    }
}

/// What scripts for waybar print. Other keys are ignored.
#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
struct Json {
    text: String,
    tooltip: String,
    class: Classes,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Classes {
    One(String),
    Many(Vec<String>),
}

impl Default for Classes {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

fn parse(text: &str, json: bool) -> Result<Output, serde_json::Error> {
    if !json {
        let line = text.lines().next().unwrap_or_default();
        return Ok(Output {
            text: plain(markup::clean(line, LONGEST_TEXT)),
            ..Output::default()
        });
    }
    let json: Json = serde_json::from_str(text)?;
    let classes = match json.class {
        Classes::One(class) => vec![class],
        Classes::Many(classes) => classes,
    };
    let look = classes.iter().find_map(|class| match class.as_str() {
        "muted" | "disabled" => Some(Look::Muted),
        "accent" | "active" => Some(Look::Accent),
        "warning" => Some(Look::Warning),
        "urgent" | "critical" => Some(Look::Urgent),
        _ => None,
    });
    Ok(Output {
        text: markup::parse(&markup::clean(&json.text, LONGEST_TEXT)),
        tooltip: markup::parse(&markup::clean(&json.tooltip, LONGEST_TOOLTIP)),
        look: look.unwrap_or_default(),
    })
}

impl Module for Custom {
    fn view(&self, _: &WlOutput) -> Vec<Item> {
        if markup::plain(&self.output.text).trim().is_empty() {
            return Vec::new();
        }
        let clickable = !(self.config.on_click.is_empty() && self.config.on_right_click.is_empty());
        vec![Item {
            id: 0,
            text: self.output.text.clone(),
            look: self.output.look,
            clickable,
            ..Item::default()
        }]
    }

    fn tooltip(&self, _: u32) -> Option<Vec<Span>> {
        let tooltip = &self.output.tooltip;
        (!tooltip.is_empty()).then(|| tooltip.clone())
    }

    fn press(&mut self, _: u32, button: u32) {
        let command = match button {
            BTN_LEFT => &self.config.on_click,
            BTN_RIGHT => &self.config.on_right_click,
            _ => return,
        };
        let messages = self.messages.clone();
        process::run_then(command, move || {
            // Fails when the program is ending.
            let _ = messages.send(Message::Clicked);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_plain_text() {
        let output = parse(" a <b>\nsecond\n", false).unwrap();
        assert_eq!(output.text, plain("a <b>"));
        assert!(output.tooltip.is_empty());
        assert_eq!(markup::plain(&parse("", false).unwrap().text), "");
    }

    #[test]
    fn reads_json() {
        let text = r#"{"text": "1 &amp; 2", "tooltip": "<b>x</b>\ny", "class": "critical"}"#;
        let output = parse(text, true).unwrap();
        assert_eq!(markup::plain(&output.text), "1 & 2");
        assert_eq!(markup::plain(&output.tooltip), "x\ny");
        assert!(output.tooltip[0].bold);
        assert_eq!(output.look, Look::Urgent);

        let text = r#"{"text": "a", "class": ["x", "muted"], "alt": 3}"#;
        assert_eq!(parse(text, true).unwrap().look, Look::Muted);
        assert_eq!(parse("{}", true).unwrap(), Output::default());
        assert!(parse("oops", true).is_err());
    }
}
