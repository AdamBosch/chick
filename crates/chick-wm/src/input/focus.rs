//! What gets the keys.

use std::borrow::Cow;

use smithay::backend::input::KeyState;
use smithay::desktop::{PopupKind, Window};
use smithay::input::Seat;
use smithay::input::keyboard::{KeyboardTarget, KeysymHandle, ModifiersState};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::xwayland::X11Surface;

use crate::state::State;

/// A surface, and its X11 window if it has one. Those only take keys if the X
/// server knows about the focus as well.
#[derive(Debug, Clone)]
pub struct Focus {
    surface: WlSurface,
    x11: Option<X11Surface>,
}

impl Focus {
    pub fn of(window: &Window) -> Option<Self> {
        Some(Self {
            surface: window.wl_surface()?.into_owned(),
            x11: window.x11_surface().cloned(),
        })
    }

    pub fn is_x11(&self) -> bool {
        self.x11.is_some()
    }
}

impl PartialEq for Focus {
    fn eq(&self, other: &Self) -> bool {
        self.surface == other.surface
    }
}

impl IsAlive for Focus {
    fn alive(&self) -> bool {
        self.surface.alive()
    }
}

impl WaylandFocus for Focus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        Some(Cow::Borrowed(&self.surface))
    }
}

impl From<WlSurface> for Focus {
    fn from(surface: WlSurface) -> Self {
        Self { surface, x11: None }
    }
}

impl From<PopupKind> for Focus {
    fn from(popup: PopupKind) -> Self {
        popup.wl_surface().clone().into()
    }
}

impl From<Focus> for WlSurface {
    fn from(focus: Focus) -> Self {
        focus.surface
    }
}

impl KeyboardTarget<State> for Focus {
    fn enter(
        &self,
        seat: &Seat<State>,
        state: &mut State,
        keys: Vec<KeysymHandle<'_>>,
        serial: Serial,
    ) {
        match &self.x11 {
            Some(window) => KeyboardTarget::enter(window, seat, state, keys, serial),
            None => KeyboardTarget::enter(&self.surface, seat, state, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<State>, state: &mut State, serial: Serial) {
        match &self.x11 {
            Some(window) => KeyboardTarget::leave(window, seat, state, serial),
            None => KeyboardTarget::leave(&self.surface, seat, state, serial),
        }
    }

    fn key(
        &self,
        seat: &Seat<State>,
        state: &mut State,
        key: KeysymHandle<'_>,
        pressed: KeyState,
        serial: Serial,
        time: u32,
    ) {
        match &self.x11 {
            Some(window) => KeyboardTarget::key(window, seat, state, key, pressed, serial, time),
            None => KeyboardTarget::key(&self.surface, seat, state, key, pressed, serial, time),
        }
    }

    fn modifiers(
        &self,
        seat: &Seat<State>,
        state: &mut State,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        match &self.x11 {
            Some(window) => KeyboardTarget::modifiers(window, seat, state, modifiers, serial),
            None => KeyboardTarget::modifiers(&self.surface, seat, state, modifiers, serial),
        }
    }
}
