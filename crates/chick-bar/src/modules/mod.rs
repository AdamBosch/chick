//! What a module is, and how it hears about changes.

mod audio;
mod battery;
mod bluetooth;
mod clock;
mod custom;
mod language;
mod media;
mod network;
mod tray;
pub mod workspaces;

use std::any::Any;
use std::io;
use std::marker::PhantomData;
use std::os::fd::AsFd;
use std::rc::Rc;
use std::sync::Arc;

use chick_common::timer::WallTimer;
use chick_ui::calloop::channel::{Event, Sender, channel};
use chick_ui::calloop::generic::Generic;
use chick_ui::calloop::{EventSource, Interest, LoopHandle, Mode, PostAction};
use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::icon::Picture;
use chick_ui::{Span, State, Ui};

use crate::bus::Worker;
use crate::config::Config;
use crate::dbusmenu::Entry;
use crate::{Bar, menu};

/// A part of the bar.
///
/// Its methods run on the thread that draws, so they must not wait for
/// anything. Slow work goes to a thread that reports through [`Slot`].
pub trait Module: Any {
    /// What to show on an output. Nothing hides the module.
    fn view(&self, output: &WlOutput) -> Vec<Item>;

    /// Shown while the pointer rests on an item.
    fn tooltip(&self, _item: u32) -> Option<Vec<Span>> {
        None
    }

    fn press(&mut self, _item: u32, _button: u32) {}

    /// Positive steps are down.
    fn scroll(&mut self, _item: u32, _steps: i32) {}

    /// The menu to show, and the item it belongs to.
    fn menu(&self) -> Option<(u32, &[Entry])> {
        None
    }

    fn menu_event(&mut self, _event: menu::Event) {}
}

/// Something in a module that can be clicked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    /// Chosen by the module, to know it again.
    pub id: u32,
    /// Before the text.
    pub icon: Option<Icon>,
    pub text: Vec<Span>,
    pub look: Look,
    pub clickable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Icon {
    pub picture: Arc<Picture>,
    /// Of the square it is fitted into, in logical pixels.
    pub size: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Look {
    #[default]
    Normal,
    Muted,
    Accent,
    /// The one of several that is in use.
    Selected,
    Warning,
    Urgent,
}

impl Item {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: plain(text),
            ..Self::default()
        }
    }

    pub fn look(self, look: Look) -> Self {
        Self { look, ..self }
    }

    pub fn clickable(self, clickable: bool) -> Self {
        Self { clickable, ..self }
    }
}

pub fn plain(text: impl Into<String>) -> Vec<Span> {
    vec![Span {
        text: text.into(),
        ..Span::default()
    }]
}

/// The place of a module in the bar, for sending it events.
pub struct Slot<M> {
    index: usize,
    events: LoopHandle<'static, State<Bar>>,
    /// For the modules that follow a D-Bus service.
    pub bus: Rc<Worker>,
    module: PhantomData<fn(M)>,
}

impl<M: Module> Slot<M> {
    /// Calls `apply` for what is sent, also from other threads.
    pub fn receive<T: 'static>(
        &self,
        mut apply: impl FnMut(&mut M, T) + 'static,
    ) -> io::Result<Sender<T>> {
        let (sender, receiver) = channel();
        let index = self.index;
        self.insert(receiver, move |event, _, state| {
            if let Event::Msg(value) = event {
                let apply = |module: &mut M| apply(module, value);
                state.app.update(&mut state.ui, index, apply);
            }
        })?;
        Ok(sender)
    }

    /// Calls `apply` when the timer goes off, or when the clock was changed.
    pub fn timer(&self, apply: impl Fn(&mut M) + 'static) -> io::Result<Rc<WallTimer>> {
        let timer = Rc::new(WallTimer::new()?);
        self.readable(timer.clone(), move |module, timer| {
            timer.clear()?;
            apply(module);
            Ok(())
        })?;
        Ok(timer)
    }

    /// Calls `apply` when there is something to read. An error ends that.
    pub fn readable<F: AsFd + 'static>(
        &self,
        file: F,
        apply: impl Fn(&mut M, &F) -> io::Result<()> + 'static,
    ) -> io::Result<()> {
        let index = self.index;
        let source = Generic::new(file, Interest::READ, Mode::Level);
        self.insert(source, move |_, file, state| {
            let mut result = Ok(());
            state.app.update(&mut state.ui, index, |module: &mut M| {
                result = apply(module, file);
            });
            // Not returned, because that would end the program.
            Ok(match result {
                Ok(()) => PostAction::Continue,
                Err(error) => {
                    tracing::error!("a module stands still: {error}");
                    PostAction::Remove
                }
            })
        })
    }

    fn insert<S: EventSource + 'static>(
        &self,
        source: S,
        callback: impl FnMut(S::Event, &mut S::Metadata, &mut State<Bar>) -> S::Ret + 'static,
    ) -> io::Result<()> {
        let inserted = self.events.insert_source(source, callback);
        inserted
            .map(drop)
            .map_err(|error| io::Error::other(error.error.to_string()))
    }
}

/// Starts a module. `name` is one that [`Config::check`] accepts.
pub fn start(
    name: &str,
    index: usize,
    config: &Config,
    ui: &Ui<Bar>,
    bus: &Rc<Worker>,
) -> io::Result<Box<dyn Module>> {
    fn slot<M>(index: usize, ui: &Ui<Bar>, bus: &Rc<Worker>) -> Slot<M> {
        Slot {
            index,
            events: ui.loop_handle().clone(),
            bus: bus.clone(),
            module: PhantomData,
        }
    }
    let custom = |config: &crate::config::Custom| -> io::Result<Box<dyn Module>> {
        let module = custom::Custom::start(slot(index, ui, bus), config.clone())?;
        Ok(Box::new(module))
    };
    Ok(match name {
        "workspaces" => Box::new(workspaces::Workspaces::start(ui)?),
        "clock" => Box::new(clock::Clock::start(slot(index, ui, bus), &config.clock)?),
        "battery" => Box::new(battery::Battery::start(
            slot(index, ui, bus),
            &config.battery,
        )?),
        "language" => Box::new(language::Language::start(
            slot(index, ui, bus),
            &config.language,
        )?),
        "volume" => {
            let (slot, kind) = (slot(index, ui, bus), audio::Kind::Output);
            Box::new(audio::Audio::start(slot, kind, &config.volume)?)
        }
        "microphone" => {
            let (slot, kind) = (slot(index, ui, bus), audio::Kind::Input);
            Box::new(audio::Audio::start(slot, kind, &config.microphone)?)
        }
        "network" => Box::new(network::Network::start(
            slot(index, ui, bus),
            &config.network,
        )?),
        "bluetooth" => {
            let slot = slot(index, ui, bus);
            Box::new(bluetooth::Bluetooth::start(slot, &config.bluetooth)?)
        }
        "media" => Box::new(media::Media::start(slot(index, ui, bus), &config.media)?),
        "tray" => Box::new(tray::Tray::start(slot(index, ui, bus), &config.tray)?),
        "power" => custom(&config.power)?,
        _ => {
            let table = name
                .strip_prefix("custom/")
                .and_then(|n| config.custom.get(n));
            custom(table.ok_or_else(|| io::Error::other("there is no such module"))?)?
        }
    })
}
