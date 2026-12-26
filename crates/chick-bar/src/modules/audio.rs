//! The volume of the default output or input, through the PulseAudio
//! interface, which PipeWire offers too.

use std::cell::{Cell, RefCell};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::Duration;

use chick_ui::calloop::channel::Sender;
use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::{BTN_LEFT, Span, markup};
use libpulse_binding::callbacks::ListResult;
use libpulse_binding::context::subscribe::InterestMaskSet;
use libpulse_binding::context::{Context, FlagSet, State};
use libpulse_binding::mainloop::api::Mainloop as _;
use libpulse_binding::mainloop::events::io::FlagSet as IoFlags;
use libpulse_binding::mainloop::standard::{IterateResult, Mainloop};
use libpulse_binding::volume::{ChannelVolumes, Volume};

use super::{Item, Look, Module, Slot, plain};
use crate::config;

/// Between two attempts to reach the sound server.
const RETRY: Duration = Duration::from_secs(5);
const LONGEST_NAME: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Output,
    Input,
}

pub struct Audio {
    kind: Kind,
    step: i8,
    level: Option<Level>,
    // Before `wake`, so that the thread finds it closed when it wakes up.
    commands: std::sync::mpsc::Sender<Command>,
    wake: UnixStream,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Level {
    device: String,
    percent: u32,
    muted: bool,
    headphones: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    ToggleMute,
    /// In percent.
    Change(i32),
}

impl Audio {
    pub fn start(slot: Slot<Self>, kind: Kind, config: &config::Volume) -> io::Result<Self> {
        let levels = slot.receive(|audio: &mut Self, level| audio.level = level)?;
        let (commands, receiver) = channel();
        let (wake, woken) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        let run = move || {
            let mut thread = Thread {
                kind,
                levels,
                commands: receiver,
                woken,
            };
            while thread.connect() == End::Lost {
                // The sound server may not be there yet, or restart.
                let _ = thread.levels.send(None);
                if thread.commands.recv_timeout(RETRY) == Err(RecvTimeoutError::Disconnected) {
                    return;
                }
            }
        };
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(run)?;
        Ok(Self {
            kind,
            step: config.step,
            level: None,
            commands,
            wake,
        })
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_ok() {
            // If the pipe is full, the thread has enough to wake up for.
            let _ = (&self.wake).write(&[0]);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum End {
    /// The bar does not need it any more.
    Stopped,
    Lost,
}

/// What the thread that talks to the sound server has.
struct Thread {
    kind: Kind,
    levels: Sender<Option<Level>>,
    commands: Receiver<Command>,
    woken: UnixStream,
}

/// The default device, as the sound server told.
#[derive(Clone)]
struct Device {
    name: String,
    volumes: ChannelVolumes,
    level: Level,
}

/// What the callbacks found out.
#[derive(Default)]
struct News {
    /// Something changed, so everything has to be asked for again.
    changed: Cell<bool>,
    /// The name of the default device.
    name: RefCell<Option<String>>,
    /// The inner one is `None` if there is no such device.
    device: RefCell<Option<Option<Device>>>,
}

impl Thread {
    /// Runs until there is no connection any more.
    fn connect(&mut self) -> End {
        let Some(mut mainloop) = Mainloop::new() else {
            return End::Lost;
        };
        let Some(mut context) = Context::new(&mainloop, "chick-bar") else {
            return End::Lost;
        };
        if context.connect(None, FlagSet::NOAUTOSPAWN, None).is_err() {
            return End::Lost;
        }
        let Ok(woken) = self.woken.try_clone() else {
            return End::Lost;
        };
        // Being woken up is all that is needed.
        let file = woken.as_raw_fd();
        let on_wake = Box::new(move |_, _, _| while let Ok(1..) = (&woken).read(&mut [0; 64]) {});
        let _wake = mainloop.new_io_event(file, IoFlags::INPUT, on_wake);

        let news = Rc::new(News::default());
        let mut subscribed = false;
        let mut device = None;
        loop {
            match mainloop.iterate(true) {
                IterateResult::Success(_) => {}
                IterateResult::Quit(_) | IterateResult::Err(_) => return End::Lost,
            }
            let ready = match context.get_state() {
                State::Ready => true,
                State::Failed | State::Terminated => return End::Lost,
                _ => false,
            };
            loop {
                match self.commands.try_recv() {
                    Ok(command) => {
                        if let Some(device) = device.as_mut().filter(|_| ready) {
                            self.apply(&context, device, command);
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return End::Stopped,
                }
            }
            if !ready {
                continue;
            }
            if !subscribed {
                subscribed = true;
                self.subscribe(&mut context, &news);
            }
            if news.changed.take() {
                self.ask_name(&context, &news);
            }
            if let Some(name) = news.name.take() {
                self.ask_device(&context, &news, &name);
            }
            if let Some(found) = news.device.take() {
                device = found;
                let level = device.as_ref().map(|device| device.level.clone());
                if self.levels.send(level).is_err() {
                    return End::Stopped;
                }
            }
        }
    }

    fn subscribe(&self, context: &mut Context, news: &Rc<News>) {
        let shared = news.clone();
        let on_change = move |_, _, _| shared.changed.set(true);
        context.set_subscribe_callback(Some(Box::new(on_change)));
        let devices = match self.kind {
            Kind::Output => InterestMaskSet::SINK,
            Kind::Input => InterestMaskSet::SOURCE,
        };
        context.subscribe(devices | InterestMaskSet::SERVER, |_| {});
        news.changed.set(true);
    }

    fn ask_name(&self, context: &Context, news: &Rc<News>) {
        let (kind, news) = (self.kind, news.clone());
        context.introspect().get_server_info(move |server| {
            let name = match kind {
                Kind::Output => &server.default_sink_name,
                Kind::Input => &server.default_source_name,
            };
            match name {
                Some(name) => *news.name.borrow_mut() = Some(name.to_string()),
                None => *news.device.borrow_mut() = Some(None),
            }
        });
    }

    fn ask_device(&self, context: &Context, news: &Rc<News>, name: &str) {
        let news = news.clone();
        // Sinks and sources have the same fields, but not the same type.
        macro_rules! receive {
            () => {
                move |result| match result {
                    ListResult::Item(info) => {
                        let port = info.active_port.as_ref().and_then(|port| port.name.clone());
                        let form = info.proplist.get_str("device.form_factor");
                        let device = Device {
                            name: info.name.as_deref().unwrap_or_default().into(),
                            volumes: info.volume,
                            level: Level {
                                device: markup::clean(
                                    info.description.as_deref().unwrap_or_default(),
                                    LONGEST_NAME,
                                ),
                                percent: percent(&info.volume),
                                muted: info.mute,
                                headphones: is_headphones(port.as_deref(), form.as_deref()),
                            },
                        };
                        *news.device.borrow_mut() = Some(Some(device));
                    }
                    ListResult::End => {}
                    ListResult::Error => *news.device.borrow_mut() = Some(None),
                }
            };
        }
        let introspector = context.introspect();
        match self.kind {
            Kind::Output => drop(introspector.get_sink_info_by_name(name, receive!())),
            Kind::Input => drop(introspector.get_source_info_by_name(name, receive!())),
        }
    }

    /// The sound server then reports the change like any other.
    fn apply(&self, context: &Context, device: &mut Device, command: Command) {
        let mut introspector = context.introspect();
        let name = &device.name;
        match command {
            Command::ToggleMute => {
                device.level.muted = !device.level.muted;
                let muted = device.level.muted;
                match self.kind {
                    Kind::Output => drop(introspector.set_sink_mute_by_name(name, muted, None)),
                    Kind::Input => drop(introspector.set_source_mute_by_name(name, muted, None)),
                }
            }
            Command::Change(by) => {
                // Remembered, so that quick steps add up.
                change(&mut device.volumes, by);
                let volumes = &device.volumes;
                match self.kind {
                    Kind::Output => {
                        drop(introspector.set_sink_volume_by_name(name, volumes, None));
                    }
                    Kind::Input => {
                        drop(introspector.set_source_volume_by_name(name, volumes, None));
                    }
                }
            }
        }
    }
}

fn percent(volumes: &ChannelVolumes) -> u32 {
    let (volume, full) = (u64::from(volumes.max().0), u64::from(Volume::NORMAL.0));
    u32::try_from((volume * 100 + full / 2) / full).unwrap_or(u32::MAX)
}

/// Keeps the balance between the channels. Does not go above 100%, but leaves
/// a volume alone that is there already.
fn change(volumes: &mut ChannelVolumes, by: i32) {
    let amount = u64::from(Volume::NORMAL.0) * u64::from(by.unsigned_abs()) / 100;
    let amount = Volume(u32::try_from(amount).unwrap_or(Volume::NORMAL.0));
    if by < 0 {
        volumes.decrease(amount);
    } else if volumes.max() < Volume::NORMAL {
        volumes.inc_clamp(amount, Volume::NORMAL);
    }
}

fn is_headphones(port: Option<&str>, form: Option<&str>) -> bool {
    let is = |text: &str| {
        let text = text.to_ascii_lowercase();
        text.contains("headphone") || text.contains("headset")
    };
    port.is_some_and(is) || form.is_some_and(is)
}

impl Module for Audio {
    fn view(&self, _: &WlOutput) -> Vec<Item> {
        let show = |level: &Level| {
            let look = if level.muted {
                Look::Accent
            } else {
                Look::Normal
            };
            Item::new(show(self.kind, level)).look(look).clickable(true)
        };
        self.level.iter().map(show).collect()
    }

    fn tooltip(&self, _: u32) -> Option<Vec<Span>> {
        let level = self.level.as_ref()?;
        let muted = if level.muted { ", muted" } else { "" };
        Some(plain(format!(
            "{}\n{}%{muted}",
            level.device, level.percent
        )))
    }

    fn press(&mut self, _: u32, button: u32) {
        if button == BTN_LEFT {
            self.send(Command::ToggleMute);
        }
    }

    fn scroll(&mut self, _: u32, steps: i32) {
        let by = steps.saturating_mul(-i32::from(self.step));
        self.send(Command::Change(by.clamp(-100, 100)));
    }
}

fn show(kind: Kind, level: &Level) -> String {
    let icon = match (kind, level.muted) {
        (Kind::Input, true) => return "\u{f131}".into(),
        (Kind::Input, false) => '\u{f130}',
        (Kind::Output, true) => return "󰝟".into(),
        (Kind::Output, false) if level.headphones => '󰋋',
        (Kind::Output, false) => match level.percent {
            0..=33 => '󰕿',
            34..=66 => '󰖀',
            _ => '󰕾',
        },
    };
    format!("{}% {icon}", level.percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volumes(percent: u32) -> ChannelVolumes {
        let mut volumes = ChannelVolumes::default();
        volumes.set(2, Volume(Volume::NORMAL.0 * percent / 100));
        volumes
    }

    #[test]
    fn changes_the_volume_within_limits() {
        let after = |start, by| {
            let mut volumes = volumes(start);
            change(&mut volumes, by);
            percent(&volumes)
        };
        assert_eq!(after(50, 5), 55);
        assert_eq!(after(50, -5), 45);
        assert_eq!(after(98, 5), 100);
        assert_eq!(after(3, -5), 0);
        assert_eq!(after(120, 5), 120);
        assert_eq!(after(120, -5), 115);
    }

    #[test]
    fn shows_the_volume() {
        let mut level = Level {
            device: "x".into(),
            percent: 13,
            muted: false,
            headphones: is_headphones(Some("analog-output-headphones"), None),
        };
        assert_eq!(show(Kind::Output, &level), "13% 󰋋");
        assert_eq!(show(Kind::Input, &level), "13% \u{f130}");
        level.headphones = is_headphones(Some("speaker"), Some("internal"));
        assert_eq!(show(Kind::Output, &level), "13% 󰕿");
        level.muted = true;
        assert_eq!(show(Kind::Output, &level), "󰝟");
    }
}
