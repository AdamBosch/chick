//! Windows and their popups.

use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::{
    PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window,
    find_popup_root_surface, get_popup_toplevel_coords,
};
use smithay::input::Seat;
use smithay::input::pointer::Focus;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::{
    ResizeEdge, State as WindowState,
};
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Point, Rectangle, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::xdg::decoration::XdgDecorationHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};

use crate::input::drag::Request;
use crate::layout::Edges;
use crate::screen::Placed;
use crate::state::State;

impl State {
    /// Shows or hides a window, depending on whether it has a picture.
    pub(super) fn on_window_commit(&mut self, window: &Window) {
        let Some(toplevel) = window.toplevel() else {
            return self.on_x11_commit(window);
        };
        let has_buffer =
            with_renderer_surface_state(toplevel.wl_surface(), |state| state.buffer().is_some());
        let has_buffer = has_buffer.unwrap_or(false);
        let waiting = self.unmapped.contains(window);
        if waiting && has_buffer {
            self.map(window.clone());
        } else if waiting && !toplevel.is_initial_configure_sent() {
            self.configure_new(window);
        } else if !waiting && !has_buffer {
            self.unmap(window);
            // It starts from the beginning if it comes back.
            toplevel.with_pending_state(|state| {
                state.states.unset(WindowState::Fullscreen);
            });
            self.unmapped.push(window.clone());
        } else if !waiting {
            self.follow_size(window);
        }
    }

    pub(super) fn on_popup_commit(&mut self, surface: &WlSurface) {
        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface)
            && !popup.is_initial_configure_sent()
            && let Err(error) = popup.send_configure()
        {
            tracing::warn!("cannot configure a popup: {error}");
        }
    }

    /// Keeps a popup on the screen, if its rules allow that.
    pub(super) fn place_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let window = || {
            let is_root = |p: &&Placed| p.window.wl_surface().as_deref() == Some(&root);
            let mut screens = self.screens.iter();
            screens.find_map(|screen| {
                let placed = screen.placed.iter().find(is_root)?;
                Some((placed.content(), screen.rect))
            })
        };
        let layer = || {
            let layer = self.layer_of(&root)?;
            Some((layer.rect, self.screen_of(&layer.output)?.rect))
        };
        let Some((content, screen)) = window().or_else(layer) else {
            return;
        };
        // Relative to the parent, like the rules.
        let mut target = Rectangle::new((screen.x, screen.y).into(), (screen.w, screen.h).into());
        target.loc -= get_popup_toplevel_coords(&kind);
        target.loc -= Point::from((content.x, content.y));
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.protocols.xdg_shell
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        self.unmapped.push(Window::new_wayland_window(surface));
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_of(surface.wl_surface()) {
            self.unmapped.retain(|other| *other != window);
            self.unmap(&window);
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, serial: Serial) {
        if let Some(window) = self.window_of(surface.wl_surface()) {
            self.drag_requested(window, Request::Move, Some(serial));
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        serial: Serial,
        edge: ResizeEdge,
    ) {
        use ResizeEdge::{Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight};
        let edges = Edges {
            left: matches!(edge, Left | TopLeft | BottomLeft),
            right: matches!(edge, Right | TopRight | BottomRight),
            top: matches!(edge, Top | TopLeft | TopRight),
            bottom: matches!(edge, Bottom | BottomLeft | BottomRight),
        };
        if let Some(window) = self.window_of(surface.wl_surface()) {
            self.drag_requested(window, Request::Resize(Some(edges)), Some(serial));
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_of(surface.wl_surface()) {
            self.protocols.windows.update(&window);
        }
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.title_changed(surface);
    }

    // Many programs maximize themselves when they start, which makes no sense
    // with tiling. So only the user can do it. An answer is still required.
    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        if let Some(window) = self.window_of(surface.wl_surface()) {
            self.request_fullscreen(&window, true);
        }
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_of(surface.wl_surface()) {
            self.request_fullscreen(&window, false);
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.place_popup(&surface);
        if let Err(error) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            tracing::warn!("cannot show a popup: {error}");
        }
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.backend.queue_redraw();
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.place_popup(&surface);
        surface.send_repositioned(token);
    }

    /// A menu gets all input until it closes, and closes on a click elsewhere.
    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        if self.is_locked() {
            // It would get the password.
            return surface.send_popup_done();
        }
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let mut grab = match self.popups.grab_popup(root.into(), kind, &seat, serial) {
            Ok(grab) => grab,
            Err(error) => return tracing::debug!("a popup cannot grab the input: {error}"),
        };
        let before = grab.previous_serial().unwrap_or(serial);
        let (keyboard, pointer) = (seat.get_keyboard(), seat.get_pointer());
        // Something else can have the input already, such as a drag.
        let keyboard_taken = keyboard.as_ref().is_some_and(|keyboard| {
            keyboard.is_grabbed() && !keyboard.has_grab(serial) && !keyboard.has_grab(before)
        });
        let pointer_taken = pointer.as_ref().is_some_and(|pointer| {
            pointer.is_grabbed() && !pointer.has_grab(serial) && !pointer.has_grab(before)
        });
        if keyboard_taken || pointer_taken {
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        if let Some(keyboard) = keyboard {
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = pointer {
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }
}

impl State {
    /// Windows get no title bar here, whatever they ask for.
    fn decorate(&self, toplevel: &ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
}

impl XdgDecorationHandler for State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        self.decorate(&toplevel);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: Mode) {
        self.decorate(&toplevel);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.decorate(&toplevel);
    }
}

smithay::delegate_xdg_shell!(State);
smithay::delegate_xdg_decoration!(State);
