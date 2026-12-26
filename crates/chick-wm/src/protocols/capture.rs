//! Pictures of outputs and windows for other programs, through
//! `ext-image-copy-capture-v1`.
//!
//! A session keeps its last picture. That tells what changed since then, and only
//! that has to be drawn again.

use std::error::Error;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::{Bind, Color32F, ExportMem, Offscreen};
use smithay::desktop::Window;
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::{
    ext_foreign_toplevel_image_capture_source_manager_v1::{
        self as window_sources, ExtForeignToplevelImageCaptureSourceManagerV1 as WindowSources,
    },
    ext_image_capture_source_v1::{self as capture_source, ExtImageCaptureSourceV1},
    ext_output_image_capture_source_manager_v1::{
        self as output_sources, ExtOutputImageCaptureSourceManagerV1 as OutputSources,
    },
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::{
    ext_image_copy_capture_cursor_session_v1::{
        self as cursor_session, ExtImageCopyCaptureCursorSessionV1 as CursorSession,
    },
    ext_image_copy_capture_frame_v1::{
        self as capture_frame, ExtImageCopyCaptureFrameV1 as FrameObject, FailureReason,
    },
    ext_image_copy_capture_manager_v1::{self as manager, ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::{
        self as capture_session, ExtImageCopyCaptureSessionV1 as SessionObject,
    },
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::Transform as WlTransform;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use smithay::utils::{Physical, Point, Rectangle, Size, Transform};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shm::{BufferData, with_buffer_contents_mut};

use crate::cursor::Cursors;
use crate::render::{Element, Scene, background};
use crate::state::State;

/// The largest width and height of a picture. GPUs cannot do more.
const LARGEST: i32 = 16384;

/// Both have the same bytes. In the second one, the last of each pixel means
/// nothing.
const FORMATS: [Format; 2] = [Format::Argb8888, Format::Xrgb8888];

#[derive(Default)]
pub struct CaptureState {
    sessions: Vec<Session>,
    /// Whether something will wake up the loop for the ones that have to wait.
    timer: bool,
    /// For pictures with the pointer.
    cursors: Option<Cursors>,
}

/// What a client takes pictures of.
#[derive(Clone)]
pub enum Source {
    Output(Output),
    Window(Window),
    /// It did not exist any more when the client asked for it.
    Gone,
}

struct Session {
    object: SessionObject,
    source: Source,
    with_pointer: bool,
    /// The size that the client knows.
    size: Option<Size<i32, Physical>>,
    frame: Option<FrameObject>,
    /// Set while the client waits for a picture.
    buffer: Option<WlBuffer>,
    picture: Option<Picture>,
    last: Option<Instant>,
}

/// The last picture, and what was on it.
struct Picture {
    texture: GlesTexture,
    damage: OutputDamageTracker,
    drawn: bool,
}

/// What belongs to a frame object.
pub struct FrameData {
    session: SessionObject,
    request: Mutex<Request>,
}

#[derive(Default)]
struct Request {
    buffer: Option<WlBuffer>,
    captured: bool,
}

/// A list of changed parts.
type Damage = Vec<Rectangle<i32, Physical>>;

impl CaptureState {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, OutputSources, _>(1, ());
        display.create_global::<State, WindowSources, _>(1, ());
        display.create_global::<State, ExtImageCopyCaptureManagerV1, _>(1, ());
        Self::default()
    }

    /// The next pictures are drawn from scratch.
    pub fn forget_pictures(&mut self) {
        for session in &mut self.sessions {
            session.picture = None;
        }
    }

    fn session(&mut self, object: &SessionObject) -> Option<&mut Session> {
        let mut sessions = self.sessions.iter_mut();
        sessions.find(|session| session.object == *object)
    }
}

impl Session {
    fn fail(&mut self, reason: FailureReason) {
        if self.buffer.take().is_some()
            && let Some(frame) = &self.frame
        {
            frame.failed(reason);
        }
    }

    fn describe(&self, size: Size<i32, Physical>) {
        self.object.buffer_size(size.w as u32, size.h as u32);
        for format in FORMATS {
            self.object.shm_format(format);
        }
        self.object.done();
    }
}

impl State {
    /// Hands out the pictures that clients wait for. To be called whenever the
    /// program is about to wait.
    pub fn serve_captures(&mut self) {
        if self.protocols.capture.sessions.is_empty() {
            return;
        }
        let mut sessions = std::mem::take(&mut self.protocols.capture.sessions);
        sessions.retain_mut(|session| {
            let Some((size, _)) = self.source_size(&session.source) else {
                session.fail(FailureReason::Stopped);
                session.object.stopped();
                return false;
            };
            if session.size != Some(size) {
                session.size = Some(size);
                session.picture = None;
                session.describe(size);
            }
            if session.buffer.is_some() {
                self.serve(session, size);
            }
            true
        });
        self.protocols.capture.sessions = sessions;
    }

    /// `None` if it is gone.
    fn source_size(&self, source: &Source) -> Option<(Size<i32, Physical>, f64)> {
        let (size, scale) = match source {
            Source::Output(output) => {
                self.screen_of(output)?;
                let scale = output.current_scale().fractional_scale();
                (output.current_mode()?.size, scale)
            }
            Source::Window(window) => {
                if !self.protocols.windows.contains(window) {
                    return None;
                }
                let screen = self.screen_with(window).or(self.focused_screen());
                let scale = screen.map_or(1.0, |screen| {
                    screen.output.current_scale().fractional_scale()
                });
                let size = window.geometry().size;
                (size.to_physical_precise_round(scale), scale)
            }
            Source::Gone => return None,
        };
        // A window can claim any size.
        let limit = |length: i32| length.clamp(1, LARGEST);
        Some(((limit(size.w), limit(size.h)).into(), scale))
    }

    fn serve(&mut self, session: &mut Session, size: Size<i32, Physical>) {
        if self.is_locked() && matches!(session.source, Source::Window(_)) {
            // Nobody is to see it now.
            return session.fail(FailureReason::Unknown);
        }
        let pace = match &session.source {
            Source::Output(output) => self.screen_of(output).map(|screen| screen.frame()),
            _ => None,
        };
        let pace = pace.unwrap_or(Duration::from_millis(16));
        let since = session.last.map(|last| last.elapsed());
        if let Some(rest) = since.and_then(|since| pace.checked_sub(since)) {
            return self.serve_later(rest);
        }
        let Some(buffer) = session.buffer.clone() else {
            return;
        };
        let fits = with_buffer_contents_mut(&buffer, |_, length, data| {
            place(&data, length, size).is_some()
        });
        if !fits.unwrap_or(false) {
            return session.fail(FailureReason::BufferConstraints);
        }
        match self.take_picture(session, size, &buffer) {
            // The client waits until something changes.
            Ok(None) => {}
            Ok(Some(damage)) => {
                session.last = Some(Instant::now());
                session.buffer = None;
                if let Some(frame) = &session.frame {
                    frame.transform(WlTransform::Normal);
                    for part in damage {
                        let (loc, size) = (part.loc, part.size);
                        frame.damage(loc.x, loc.y, size.w, size.h);
                    }
                    let time = Duration::from(self.clock.now());
                    let seconds = time.as_secs();
                    frame.presentation_time(
                        (seconds >> 32) as u32,
                        seconds as u32,
                        time.subsec_nanos(),
                    );
                    frame.ready();
                }
            }
            Err(error) => {
                tracing::warn!("cannot take a picture: {error}");
                session.picture = None;
                session.fail(FailureReason::Unknown);
            }
        }
    }

    /// Wakes up the loop, which then tries again.
    fn serve_later(&mut self, rest: Duration) {
        if self.protocols.capture.timer {
            return;
        }
        let timer = Timer::from_duration(rest);
        let result = self.loop_handle.insert_source(timer, |_, (), state| {
            state.protocols.capture.timer = false;
            TimeoutAction::Drop
        });
        match result {
            Ok(_) => self.protocols.capture.timer = true,
            Err(error) => tracing::warn!("cannot set a timer: {error}"),
        }
    }

    /// Returns what changed, or `None` if nothing did.
    fn take_picture(
        &mut self,
        session: &mut Session,
        size: Size<i32, Physical>,
        buffer: &WlBuffer,
    ) -> Result<Option<Damage>, Box<dyn Error>> {
        let Some((_, scale)) = self.source_size(&session.source) else {
            return Ok(None);
        };
        let region = Rectangle::from_size(size);
        let in_buffer = Rectangle::from_size((size.w, size.h).into());
        let (elements, background) = match &session.source {
            Source::Output(output) => self.output_elements(output, session.with_pointer, region),
            Source::Window(window) => (self.window_elements(window, scale), Color32F::TRANSPARENT),
            Source::Gone => return Ok(None),
        };

        let renderer = self.backend.renderer();
        let picture = match &mut session.picture {
            Some(picture) => picture,
            empty => empty.insert(Picture {
                texture: renderer.create_buffer(Fourcc::Argb8888, in_buffer.size)?,
                damage: OutputDamageTracker::new(size, scale, Transform::Normal),
                drawn: false,
            }),
        };
        let mut target = renderer.bind(&mut picture.texture)?;
        let age = usize::from(picture.drawn);
        let result =
            (picture.damage).render_output(renderer, &mut target, age, &elements, background)?;
        let Some(damage) = result.damage.cloned() else {
            return Ok(None);
        };
        picture.drawn = true;
        let mapping = renderer.copy_framebuffer(&target, in_buffer, Fourcc::Argb8888)?;
        let pixels = renderer.map_texture(&mapping)?;
        write(buffer, pixels, size)?;
        Ok(Some(damage))
    }

    fn output_elements(
        &mut self,
        output: &Output,
        with_pointer: bool,
        region: Rectangle<i32, Physical>,
    ) -> (Vec<Element>, Color32F) {
        let mut screens = self.screens.iter();
        let Some(screen) = screens.find(|screen| screen.output == *output) else {
            return (Vec::new(), Color32F::BLACK);
        };
        let cursor = match with_pointer {
            true => &self.cursor,
            false => &CursorImageStatus::Hidden,
        };
        let named_cursor = match cursor {
            CursorImageStatus::Named(icon) => {
                let cursors = &mut self.protocols.capture.cursors;
                let scale = output.current_scale().integer_scale();
                Some(cursors.get_or_insert_with(Cursors::new).get(*icon, scale))
            }
            _ => None,
        };
        let pointer = self.seat.get_pointer();
        let scene = Scene {
            screens: &self.screens,
            screen,
            layers: &self.layers,
            menus: &self.x11.menus,
            now: self.drawn_at,
            lock: self.lock.as_ref(),
            cursor,
            named_cursor,
            pointer: pointer.map(|p| p.current_location()).unwrap_or_default(),
            region,
        };
        let background = background(
            self.lock.as_ref(),
            screen.has_fullscreen(),
            &self.theme.colors,
        );
        (scene.elements(self.backend.renderer()), background)
    }

    /// Only the window itself, without its border and menus.
    fn window_elements(&mut self, window: &Window, scale: f64) -> Vec<Element> {
        let Some(surface) = window.wl_surface() else {
            return Vec::new();
        };
        let corner: Point<i32, Physical> = window.geometry().loc.to_physical_precise_round(scale);
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                self.backend.renderer(),
                &surface,
                Point::default() - corner,
                scale,
                1.0,
                Kind::Unspecified,
            );
        elements.into_iter().map(Element::from).collect()
    }
}

/// Where the first row of a picture starts in the memory of a client, and how far
/// the next one is. `None` if the picture does not fit.
fn place(data: &BufferData, length: usize, size: Size<i32, Physical>) -> Option<(usize, usize)> {
    if !FORMATS.contains(&data.format) || (data.width, data.height) != (size.w, size.h) {
        return None;
    }
    let number = |value: i32| usize::try_from(value).ok();
    let (offset, stride) = (number(data.offset)?, number(data.stride)?);
    let (row, rows) = (number(size.w)?.checked_mul(4)?, number(size.h)?);
    let end = offset.checked_add(stride.checked_mul(rows)?)?;
    (stride >= row && end <= length).then_some((offset, stride))
}

/// Copies a picture into the memory of a client.
#[allow(unsafe_code)]
fn write(buffer: &WlBuffer, pixels: &[u8], size: Size<i32, Physical>) -> Result<(), String> {
    let row = size.w as usize * 4;
    let copied = with_buffer_contents_mut(buffer, |memory, length, data| {
        let (offset, stride) = place(&data, length, size)?;
        for (index, line) in pixels.chunks_exact(row).take(size.h as usize).enumerate() {
            // SAFETY: `memory` is valid for writing `length` bytes while this
            // closure runs. `place` made sure that `size.h` rows of `stride` bytes
            // fit in there after `offset`, and that `row` is not longer than
            // `stride`. The client can write there at the same time, so there is
            // no reference to it, only this copy. `line` is our own memory.
            unsafe {
                let target = memory.add(offset + index * stride);
                std::ptr::copy_nonoverlapping(line.as_ptr(), target, row);
            }
        }
        Some(())
    });
    match copied {
        Ok(Some(())) => Ok(()),
        Ok(None) => Err("the buffer of the client is too small".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

macro_rules! bind_global {
    ($($interface:ty),*) => {$(
        impl GlobalDispatch<$interface, ()> for State {
            fn bind(
                _: &mut Self,
                _: &DisplayHandle,
                _: &Client,
                object: New<$interface>,
                _: &(),
                data_init: &mut DataInit<'_, Self>,
            ) {
                data_init.init(object, ());
            }
        }
    )*};
}

bind_global!(OutputSources, WindowSources, ExtImageCopyCaptureManagerV1);

impl Dispatch<OutputSources, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &OutputSources,
        request: output_sources::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let output_sources::Request::CreateSource { source, output } = request {
            let output = Output::from_resource(&output);
            data_init.init(source, output.map_or(Source::Gone, Source::Output));
        }
    }
}

impl Dispatch<WindowSources, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WindowSources,
        request: window_sources::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let window_sources::Request::CreateSource {
            source,
            toplevel_handle,
        } = request
        {
            let window = state.protocols.windows.get(&toplevel_handle).cloned();
            data_init.init(source, window.map_or(Source::Gone, Source::Window));
        }
    }
}

impl Dispatch<ExtImageCaptureSourceV1, Source> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtImageCaptureSourceV1,
        _: capture_source::Request,
        _: &Source,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        manager: &ExtImageCopyCaptureManagerV1,
        request: manager::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            manager::Request::CreateSession {
                session,
                source,
                options,
            } => {
                let object = data_init.init(session, ());
                let WEnum::Value(options) = options else {
                    let message = "unknown options";
                    return manager.post_error(manager::Error::InvalidOption, message);
                };
                let source = source.data::<Source>().cloned();
                state.protocols.capture.sessions.push(Session {
                    object,
                    source: source.unwrap_or(Source::Gone),
                    with_pointer: options.contains(Options::PaintCursors),
                    size: None,
                    frame: None,
                    buffer: None,
                    picture: None,
                    last: None,
                });
            }
            // The pointer never enters this one, so there is nothing to capture.
            manager::Request::CreatePointerCursorSession { session, .. } => {
                data_init.init(session, ());
            }
            _ => {}
        }
    }
}

impl Dispatch<CursorSession, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &CursorSession,
        request: cursor_session::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let cursor_session::Request::GetCaptureSession { session } = request {
            data_init.init(session, ()).stopped();
        }
    }
}

impl Dispatch<SessionObject, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        object: &SessionObject,
        request: capture_session::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let capture_session::Request::CreateFrame { frame } = request else {
            return;
        };
        let data = FrameData {
            session: object.clone(),
            request: Mutex::default(),
        };
        let frame = data_init.init(frame, data);
        // Without a session, it fails later.
        if let Some(session) = state.protocols.capture.session(object) {
            if session.frame.as_ref().is_some_and(Resource::is_alive) {
                let message = "the previous frame still exists";
                return object.post_error(capture_session::Error::DuplicateFrame, message);
            }
            session.frame = Some(frame);
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, object: &SessionObject, _: &()) {
        let sessions = &mut state.protocols.capture.sessions;
        if let Some(index) = sessions.iter().position(|s| s.object == *object) {
            sessions.swap_remove(index).fail(FailureReason::Stopped);
        }
    }
}

impl Dispatch<FrameObject, FrameData> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        frame: &FrameObject,
        request: capture_frame::Request,
        data: &FrameData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        use capture_frame::{Error, Request};
        let Ok(mut known) = data.request.lock() else {
            return;
        };
        if known.captured && !matches!(request, Request::Destroy) {
            return frame.post_error(Error::AlreadyCaptured, "this frame was captured already");
        }
        match request {
            Request::AttachBuffer { buffer } => known.buffer = Some(buffer),
            // All of it is written each time.
            Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } => {
                if x < 0 || y < 0 || width <= 0 || height <= 0 {
                    frame.post_error(Error::InvalidBufferDamage, "the damage is not valid");
                }
            }
            Request::Capture => {
                let Some(buffer) = known.buffer.take() else {
                    return frame.post_error(Error::NoBuffer, "there is no buffer");
                };
                known.captured = true;
                match state.protocols.capture.session(&data.session) {
                    Some(session) if session.frame.as_ref() == Some(frame) => {
                        session.buffer = Some(buffer);
                    }
                    _ => frame.failed(FailureReason::Stopped),
                }
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, frame: &FrameObject, data: &FrameData) {
        if let Some(session) = state.protocols.capture.session(&data.session)
            && session.frame.as_ref() == Some(frame)
        {
            session.frame = None;
            session.buffer = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_writes_where_a_picture_fits() {
        let size = Size::from((10, 5));
        let data = BufferData {
            offset: 8,
            width: 10,
            height: 5,
            stride: 48,
            format: Format::Xrgb8888,
        };
        assert_eq!(place(&data, 248, size), Some((8, 48)));
        assert_eq!(place(&data, 247, size), None);
        for wrong in [
            BufferData { offset: -8, ..data },
            BufferData { stride: 39, ..data },
            BufferData {
                stride: -48,
                ..data
            },
            BufferData { width: 11, ..data },
            BufferData { height: 4, ..data },
            BufferData {
                format: Format::Rgb565,
                ..data
            },
        ] {
            assert_eq!(place(&wrong, 1000, size), None, "{wrong:?}");
        }
    }
}
