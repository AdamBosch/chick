//! Shares an output or a window: takes pictures whenever something changed, and
//! passes them on through PipeWire.
//!
//! Each one has a thread with its own connections, so a problem with one does not
//! touch the others, and everything is gone when it ends.

mod format;
mod memory;
mod stream;

use std::error::Error;
use std::io;
use std::time::{Duration, Instant};

use chick_ui::capture::{Region, area};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::foreign_toplevel_list::{
    ForeignToplevelList, ForeignToplevelListHandler,
};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::channel::{self, Channel, Sender};
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{
    EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken,
};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::{GlobalList, registry_queue_init};
use smithay_client_toolkit::reexports::client::protocol::wl_buffer::WlBuffer;
use smithay_client_toolkit::reexports::client::protocol::wl_output::{Transform, WlOutput};
use smithay_client_toolkit::reexports::client::protocol::wl_shm_pool::WlShmPool;
use smithay_client_toolkit::reexports::client::{Connection, Proxy, QueueHandle, WEnum};
use smithay_client_toolkit::reexports::protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use smithay_client_toolkit::reexports::protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use smithay_client_toolkit::reexports::protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use smithay_client_toolkit::reexports::protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1;
use smithay_client_toolkit::reexports::protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};

use crate::options::Source;
use format::{Constraints, Format};
use memory::{Allocator, Gpu};
use stream::{Event, Info, Slot, Stream};

/// How long the compositor and PipeWire may take to get started.
const PATIENCE: Duration = Duration::from_secs(10);

/// How often to look for a free buffer, at first and at most.
const RETRY: (Duration, Duration) = (Duration::from_millis(10), Duration::from_secs(1));

/// When to run PipeWire again after a picture that no other one follows. Whoever has
/// just started to watch, or is slow, may have missed its turn, and nothing else
/// would give it another one while the screen stands still.
const REMINDERS: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(200),
    Duration::from_secs(1),
];

/// For windows, which can be on any output.
const USUAL_RATE: u32 = 60;

/// A stream that others can watch now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Started {
    /// The PipeWire node.
    pub node: u32,
    pub serial: Option<u64>,
    /// Where the output is. `None` for windows.
    pub area: Option<Region>,
}

/// Dropping it ends the stream.
pub struct Cast {
    _stop: Sender<()>,
}

/// Starts to share something. `started` is called once, and `ended` when it is
/// over for any reason, also if it did not start.
pub fn start(
    source: Source,
    pointer: bool,
    started: impl FnOnce(Result<Started, String>) + Send + 'static,
    ended: impl FnOnce() + Send + 'static,
) -> io::Result<Cast> {
    let (stop, stopped) = channel::channel();
    std::thread::Builder::new()
        .name("cast".into())
        .spawn(move || {
            let mut started = Some(started);
            let result = run(source, pointer, stopped, |result| {
                if let Some(started) = started.take() {
                    started(Ok(result));
                }
            });
            match (result, started) {
                (Ok(()), None) => tracing::info!("sharing ended"),
                (Ok(()), Some(started)) => started(Err("it was cancelled".into())),
                (Err(error), None) => tracing::warn!("sharing ended: {error}"),
                (Err(error), Some(started)) => started(Err(error.to_string())),
            }
            ended();
        })?;
    Ok(Cast { _stop: stop })
}

fn run(
    source: Source,
    pointer: bool,
    stopped: Channel<()>,
    mut started: impl FnMut(Started),
) -> Result<(), Box<dyn Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<Caster>(&connection)?;
    let mut events = EventLoop::<Caster>::try_new()?;
    let handle = queue.handle();
    let mut caster = Caster {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &handle),
        windows: ForeignToplevelList::new(&globals, &handle),
        shm: Shm::bind(&globals, &handle)?,
        globals,
        queue: handle,
        events: events.handle(),
        source,
        pointer,
        area: None,
        rate: USUAL_RATE,
        session: None,
        pending: Constraints::default(),
        constraints: None,
        fresh: true,
        stream: None,
        streaming: false,
        frame: None,
        spare: None,
        timer: None,
        reminder: None,
        next: Instant::now(),
        starved: 0,
        pictures: 0,
        ready: false,
        end: None,
    };
    // The outputs and windows come in answer to the requests above.
    queue.roundtrip(&mut caster)?;
    queue.roundtrip(&mut caster)?;
    caster.open_session()?;

    let handle = events.handle();
    WaylandSource::new(connection, queue)
        .insert(handle.clone())
        .map_err(|error| error.error)?;
    handle
        .insert_source(stopped, |_, (), caster| caster.finish(Ok(())))
        .map_err(|error| error.error)?;
    let patience = handle
        .insert_source(Timer::from_duration(PATIENCE), |_, (), caster| {
            caster.finish(Err("the compositor or PipeWire does not answer".into()));
            TimeoutAction::Drop
        })
        .map_err(|error| error.error)?;

    let mut waiting = Some(patience);
    loop {
        if let Some(end) = caster.end.take() {
            return end.map_err(Into::into);
        }
        if caster.ready
            && let Some(stream) = &caster.stream
            && let Some(patience) = waiting.take()
        {
            handle.remove(patience);
            let (node, serial) = stream.node();
            tracing::info!("sharing {:?} as node {node}", caster.source);
            started(Started {
                node,
                serial,
                area: caster.area,
            });
        }
        events.dispatch(None, &mut caster)?;
    }
}

struct Caster {
    registry: RegistryState,
    outputs: OutputState,
    windows: ForeignToplevelList,
    shm: Shm,
    globals: GlobalList,
    queue: QueueHandle<Self>,
    events: LoopHandle<'static, Self>,

    source: Source,
    pointer: bool,
    area: Option<Region>,
    /// Pictures per second.
    rate: u32,

    session: Option<ExtImageCopyCaptureSessionV1>,
    /// Not complete yet.
    pending: Constraints,
    constraints: Option<Constraints>,
    /// The session was not asked for a picture yet, so the next one comes at once.
    /// Later ones wait until something changes.
    fresh: bool,

    stream: Option<Stream>,
    /// Somebody watches.
    streaming: bool,
    /// The picture that the compositor works on.
    frame: Option<Frame>,
    /// A buffer that was taken, but is still empty.
    spare: Option<Slot>,

    /// The timer for the next picture, and when it is due.
    timer: Option<(RegistrationToken, Instant)>,
    /// The timer for the next of [`REMINDERS`].
    reminder: Option<RegistrationToken>,
    /// When the next picture may be taken.
    next: Instant,
    /// How often in a row there was no free buffer.
    starved: u32,
    pictures: u64,
    /// The stream can be watched.
    ready: bool,
    end: Option<Result<(), String>>,
}

struct Frame {
    object: ExtImageCopyCaptureFrameV1,
    slot: Slot,
    transform: Transform,
    /// In nanoseconds.
    time: i64,
}

impl Drop for Frame {
    fn drop(&mut self) {
        self.object.destroy();
    }
}

impl Caster {
    /// The first reason counts.
    fn finish(&mut self, end: Result<(), String>) {
        self.end.get_or_insert(end);
    }

    /// Finds the source, and starts to capture it.
    fn open_session(&mut self) -> Result<(), String> {
        let missing = "the compositor does not support capturing this";
        let queue = &self.queue;
        let source: ExtImageCaptureSourceV1 = match &self.source {
            Source::Output { name, description } => {
                let mut outputs = self.outputs.outputs();
                let (output, info) = outputs
                    .find_map(|output| {
                        let info = self.outputs.info(&output)?;
                        let same = info.name.as_ref() == Some(name)
                            && info
                                .description
                                .as_ref()
                                .is_none_or(|own| own == description);
                        same.then_some((output, info))
                    })
                    .ok_or("the output is gone")?;
                self.area = area(&info);
                let mode = info.modes.iter().find(|mode| mode.current);
                // In thousandths. Nested compositors may not know it.
                let rate = mode.and_then(|mode| u32::try_from(mode.refresh_rate).ok());
                let rate = rate
                    .map(|rate| rate.div_ceil(1000))
                    .filter(|&rate| rate > 0);
                self.rate = rate.unwrap_or(USUAL_RATE);
                let manager: ExtOutputImageCaptureSourceManagerV1 =
                    (self.globals.bind(queue, 1..=1, NoEvents)).map_err(|_| missing)?;
                let source = manager.create_source(&output, queue, NoEvents);
                manager.destroy();
                source
            }
            Source::Window { identifier, .. } => {
                let window = self.window(identifier).ok_or("the window is gone")?;
                let manager: ExtForeignToplevelImageCaptureSourceManagerV1 =
                    (self.globals.bind(queue, 1..=1, NoEvents)).map_err(|_| missing)?;
                let source = manager.create_source(&window, queue, NoEvents);
                manager.destroy();
                source
            }
        };
        let manager: ExtImageCopyCaptureManagerV1 =
            (self.globals.bind(queue, 1..=1, NoEvents)).map_err(|_| missing)?;
        let options = if self.pointer {
            Options::PaintCursors
        } else {
            Options::empty()
        };
        self.close_session();
        self.session = Some(manager.create_session(&source, options, &self.queue, Session));
        source.destroy();
        manager.destroy();
        Ok(())
    }

    fn close_session(&mut self) {
        self.drop_frame();
        if let Some(session) = self.session.take() {
            session.destroy();
        }
        self.pending = Constraints::default();
        self.constraints = None;
        self.fresh = true;
    }

    /// Gives up on a picture. Its buffer can be used for the next one.
    fn drop_frame(&mut self) {
        if let Some(frame) = self.frame.take() {
            self.spare = Some(frame.slot);
        }
    }

    fn window(&self, identifier: &str) -> Option<ExtForeignToplevelHandleV1> {
        let mut windows = self.windows.toplevels().iter();
        let window = windows.find(|window| {
            let info = self.windows.info(window);
            info.is_some_and(|info| info.identifier == identifier)
        });
        window.cloned()
    }

    /// The compositor said what buffers it wants.
    fn constraints_changed(&mut self) -> Result<(), Box<dyn Error>> {
        let mut constraints = std::mem::take(&mut self.pending);
        constraints.tidy(self.source.kind() == crate::options::WINDOW);
        if constraints.shm.is_empty() && constraints.gpu.is_empty() {
            return Err("the compositor offers no format that is known here".into());
        }
        if constraints.size.0 == 0 || constraints.size.1 == 0 {
            // A window may get its size later.
            return Ok(());
        }
        self.constraints = Some(constraints.clone());
        match &self.stream {
            Some(stream) if !stream.has(&constraints) => {
                tracing::debug!("the source changed: {constraints:?}");
                stream.set_constraints(constraints)?;
            }
            // Another session for the same source.
            Some(_) => self.schedule(),
            None => self.open_stream(constraints)?,
        }
        Ok(())
    }

    fn open_stream(&mut self, constraints: Constraints) -> Result<(), Box<dyn Error>> {
        let gpu = constraints.device.and_then(|device| {
            let gpu = Gpu::open(device);
            gpu.map_err(|error| tracing::info!("cannot use the GPU: {error}"))
                .ok()
        });
        let allocator = Allocator {
            shm: self.shm.wl_shm().clone(),
            dmabuf: self.globals.bind(&self.queue, 3..=4, NoEvents).ok(),
            gpu,
            queue: self.queue.clone(),
        };
        let stream = Stream::new(allocator, constraints, self.rate)
            .map_err(|error| format!("cannot use PipeWire: {error}"))?;
        let wakeup = Generic::new(stream.wakeup(), Interest::READ, Mode::Level);
        self.events
            .insert_source(wakeup, |_, _, caster| {
                caster.dispatch_stream();
                Ok(PostAction::Continue)
            })
            .map_err(|error| error.error)?;
        self.stream = Some(stream);
        self.dispatch_stream();
        Ok(())
    }

    fn dispatch_stream(&mut self) {
        if let Some(stream) = &self.stream {
            stream.dispatch();
        }
        while let Some(event) = self.stream.as_ref().and_then(Stream::next_event) {
            tracing::trace!("{event:?}");
            match event {
                Event::Paused => {
                    self.ready = true;
                    self.streaming = false;
                    self.unschedule();
                    self.forget_reminders();
                    // Nobody looks, so the compositor need not work.
                    self.drop_frame();
                }
                Event::Streaming => {
                    self.streaming = true;
                    // Whoever watches now has seen nothing, but the old session only
                    // tells what changes from now on.
                    if !self.fresh
                        && let Err(message) = self.open_session()
                    {
                        self.finish(Err(message));
                    }
                    self.schedule();
                }
                Event::Removed(slot) => {
                    if self.frame.as_ref().is_some_and(|frame| frame.slot == slot) {
                        self.frame = None;
                    }
                    if self.spare == Some(slot) {
                        self.spare = None;
                    }
                }
                Event::Failed(message) => self.finish(Err(message)),
            }
        }
    }

    fn unschedule(&mut self) {
        if let Some((timer, _)) = self.timer.take() {
            self.events.remove(timer);
        }
    }

    fn forget_reminders(&mut self) {
        if let Some(timer) = self.reminder.take() {
            self.events.remove(timer);
        }
    }

    /// Starts [`REMINDERS`] from the beginning.
    fn remind(&mut self) {
        self.forget_reminders();
        let mut delays = REMINDERS.into_iter();
        let Some(first) = delays.next() else {
            return;
        };
        let timer = Timer::from_duration(first);
        let result = self.events.insert_source(timer, move |_, (), caster| {
            if let Some(stream) = &caster.stream {
                stream.trigger();
            }
            match delays.next() {
                Some(delay) => TimeoutAction::ToDuration(delay),
                None => {
                    caster.reminder = None;
                    TimeoutAction::Drop
                }
            }
        });
        // Without it, a picture may be late, which is no reason to stop.
        self.reminder = result.ok();
    }

    /// Takes the next picture when its time has come.
    fn schedule(&mut self) {
        if self.timer.is_some_and(|(_, due)| due == self.next) {
            return;
        }
        self.unschedule();
        let timer = Timer::from_deadline(self.next);
        let result = self.events.insert_source(timer, |_, (), caster| {
            caster.timer = None;
            caster.take_picture();
            TimeoutAction::Drop
        });
        match result {
            Ok(timer) => self.timer = Some((timer, self.next)),
            Err(error) => self.finish(Err(format!("cannot set a timer: {error}"))),
        }
    }

    fn schedule_after(&mut self, delay: Duration) {
        self.next = Instant::now() + delay;
        self.schedule();
    }

    /// Asks the compositor for a picture, if everything is ready for it.
    fn take_picture(&mut self) {
        let (Some(stream), Some(session), Some(constraints)) =
            (&self.stream, &self.session, &self.constraints)
        else {
            return;
        };
        let Some(negotiated) = stream.negotiated() else {
            return;
        };
        if !self.streaming || self.frame.is_some() || negotiated.size != constraints.size {
            return;
        }
        let slot = self.spare.take().or_else(|| stream.take());
        let Some((slot, buffer)) = slot.and_then(|slot| Some((slot, stream.buffer(slot)?))) else {
            // The other program is slow, or has stopped reading.
            tracing::trace!("no free buffer");
            stream.trigger();
            let delay = RETRY.0 * 2u32.pow(self.starved.min(10));
            self.starved += 1;
            return self.schedule_after(delay.min(RETRY.1));
        };
        self.starved = 0;

        let object = session.create_frame(&self.queue, Picture);
        object.attach_buffer(&buffer);
        // The buffer had an older picture, so all of it is out of date.
        let (width, height) = (constraints.size.0 as i32, constraints.size.1 as i32);
        object.damage_buffer(0, 0, width, height);
        object.capture();
        // From now on, even if this one never arrives here.
        self.fresh = false;
        self.frame = Some(Frame {
            object,
            slot,
            transform: Transform::Normal,
            time: 0,
        });
        self.next = Instant::now() + pause(self.rate, negotiated.rate);
    }

    fn picture_ready(&mut self) {
        let (Some(frame), Some(stream)) = (self.frame.take(), &self.stream) else {
            return;
        };
        let info = Info {
            transform: frame.transform,
            time: frame.time,
            number: self.pictures,
        };
        self.pictures += 1;
        tracing::trace!("picture {}", self.pictures);
        stream.give(frame.slot, &info);
        self.remind();
        self.schedule();
    }

    fn picture_failed(&mut self, reason: FailureReason) {
        tracing::debug!("no picture: {reason:?}");
        self.drop_frame();
        match reason {
            FailureReason::Stopped => self.finish(Ok(())),
            // The new size is on its way, or already here.
            FailureReason::BufferConstraints => self.schedule_after(RETRY.0 * 5),
            // For example a window while the screen is locked.
            _ => self.schedule_after(RETRY.1),
        }
    }
}

/// How long to wait from one picture to the next. A little less than what was
/// agreed on, because otherwise one that is slightly early would be missed.
fn pause(own: u32, limit: Option<(u32, u32)>) -> Duration {
    let (count, seconds) = match limit {
        Some((count, seconds)) if count > 0 && seconds > 0 => (count, seconds),
        _ => (own.max(1), 1),
    };
    Duration::from_secs(seconds.into()) / count * 7 / 8
}

/// For things whose events do not matter.
struct NoEvents;
struct Session;
struct Picture;

macro_rules! ignore_events {
    ($($interface:ty)*) => {$(
        impl Dispatch2<$interface, Caster> for NoEvents {
            fn event(
                &self,
                _: &mut Caster,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                _: &Connection,
                _: &QueueHandle<Caster>,
            ) {
            }
        }
    )*};
}

ignore_events! {
    ExtImageCopyCaptureManagerV1
    ExtOutputImageCaptureSourceManagerV1
    ExtForeignToplevelImageCaptureSourceManagerV1
    ExtImageCaptureSourceV1
    WlBuffer
    WlShmPool
    ZwpLinuxDmabufV1
    ZwpLinuxBufferParamsV1
}

impl Dispatch2<ExtImageCopyCaptureSessionV1, Caster> for Session {
    fn event(
        &self,
        caster: &mut Caster,
        session: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &Connection,
        _: &QueueHandle<Caster>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        // Events of an earlier session may still arrive.
        if caster.session.as_ref() != Some(session) {
            return;
        }
        match event {
            Event::BufferSize { width, height } => caster.pending.size = (width, height),
            Event::ShmFormat {
                format: WEnum::Value(format),
            } => caster.pending.shm.extend(Format::from_shm(format)),
            Event::DmabufDevice { device } => {
                let device = device.try_into().map(u64::from_ne_bytes);
                caster.pending.device = device.ok();
            }
            Event::DmabufFormat { format, modifiers } => {
                if let Some(format) = Format::from_fourcc(format) {
                    let modifiers = modifiers.as_chunks::<8>().0.iter();
                    let modifiers = modifiers.map(|&modifier| u64::from_ne_bytes(modifier));
                    caster.pending.gpu.push((format, modifiers.collect()));
                }
            }
            Event::Done => {
                if let Err(error) = caster.constraints_changed() {
                    caster.finish(Err(error.to_string()));
                }
            }
            // The window was closed, or the output unplugged.
            Event::Stopped => caster.finish(Ok(())),
            _ => {}
        }
    }
}

impl Dispatch2<ExtImageCopyCaptureFrameV1, Caster> for Picture {
    fn event(
        &self,
        caster: &mut Caster,
        object: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &Connection,
        _: &QueueHandle<Caster>,
    ) {
        use ext_image_copy_capture_frame_v1::Event;
        let Some(frame) = caster.frame.as_mut().filter(|f| f.object == *object) else {
            return;
        };
        match event {
            Event::Transform { transform } => {
                frame.transform = transform.into_result().unwrap_or(Transform::Normal);
            }
            Event::PresentationTime {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                let time = u128::from(seconds) * 1_000_000_000 + u128::from(tv_nsec);
                frame.time = i64::try_from(time).unwrap_or(0);
            }
            Event::Ready => caster.picture_ready(),
            Event::Failed { reason } => {
                caster.picture_failed(reason.into_result().unwrap_or(FailureReason::Unknown));
            }
            _ => {}
        }
    }
}

impl ShmHandler for Caster {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl OutputHandler for Caster {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
}

impl ForeignToplevelListHandler for Caster {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelList {
        &mut self.windows
    }

    fn new_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: ExtForeignToplevelHandleV1,
    ) {
    }

    fn update_toplevel(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: ExtForeignToplevelHandleV1,
    ) {
    }

    fn toplevel_closed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: ExtForeignToplevelHandleV1,
    ) {
    }
}

impl ProvidesRegistryState for Caster {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers!(OutputState);
}

delegate_registry!(Caster);
delegate_dispatch2!(Caster);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_to_the_agreed_rate() {
        let at = |own, limit| pause(own, limit).as_micros();
        assert_eq!(at(60, None), 14583);
        assert_eq!(at(60, Some((30, 1))), 29166);
        assert_eq!(at(60, Some((30000, 1001))), 29195);
        assert_eq!(at(0, Some((0, 0))), 875_000);
    }
}
