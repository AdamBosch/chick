//! The program interface and the event loop.

use smithay_client_toolkit::reexports::calloop::{self, EventLoop};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::backend::protocol::ProtocolError;
use smithay_client_toolkit::reexports::client::globals::{GlobalError, registry_queue_init};
use smithay_client_toolkit::reexports::client::{ConnectError, Connection};

use crate::canvas::Canvas;
use crate::input::{KeyboardEvent, PointerEvent};
use crate::output::Output;
use crate::surface::{Role, SurfaceId};
use crate::ui::Ui;

/// A program that draws on the screen. Only [`draw`](App::draw) is required.
///
/// Nothing here may block: the program is frozen until the method returns.
#[allow(unused_variables)]
pub trait App: Sized + 'static {
    /// Draws a surface. It starts out fully transparent.
    ///
    /// Called when the surface is first shown, when its size or scale changes,
    /// and after [`Ui::redraw`].
    fn draw(&mut self, surface: SurfaceId, canvas: &mut Canvas);

    /// An output is ready. Also called for each output present at the start.
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {}

    /// The name, size, position or scale of an output changed. Its surfaces
    /// are redrawn without help.
    fn output_changed(&mut self, ui: &mut Ui<Self>, output: &Output) {}

    /// An output is gone. [`closed`](App::closed) was already called for the
    /// surfaces placed on it.
    fn output_removed(&mut self, ui: &mut Ui<Self>, output: &Output) {}

    /// The compositor closed a surface, usually because its output is gone.
    /// Its ID is no longer valid. Not called after [`Ui::close`].
    fn closed(&mut self, ui: &mut Ui<Self>, surface: SurfaceId) {}

    /// The session is locked now: nothing but the lock surfaces is visible.
    /// See [`Ui::lock_session`].
    fn locked(&mut self, ui: &mut Ui<Self>) {}

    /// The compositor refused to lock the session, usually because another
    /// program has locked it, or ended the lock by itself.
    fn lock_ended(&mut self, ui: &mut Ui<Self>) {}

    fn pointer(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: PointerEvent) {}

    fn keyboard(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: KeyboardEvent) {}
}

/// What event loop callbacks get: the program and its connection to the screen.
pub struct State<A: App> {
    pub app: A,
    pub ui: Ui<A>,
}

/// The message is meant for the user.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot connect to a Wayland compositor: {0}")]
    Connect(#[from] ConnectError),
    #[error("cannot list what the compositor supports: {0}")]
    Globals(#[from] GlobalError),
    #[error("the compositor does not support {0}")]
    Unsupported(&'static str),
    #[error("cannot create a buffer to draw in: {0}")]
    Buffer(String),
    #[error("the compositor ended the connection: {0}")]
    Protocol(ProtocolError),
    /// Usually because the compositor stopped.
    #[error("lost the connection to the compositor: {0}")]
    Disconnected(calloop::Error),
    #[error("cannot set up the event loop: {0}")]
    EventLoop(#[from] calloop::Error),
}

/// Connects to the compositor and runs until [`Ui::exit`] is called.
///
/// `init` creates the program. It may already create surfaces and add event
/// sources, but the outputs are not known yet. Returns the program, so that a
/// result can be read from it.
pub fn run<A: App, E: From<Error>>(init: impl FnOnce(&mut Ui<A>) -> Result<A, E>) -> Result<A, E> {
    let connection = Connection::connect_to_env().map_err(Error::from)?;
    let (globals, queue) = registry_queue_init(&connection).map_err(Error::from)?;
    let mut event_loop = EventLoop::try_new().map_err(Error::from)?;

    let mut ui = Ui::new(
        connection.clone(),
        globals,
        queue.handle(),
        event_loop.handle(),
    )?;
    WaylandSource::new(connection.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|error| Error::EventLoop(error.error))?;

    let app = init(&mut ui)?;
    let mut state = State { app, ui };
    while !state.ui.exiting {
        event_loop.dispatch(None, &mut state).map_err(|error| {
            match connection.protocol_error() {
                Some(error) => Error::Protocol(error),
                None => Error::Disconnected(error),
            }
        })?;
        // After all waiting events, so that many changes cause one redraw.
        state.draw_surfaces();
    }

    let State { app, ui } = state;
    if let Some(error) = ui.failure {
        return Err(error.into());
    }
    if ui.unlocked {
        // Without waiting for an answer, the compositor may see the end of the
        // program first and keep the session locked.
        connection.roundtrip().map_err(|error| {
            tracing::error!("the session may still be locked: {error}");
            Error::Disconnected(calloop::Error::OtherError(error.into()))
        })?;
    } else {
        // Send what is still queued. The program is done, so failing is harmless.
        let _ = connection.flush();
    }
    Ok(app)
}

impl<A: App> State<A> {
    fn draw_surfaces(&mut self) {
        let Ui {
            surfaces,
            shm,
            queue_handle,
            ..
        } = &mut self.ui;
        let mut failure = None;
        for (&id, surface) in surfaces.iter_mut() {
            if !surface.should_draw() {
                surface.commit_if_needed();
                continue;
            }
            let app = &mut self.app;
            if let Err(error) = surface.draw(shm, queue_handle, |canvas| app.draw(id, canvas)) {
                if let Role::Lock(_) = surface.role {
                    // If a locker ends, there is no way left to unlock. The
                    // compositor hides the output without a frame.
                    tracing::error!("an output stays empty: {error}");
                    surface.skip_frame();
                } else {
                    failure = Some(error);
                }
            }
        }
        if let Some(error) = failure {
            self.ui.fail(error);
        }
    }
}
