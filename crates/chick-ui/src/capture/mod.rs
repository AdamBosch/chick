//! Asks the compositor for pictures of outputs and windows, through
//! `ext-image-copy-capture-v1`.
//!
//! This has its own connection, needs no [`App`](crate::App), and waits for
//! answers.

mod compose;
mod picture;
mod png;
mod region;
mod rows;

use std::io;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::foreign_toplevel_list::{
    ForeignToplevelList, ForeignToplevelListHandler,
};
use smithay_client_toolkit::output::{OutputHandler, OutputInfo, OutputState};
use smithay_client_toolkit::reexports::client::backend::WaylandError;
use smithay_client_toolkit::reexports::client::globals::{
    GlobalError, GlobalList, registry_queue_init,
};
use smithay_client_toolkit::reexports::client::protocol::wl_buffer::WlBuffer;
use smithay_client_toolkit::reexports::client::protocol::wl_output::{Transform, WlOutput};
use smithay_client_toolkit::reexports::client::protocol::wl_shm::Format;
use smithay_client_toolkit::reexports::client::{
    ConnectError, Connection, DispatchError, EventQueue, Proxy, QueueHandle, WEnum,
};
use smithay_client_toolkit::reexports::protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use smithay_client_toolkit::reexports::protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1;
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
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shm::raw::RawPool;
use smithay_client_toolkit::shm::{CreatePoolError, Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};

pub use compose::{Shot, compose};
pub use picture::Picture;
use picture::{ReadPixels, choose_format, reader};
pub use region::Region;

/// How long the compositor may take. An output that is off, for example, may
/// never have a frame.
const PATIENCE: Duration = Duration::from_secs(5);

/// How often to try again if a source changes its size meanwhile.
const ATTEMPTS: usize = 5;

/// The message is meant for the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot connect to a Wayland compositor: {0}")]
    Connect(#[from] ConnectError),
    #[error("cannot list what the compositor supports: {0}")]
    Globals(#[from] GlobalError),
    #[error("the compositor does not support {0}")]
    Unsupported(&'static str),
    #[error("lost the connection to the compositor: {0}")]
    Connection(#[from] DispatchError),
    #[error("cannot share memory with the compositor: {0}")]
    Memory(#[from] CreatePoolError),
    #[error("cannot wait for the compositor: {0}")]
    Wait(#[from] io::Error),
    #[error("the compositor sent no picture. Is the screen off?")]
    Timeout,
    #[error("the compositor offers no pixel format that can be read here")]
    Format,
    #[error("a picture of {0}x{1} pixels is not possible")]
    Size(u32, u32),
    #[error("what was being captured is gone")]
    Gone,
    #[error("the compositor could not capture it")]
    Failed,
}

impl From<WaylandError> for Error {
    fn from(error: WaylandError) -> Self {
        Self::Connection(error.into())
    }
}

#[derive(Debug, Clone)]
pub struct Output {
    /// The connector, such as `eDP-1`.
    pub name: Option<String>,
    pub description: Option<String>,
    pub area: Region,
    output: WlOutput,
}

#[derive(Debug, Clone)]
pub struct Window {
    /// Stays the same while the window is open, also for other programs.
    pub identifier: String,
    pub app_id: String,
    pub title: String,
    handle: ExtForeignToplevelHandleV1,
}

/// Something to take a picture of.
#[derive(Clone, Copy)]
pub enum Source<'a> {
    Output(&'a Output),
    Window(&'a Window),
}

/// A connection to the compositor for taking pictures.
pub struct Capturer {
    queue: EventQueue<State>,
    globals: GlobalList,
    state: State,
}

impl Capturer {
    pub fn connect() -> Result<Self, Error> {
        let connection = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)?;
        let handle = queue.handle();
        let mut state = State {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &handle),
            windows: ForeignToplevelList::new(&globals, &handle),
            shm: Shm::bind(&globals, &handle).map_err(|_| Error::Unsupported("wl_shm"))?,
            captures: Vec::new(),
        };
        // The outputs and windows come in answer to the requests above.
        queue.roundtrip(&mut state)?;
        queue.roundtrip(&mut state)?;
        Ok(Self {
            queue,
            globals,
            state,
        })
    }

    /// From left to right.
    pub fn outputs(&self) -> Vec<Output> {
        let known = self.state.outputs.outputs();
        let mut outputs: Vec<Output> = known
            .filter_map(|output| {
                let info = self.state.outputs.info(&output)?;
                Some(Output {
                    area: area(&info)?,
                    name: info.name,
                    description: info.description,
                    output,
                })
            })
            .collect();
        outputs.sort_by_key(|output| (output.area.x, output.area.y));
        outputs
    }

    pub fn windows(&self) -> Result<Vec<Window>, Error> {
        let interface = ExtForeignToplevelListV1::interface().name;
        let supported = (self.globals.contents())
            .with_list(|globals| globals.iter().any(|global| global.interface == interface));
        if !supported {
            return Err(Error::Unsupported("ext-foreign-toplevel-list-v1"));
        }
        let handles = self.state.windows.toplevels().iter();
        let windows = handles.filter_map(|handle| {
            let info = self.state.windows.info(handle)?;
            Some(Window {
                identifier: info.identifier,
                app_id: info.app_id,
                title: info.title,
                handle: handle.clone(),
            })
        });
        Ok(windows.collect())
    }

    /// Takes a picture of each source, all at nearly the same moment.
    ///
    /// Pictures of outputs are opaque and turned upright.
    pub fn capture(
        &mut self,
        sources: &[Source],
        with_pointer: bool,
    ) -> Result<Vec<Picture>, Error> {
        self.state.captures.clear();
        let sessions = self.open_sessions(sources, with_pointer)?;
        let result = self.capture_sessions(sources, &sessions);
        for session in sessions {
            session.destroy();
        }
        self.queue.flush()?;
        result
    }

    fn open_sessions(
        &mut self,
        sources: &[Source],
        with_pointer: bool,
    ) -> Result<Vec<ExtImageCopyCaptureSessionV1>, Error> {
        let handle = self.queue.handle();
        let manager: ExtImageCopyCaptureManagerV1 = self
            .globals
            .bind(&handle, 1..=1, NoEvents)
            .map_err(|_| Error::Unsupported("ext-image-copy-capture-v1"))?;
        let options = if with_pointer {
            Options::PaintCursors
        } else {
            Options::empty()
        };

        let mut sessions = Vec::new();
        for (index, source) in sources.iter().enumerate() {
            let source = self.source(source, &handle)?;
            self.state.captures.push(Capture::default());
            sessions.push(manager.create_session(&source, options, &handle, Index(index)));
            // The session does not need it any more.
            source.destroy();
        }
        manager.destroy();
        Ok(sessions)
    }

    fn source(
        &self,
        source: &Source,
        handle: &QueueHandle<State>,
    ) -> Result<ExtImageCaptureSourceV1, Error> {
        let unsupported =
            |_| Error::Unsupported("capturing this through ext-image-capture-source-v1");
        match source {
            Source::Output(output) => {
                let manager: ExtOutputImageCaptureSourceManagerV1 =
                    (self.globals.bind(handle, 1..=1, NoEvents)).map_err(unsupported)?;
                let source = manager.create_source(&output.output, handle, NoEvents);
                manager.destroy();
                Ok(source)
            }
            Source::Window(window) => {
                let manager: ExtForeignToplevelImageCaptureSourceManagerV1 =
                    (self.globals.bind(handle, 1..=1, NoEvents)).map_err(unsupported)?;
                let source = manager.create_source(&window.handle, handle, NoEvents);
                manager.destroy();
                Ok(source)
            }
        }
    }

    fn capture_sessions(
        &mut self,
        sources: &[Source],
        sessions: &[ExtImageCopyCaptureSessionV1],
    ) -> Result<Vec<Picture>, Error> {
        let deadline = Instant::now() + PATIENCE;
        let mut pictures: Vec<Option<Picture>> = sources.iter().map(|_| None).collect();
        for _ in 0..ATTEMPTS {
            self.wait(deadline, |state| {
                let mut captures = state.captures.iter();
                captures.all(|capture| capture.stopped || capture.constraints.is_some())
            })?;

            let mut frames = Vec::new();
            for (index, session) in sessions.iter().enumerate() {
                if pictures[index].is_none() {
                    let is_window = matches!(sources[index], Source::Window(_));
                    frames.push((index, self.start_frame(index, session, is_window)?));
                }
            }
            let waited = self.wait(deadline, |state| {
                let mut captures = frames.iter().map(|(index, _)| &state.captures[*index]);
                captures.all(|capture| capture.stopped || capture.outcome.is_some())
            });
            for (index, frame) in frames {
                let outcome = self.state.captures[index].outcome.take();
                let picture = match &waited {
                    Ok(()) => frame.finish(outcome),
                    Err(_) => Ok(None),
                };
                pictures[index] = picture?;
            }
            waited?;
            if pictures.iter().all(Option::is_some) {
                return Ok(pictures.into_iter().flatten().collect());
            }
            // The new size may still be on the way.
            self.queue.roundtrip(&mut self.state)?;
        }
        Err(Error::Failed)
    }

    fn start_frame(
        &mut self,
        index: usize,
        session: &ExtImageCopyCaptureSessionV1,
        is_window: bool,
    ) -> Result<Frame, Error> {
        let capture = &mut self.state.captures[index];
        let constraints = match &capture.constraints {
            Some(constraints) if !capture.stopped => constraints,
            _ => return Err(Error::Gone),
        };
        capture.outcome = None;
        capture.transform = None;

        let (width, height) = constraints.size;
        let format = choose_format(&constraints.formats, is_window).ok_or(Error::Format)?;
        let read = reader(format).ok_or(Error::Format)?;
        // The protocol counts bytes in an i32.
        let bytes = u64::from(width) * u64::from(height) * 4;
        let bytes = i32::try_from(bytes).ok().filter(|&bytes| bytes > 0);
        let bytes = bytes.ok_or(Error::Size(width, height))?;

        let handle = self.queue.handle();
        let mut pool = RawPool::new(bytes as usize, &self.state.shm)?;
        // They fit, because their product does.
        let (columns, rows) = (width as i32, height as i32);
        let buffer = pool.create_buffer(0, columns, rows, columns * 4, format, NoEvents, &handle);
        let frame = session.create_frame(&handle, Index(index));
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, columns, rows);
        frame.capture();
        Ok(Frame {
            frame,
            buffer,
            pool,
            size: (width, height),
            read,
            opaque: !is_window,
        })
    }

    /// Handles events until something is the case.
    fn wait(&mut self, deadline: Instant, done: impl Fn(&State) -> bool) -> Result<(), Error> {
        loop {
            self.queue.dispatch_pending(&mut self.state)?;
            if done(&self.state) {
                return Ok(());
            }
            self.queue.flush()?;
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            let left = deadline.saturating_duration_since(Instant::now());
            let timeout = Timespec::try_from(left).map_err(io::Error::other)?;
            let connection = guard.connection_fd();
            let mut events = [PollFd::from_borrowed_fd(connection.as_fd(), PollFlags::IN)];
            match poll(&mut events, Some(&timeout)) {
                Ok(0) => return Err(Error::Timeout),
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(io::Error::from(error).into()),
            }
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

/// Where an output is. `None` if it shows nothing.
pub fn area(info: &OutputInfo) -> Option<Region> {
    let (x, y) = info.logical_position.unwrap_or(info.location);
    let (width, height) = info.logical_size.or_else(|| {
        // Without `xdg-output` only whole scales are known.
        let mode = info.modes.iter().find(|mode| mode.current)?;
        let scale = info.scale_factor.max(1);
        let (width, height) = (mode.dimensions.0 / scale, mode.dimensions.1 / scale);
        let turned = matches!(
            info.transform,
            Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
        );
        Some(if turned {
            (height, width)
        } else {
            (width, height)
        })
    })?;
    (width > 0 && height > 0).then_some(Region {
        x,
        y,
        width,
        height,
    })
}

/// A picture on its way, with the memory for it.
struct Frame {
    frame: ExtImageCopyCaptureFrameV1,
    buffer: WlBuffer,
    pool: RawPool,
    size: (u32, u32),
    read: ReadPixels,
    opaque: bool,
}

impl Frame {
    /// `None` if it is worth trying again. Without an outcome, the session has
    /// ended.
    fn finish(mut self, outcome: Option<Outcome>) -> Result<Option<Picture>, Error> {
        match outcome {
            Some(Outcome::Ready(transform)) => {
                let (size, read) = (self.size, self.read);
                let bytes = self.pool.mmap();
                Picture::from_buffer(bytes, size, read, transform, self.opaque)
                    .map(Some)
                    .ok_or(Error::Size(size.0, size.1))
            }
            Some(Outcome::Failed(FailureReason::BufferConstraints)) => Ok(None),
            Some(Outcome::Failed(FailureReason::Stopped)) | None => Err(Error::Gone),
            Some(Outcome::Failed(_)) => Err(Error::Failed),
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        self.frame.destroy();
        self.buffer.destroy();
    }
}

struct State {
    registry: RegistryState,
    outputs: OutputState,
    windows: ForeignToplevelList,
    shm: Shm,
    /// In the order of the sources.
    captures: Vec<Capture>,
}

/// What the compositor said about a session and its frame.
#[derive(Default)]
struct Capture {
    /// Not complete yet.
    pending: Constraints,
    constraints: Option<Constraints>,
    stopped: bool,
    /// `None` stands for a normal one.
    transform: Option<Transform>,
    outcome: Option<Outcome>,
}

/// What buffers must be like.
#[derive(Default)]
struct Constraints {
    size: (u32, u32),
    formats: Vec<Format>,
}

enum Outcome {
    Ready(Transform),
    Failed(FailureReason),
}

/// For things whose events do not matter.
struct NoEvents;

/// The position in [`State::captures`].
struct Index(usize);

macro_rules! ignore_events {
    ($($interface:ty)*) => {$(
        impl Dispatch2<$interface, State> for NoEvents {
            fn event(
                &self,
                _: &mut State,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                _: &Connection,
                _: &QueueHandle<State>,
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
}

impl Dispatch2<ExtImageCopyCaptureSessionV1, State> for Index {
    fn event(
        &self,
        state: &mut State,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        // Events of an earlier session may still arrive.
        let Some(capture) = state.captures.get_mut(self.0) else {
            return;
        };
        match event {
            Event::BufferSize { width, height } => capture.pending.size = (width, height),
            Event::ShmFormat {
                format: WEnum::Value(format),
            } => capture.pending.formats.push(format),
            Event::Done => capture.constraints = Some(std::mem::take(&mut capture.pending)),
            Event::Stopped => capture.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch2<ExtImageCopyCaptureFrameV1, State> for Index {
    fn event(
        &self,
        state: &mut State,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        use ext_image_copy_capture_frame_v1::Event;
        let Some(capture) = state.captures.get_mut(self.0) else {
            return;
        };
        match event {
            Event::Transform { transform } => capture.transform = transform.into_result().ok(),
            Event::Ready => {
                let transform = capture.transform.unwrap_or(Transform::Normal);
                capture.outcome = Some(Outcome::Ready(transform));
            }
            Event::Failed { reason } => {
                let reason = reason.into_result().unwrap_or(FailureReason::Unknown);
                capture.outcome = Some(Outcome::Failed(reason));
            }
            _ => {}
        }
    }
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
}

impl ForeignToplevelListHandler for State {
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

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers!(OutputState);
}

delegate_registry!(State);
delegate_dispatch2!(State);
