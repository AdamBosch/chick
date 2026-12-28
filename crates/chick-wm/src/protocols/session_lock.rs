//! Locking the screen, through `ext-session-lock-v1`.
//!
//! From the moment a client asks, no output shows anything but its surfaces. Only
//! that client can end this. If it dies, the screen stays locked until another
//! one takes over.

use smithay::output::Output;
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_manager_v1::{
    ExtSessionLockManagerV1,
};
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_surface_v1::ExtSessionLockSurfaceV1;
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::{
    self as object, ExtSessionLockV1,
};
use smithay::desktop::PopupManager;
use smithay::input::pointer::CursorImageStatus;
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, Resource, delegate_dispatch, delegate_global_dispatch,
};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::session_lock::{
    ExtLockSurfaceUserData, LockSurface, SessionLockHandler, SessionLockManagerGlobalData,
    SessionLockManagerState, SessionLockState, SessionLocker,
};

use crate::state::State;

/// Exists while the screen is locked.
pub struct Lock {
    object: ExtSessionLockV1,
    /// Until the client was told that nothing else can be seen.
    confirmation: Option<SessionLocker>,
    /// The outputs that do not show windows any more.
    covered: Vec<Output>,
    surfaces: Vec<(Output, LockSurface)>,
}

impl Lock {
    /// Whether the client that locked the screen is still there.
    pub fn is_held(&self) -> bool {
        self.object.is_alive()
    }

    pub fn surface_on(&self, output: &Output) -> Option<&WlSurface> {
        let mut surfaces = self.surfaces.iter();
        let (_, surface) = surfaces.find(|(other, surface)| other == output && surface.alive())?;
        Some(surface.wl_surface())
    }

    /// The one that gets the keys.
    fn focus(&self, preferred: Option<&Output>) -> Option<&WlSurface> {
        let first = || self.surfaces.iter().find(|(_, surface)| surface.alive());
        preferred
            .and_then(|output| self.surface_on(output))
            .or_else(|| first().map(|(_, surface)| surface.wl_surface()))
    }
}

impl State {
    pub fn is_locked(&self) -> bool {
        self.lock.is_some()
    }

    /// The surface that gets the keys while the screen is locked.
    pub fn lock_with_keyboard(&self) -> Option<WlSurface> {
        let output = self.pointer_output.as_ref();
        let output = output.or(self.focused_screen().map(|screen| &screen.output));
        self.lock.as_ref()?.focus(output).cloned()
    }

    /// Tells the surfaces how large they have to be.
    pub fn arrange_lock(&mut self) {
        let Some(lock) = &mut self.lock else {
            return;
        };
        lock.surfaces.retain(|(output, surface)| {
            surface.alive() && self.screens.iter().any(|screen| screen.output == *output)
        });
        for (output, surface) in &lock.surfaces {
            let mut screens = self.screens.iter();
            if let Some(screen) = screens.find(|screen| screen.output == *output) {
                let (w, h) = (screen.rect.w.max(1) as u32, screen.rect.h.max(1) as u32);
                surface.with_pending_state(|state| state.size = Some((w, h).into()));
                surface.send_configure();
            }
        }
        self.confirm_lock();
    }

    /// To be called when an output shows a picture that was made while the screen
    /// was locked.
    pub fn on_covered(&mut self, output: &Output) {
        if let Some(lock) = &mut self.lock
            && lock.confirmation.is_some()
        {
            if !lock.covered.contains(output) {
                lock.covered.push(output.clone());
            }
            self.confirm_lock();
        }
    }

    /// Tells the client that the screen is locked, once that is really so.
    pub fn confirm_lock(&mut self) {
        let shown = self.backend.is_shown();
        if let Some(lock) = &mut self.lock
            && (!shown
                || self
                    .screens
                    .iter()
                    .all(|s| lock.covered.contains(&s.output)))
            && let Some(confirmation) = lock.confirmation.take()
        {
            tracing::info!("the screen is locked");
            confirmation.lock();
        }
    }

    /// Takes the input away from everything that has it now.
    pub fn drop_grabs(&mut self) {
        self.end_drag();
        self.stop_repeat();
        let (serial, time) = (SERIAL_COUNTER.next_serial(), self.clock.now().as_millis());
        if let Some(keyboard) = self.seat.get_keyboard()
            && keyboard.is_grabbed()
        {
            keyboard.unset_grab(self);
        }
        if let Some(pointer) = self.seat.get_pointer()
            && pointer.is_grabbed()
        {
            pointer.unset_grab(self, serial, time);
        }
        // Without the grab, nothing would close these after unlocking.
        let windows = self.placed().filter_map(|placed| {
            let surface = placed.window.wl_surface();
            surface.map(|surface| surface.into_owned())
        });
        let layers = self.layers.iter().map(|layer| layer.wl_surface().clone());
        for root in windows.chain(layers).collect::<Vec<_>>() {
            // From the innermost to the outermost, as the protocol wants it.
            let popups: Vec<_> = PopupManager::popups_for_surface(&root).collect();
            for (popup, _) in popups {
                let _ = PopupManager::dismiss_popup(&root, &popup);
            }
        }
    }

    fn unlocked(&mut self) {
        tracing::info!("the screen is unlocked");
        self.lock = None;
        self.protocols.capture.forget_pictures();
        self.arrange();
    }
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.protocols.session_lock
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        if self.lock.as_ref().is_some_and(Lock::is_held) {
            // Dropping the confirmation tells the client.
            return tracing::info!("refused to lock the screen, because it is locked already");
        }
        self.drop_grabs();
        for screen in &mut self.screens {
            screen.overview = None;
        }
        self.clicked_layer = None;
        self.hovered = None;
        self.set_cursor(CursorImageStatus::default_named());
        self.protocols.capture.forget_pictures();
        self.lock = Some(Lock {
            object: confirmation.ext_session_lock().clone(),
            confirmation: Some(confirmation),
            covered: Vec::new(),
            surfaces: Vec::new(),
        });
        self.arrange();
        self.refresh_pointer();
    }

    fn unlock(&mut self) {
        // `request` below made sure that this client may do it.
        self.unlocked();
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(lock) = &mut self.lock else {
            return;
        };
        if surface.wl_surface().client() != lock.object.client() {
            // Its lock was refused. It must not look like the real one.
            return;
        }
        if let Some(output) = Output::from_resource(&output) {
            output.enter(surface.wl_surface());
            lock.surfaces.push((output, surface));
            self.arrange();
        }
    }
}

// Not left to Smithay, which has a hole: 0.7.1 reports an error if a lock is not
// in force, but unlocks the screen nevertheless. So any client could do that.
impl Dispatch<ExtSessionLockV1, SessionLockState> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        lock: &ExtSessionLockV1,
        request: object::Request,
        data: &SessionLockState,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let current = state
            .lock
            .as_ref()
            .filter(|current| current.object == *lock);
        let confirmed = current.map(|current| current.confirmation.is_none());
        match request {
            object::Request::UnlockAndDestroy if confirmed != Some(true) => {
                tracing::warn!("a program tried to unlock the screen without having locked it");
                lock.post_error(
                    object::Error::InvalidUnlock,
                    "this did not lock the session",
                );
                return;
            }
            // It changed its mind before the screen was locked.
            object::Request::Destroy if confirmed == Some(false) => state.unlocked(),
            _ => {}
        }
        <SessionLockManagerState as Dispatch<ExtSessionLockV1, SessionLockState, Self>>::request(
            state, client, lock, request, data, display, data_init,
        );
    }

    fn destroyed(state: &mut Self, _: ClientId, lock: &ExtSessionLockV1, _: &SessionLockState) {
        if state
            .lock
            .as_ref()
            .is_some_and(|current| current.object == *lock)
        {
            tracing::error!("the program that locked the screen is gone, so it stays locked");
            state.arrange();
        }
    }
}

delegate_global_dispatch!(State: [ExtSessionLockManagerV1: SessionLockManagerGlobalData] => SessionLockManagerState);
delegate_dispatch!(State: [ExtSessionLockManagerV1: ()] => SessionLockManagerState);
delegate_dispatch!(State: [ExtSessionLockSurfaceV1: ExtLockSurfaceUserData] => SessionLockManagerState);
