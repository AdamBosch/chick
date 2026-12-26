//! Tells programs when nobody uses the computer, through `ext-idle-notify-v1`, and
//! lets others prevent that, through `idle-inhibit-unstable-v1`.

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::IsAlive;
use smithay::wayland::compositor::get_parent;
use smithay::wayland::idle_inhibit::IdleInhibitHandler;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};

use crate::state::State;

impl State {
    /// Somebody touched an input device.
    pub fn on_activity(&mut self) {
        self.protocols.idle.notify_activity(&self.seat);
    }

    /// A video only keeps the screen on while it can be seen.
    pub fn update_inhibition(&mut self) {
        let mut inhibitors = std::mem::take(&mut self.protocols.inhibitors);
        inhibitors.retain(IsAlive::alive);
        let inhibited = !self.is_locked() && inhibitors.iter().any(|s| self.can_be_seen(s));
        self.protocols.inhibitors = inhibitors;
        self.protocols.idle.set_is_inhibited(inhibited);
    }

    fn can_be_seen(&self, surface: &WlSurface) -> bool {
        if let Some(window) = self.window_with(surface) {
            return self.placed().any(|p| p.visible && p.window == window);
        }
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        self.layer_of(&root).is_some_and(|layer| {
            let screen = self.screen_of(&layer.output);
            screen.is_some_and(|screen| layer.is_visible(screen.has_fullscreen()))
        })
    }
}

impl IdleNotifierHandler for State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.protocols.idle
    }
}

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        self.protocols.inhibitors.push(surface);
        self.update_inhibition();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        // A surface can have several.
        let all = &mut self.protocols.inhibitors;
        if let Some(index) = all.iter().position(|other| *other == surface) {
            all.swap_remove(index);
        }
        self.update_inhibition();
    }
}

smithay::delegate_idle_notify!(State);
smithay::delegate_idle_inhibit!(State);
