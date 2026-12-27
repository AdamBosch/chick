//! The language of the keyboard, from `chick-wm`.

use std::io;
use std::os::fd::AsFd;

use chick_ipc::{Client, ClientError, Event, EventKind, Events, KeyboardLayout};
use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::{Span, markup};

use super::{Item, Module, Slot, plain};
use crate::config;

const LONGEST_NAME: usize = 30;

pub struct Language {
    config: config::Language,
    layout: Option<KeyboardLayout>,
    slot: Slot<Self>,
    /// `None` until there is a connection, and after it is lost.
    events: Option<Events>,
}

impl Language {
    pub fn start(slot: Slot<Self>, config: &config::Language) -> io::Result<Self> {
        let connected = slot.receive(Self::connected)?;
        // Connecting may block, but waiting for events does not. So the thread ends
        // here, and none is left behind when the bar starts over.
        let connect = move || {
            // Fails when the program is ending.
            let _ = connected.send(connect());
        };
        std::thread::Builder::new()
            .name("language".into())
            .spawn(connect)?;
        Ok(Self {
            config: config.clone(),
            layout: None,
            slot,
            events: None,
        })
    }

    fn connected(&mut self, result: Result<Events, ClientError>) {
        let started = match result {
            Ok(events) => self.follow(events),
            // Normal with other compositors.
            Err(ClientError::NotRunning) => return,
            Err(error) => Err(io::Error::other(error)),
        };
        if let Err(error) = started {
            tracing::error!("cannot show the keyboard language: {error}");
        }
    }

    fn follow(&mut self, events: Events) -> io::Result<()> {
        // A second descriptor of the same socket, because the loop keeps it.
        let socket = events.as_fd().try_clone_to_owned()?;
        self.events = Some(events);
        // The first event may have come together with the reply. Then the socket
        // is not readable for it.
        self.read()?;
        self.slot.readable(socket, |language, _| language.read())
    }

    /// Takes all events that are there.
    fn read(&mut self) -> io::Result<()> {
        let Some(events) = &mut self.events else {
            return Err(io::Error::other(ClientError::Closed));
        };
        loop {
            match events.poll() {
                Ok(Some(Event::KeyboardLayout(layout))) => self.layout = Some(layout),
                Ok(Some(_)) => {}
                Ok(None) => return Ok(()),
                Err(error) => {
                    // Rather nothing than something old.
                    self.layout = None;
                    self.events = None;
                    return Err(io::Error::other(error));
                }
            }
        }
    }
}

fn connect() -> Result<Events, ClientError> {
    Client::connect()?.subscribe(&[EventKind::KeyboardLayout])
}

impl Module for Language {
    fn view(&self, _: &WlOutput) -> Vec<Item> {
        let text = self.layout.as_ref().map(|l| show(l, &self.config));
        let text = text.filter(|text| !text.is_empty());
        text.map(Item::new).into_iter().collect()
    }

    fn tooltip(&self, _: u32) -> Option<Vec<Span>> {
        let name = markup::clean(&self.layout.as_ref()?.name, LONGEST_NAME);
        (!name.is_empty()).then(|| plain(name))
    }
}

/// The name from the config, or else the code, such as `SE`.
fn show(layout: &KeyboardLayout, config: &config::Language) -> String {
    let text = match config.names.get(&layout.code) {
        Some(name) => name.clone(),
        None if layout.code.is_empty() => layout.name.clone(),
        None => layout.code.to_uppercase(),
    };
    markup::clean(&text, LONGEST_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_code_or_the_name_from_the_config() {
        let config = config::Language {
            names: [("us".into(), "EN".into())].into(),
        };
        let show = |code: &str, name: &str| {
            let (code, name) = (code.into(), name.into());
            show(&KeyboardLayout { code, name }, &config)
        };
        assert_eq!(show("us", "English (US)"), "EN");
        assert_eq!(show("se", "Swedish"), "SE");
        assert_eq!(show("", "Swedish"), "Swedish");
        assert_eq!(show("", ""), "");
    }
}
