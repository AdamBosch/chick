//! X11 programs, through Xwayland.
//!
//! Xwayland is one Wayland client that shows the windows of all X11 programs. This
//! program is also the window manager that X11 needs. The space of X11 is the same
//! as the one that all outputs share, so that programs put their menus in the right
//! place.

use std::cell::Cell;
use std::os::fd::OwnedFd;
use std::process::Stdio;

use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::Window;
use smithay::desktop::space::SpaceElement;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Size};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, current_data_device_selection_userdata,
    request_data_device_client_selection, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, current_primary_selection_userdata, request_primary_client_selection,
    set_primary_selection,
};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::{
    Reorder, ResizeEdge, WmWindowProperty, WmWindowType, X11Window, XwmId,
};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler};

use crate::cursor::Cursors;
use crate::input::drag::Request;
use crate::layout::{Edges, Mode, Rect};
use crate::state::State;

/// Everything about X11. Empty if there is no Xwayland.
#[derive(Default)]
pub struct X11 {
    manager: Option<X11Wm>,
    /// For the `DISPLAY` variable. Programs can use it before Xwayland is ready.
    pub display: Option<u32>,
    /// Menus, tooltips and so on, which programs place themselves. The first one is
    /// in front.
    pub menus: Vec<Window>,
    /// The last order that was sent, from front to back.
    order: Vec<X11Window>,
}

/// Whether a window looked like a dialog the last time.
pub struct Loose(pub Cell<bool>);

impl State {
    pub fn start_xwayland(&mut self) {
        let none = std::iter::empty::<(&str, &str)>;
        let started = XWayland::spawn(
            &self.display,
            None,
            none(),
            false,
            Stdio::null(),
            Stdio::null(),
            |_| {},
        );
        let (server, client) = match started {
            Ok(started) => started,
            Err(error) => {
                return tracing::warn!("X11 programs will not work without Xwayland: {error}");
            }
        };
        let number = server.display_number();
        let result = self
            .loop_handle
            .insert_source(server, move |event, (), state| match event {
                XWaylandEvent::Ready { x11_socket, .. } => {
                    let handle = state.loop_handle.clone();
                    match X11Wm::start_wm::<Self>(handle, x11_socket, client.clone()) {
                        Ok(mut manager) => {
                            set_cursor(&mut manager);
                            tracing::info!("X11 programs can use the display :{number}");
                            state.x11.manager = Some(manager);
                        }
                        Err(error) => {
                            tracing::error!("cannot manage X11 windows: {error}");
                            state.x11.display = None;
                        }
                    }
                }
                XWaylandEvent::Error => {
                    tracing::error!("Xwayland did not start");
                    state.x11.display = None;
                }
            });
        match result {
            Ok(_) => self.x11.display = Some(number),
            Err(error) => tracing::error!("cannot wait for Xwayland: {error}"),
        }
    }

    /// The X11 server can only show one window at a place, and has to agree which.
    pub fn stack_x11(&mut self) {
        let placed = self.placed().map(|placed| &placed.window);
        let all = self.x11.menus.iter().chain(placed);
        let all: Vec<X11Surface> = all.filter_map(Window::x11_surface).cloned().collect();
        let order: Vec<X11Window> = all.iter().map(X11Surface::window_id).collect();
        if order == self.x11.order {
            return;
        }
        self.x11.order = order;
        if let Some(manager) = &mut self.x11.manager
            && let Err(error) = manager.update_stacking_order_downwards(all.iter())
        {
            tracing::debug!("cannot order X11 windows: {error}");
        }
    }

    /// Finds a managed window, mapped or not.
    pub fn window_of_x11(&self, surface: &X11Surface) -> Option<Window> {
        let is_it = |window: &&Window| window.x11_surface() == Some(surface);
        let hidden = self.scratchpads.hidden();
        let mut all = self
            .workspaces
            .windows()
            .chain(&self.unmapped)
            .chain(hidden);
        all.find(is_it).cloned()
    }

    /// The window that this one belongs to, such as the one that opened a dialog.
    pub fn x11_parent(&self, surface: &X11Surface) -> Option<Window> {
        let parent = surface.is_transient_for()?;
        let mut all = self.workspaces.windows();
        let is_it = |window: &&Window| {
            let surface = window.x11_surface();
            surface.is_some_and(|surface| surface.window_id() == parent)
        };
        all.find(is_it).cloned()
    }

    /// Shows a window once it has a picture.
    pub fn on_x11_commit(&mut self, window: &Window) {
        let has_buffer = window.wl_surface().and_then(|surface| {
            with_renderer_surface_state(&surface, |state| state.buffer().is_some())
        });
        if !self.unmapped.contains(window) {
            self.follow_size(window);
        } else if has_buffer == Some(true) {
            self.map(window.clone());
        }
    }

    /// Some programs say only after they opened a window that it is a dialog.
    fn float_late(&mut self, window: &Window) {
        let Some(surface) = window.x11_surface() else {
            return;
        };
        let known = window.user_data().get::<Loose>();
        let new = known.is_some_and(|known| !known.0.replace(floats(surface)) && known.0.get());
        if !new || self.wishes(window).0.floating != Some(true) {
            return;
        }
        let (size, area) = (self.floating_size(window), self.area());
        if let Some(workspace) = self.workspaces.of_mut(window)
            && workspace.mode(window) == Some(Mode::Tiled)
        {
            workspace.remove(window);
            workspace.insert_floating_as(window.clone(), size, area);
            self.arrange();
        }
    }

    /// Tells outputs which menus are on them.
    fn follow_menu(&mut self, menu: &X11Surface) {
        let mut menus = self.x11.menus.iter();
        let menu = menus.find(|window| window.x11_surface() == Some(menu));
        if let Some(menu) = menu {
            let rect = menu_rect(menu);
            for screen in &self.screens {
                if screen.rect.overlaps(rect) {
                    let corner = (screen.rect.x - rect.x, screen.rect.y - rect.y);
                    let size = (screen.rect.w, screen.rect.h);
                    let overlap = Rectangle::new(corner.into(), size.into());
                    menu.output_enter(&screen.output, overlap);
                } else {
                    menu.output_leave(&screen.output);
                }
            }
            self.backend.queue_redraw();
        }
    }

    fn x11_gone(&mut self, surface: &X11Surface) {
        let menus = self.x11.menus.len();
        self.x11
            .menus
            .retain(|menu| menu.x11_surface() != Some(surface));
        if self.x11.menus.len() != menus {
            self.backend.queue_redraw();
        }
        if let Some(window) = self.window_of_x11(surface) {
            self.unmapped.retain(|other| *other != window);
            self.unmap(&window);
        }
    }

    /// Only the program with the focus can read what was copied, like on Wayland.
    fn x11_has_focus(&self) -> bool {
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        focus.is_some_and(|focus| focus.is_x11())
    }

    /// Tells X11 programs that something was copied, or cleared.
    pub fn offer_to_x11(&mut self, target: SelectionTarget, types: Option<Vec<String>>) {
        if let Some(manager) = &mut self.x11.manager
            && let Err(error) = manager.new_selection(target, types)
        {
            tracing::warn!("cannot share the clipboard with X11: {error}");
        }
    }

    pub fn paste_from_x11(&mut self, target: SelectionTarget, mime_type: String, fd: OwnedFd) {
        let loop_handle = self.loop_handle.clone();
        if let Some(manager) = &mut self.x11.manager
            && let Err(error) = manager.send_selection(target, mime_type, fd, loop_handle)
        {
            tracing::warn!("cannot get what an X11 program copied: {error}");
        }
    }
}

/// Where a menu is, which the program decides.
pub fn menu_rect(menu: &Window) -> Rect {
    let rect = menu.x11_surface().map(X11Surface::geometry);
    let Rectangle { loc, size } = rect.unwrap_or_default();
    Rect::new(loc.x, loc.y, size.w, size.h)
}

/// Whether a window is a dialog, or something else that should not be tiled.
pub fn floats(surface: &X11Surface) -> bool {
    let kind = surface.window_type();
    let loose = matches!(
        kind,
        Some(
            WmWindowType::Dialog
                | WmWindowType::Splash
                | WmWindowType::Toolbar
                | WmWindowType::Utility
                | WmWindowType::Notification
        )
    );
    loose
        || fixed_size(surface).is_some()
        || surface.is_popup()
        || surface.is_transient_for().is_some()
}

/// The only size a window can have, if it says so.
pub fn fixed_size(surface: &X11Surface) -> Option<Size<i32, Logical>> {
    let size = surface.min_size()?;
    (size.w > 0 && size.h > 0 && surface.max_size() == Some(size)).then_some(size)
}

/// Over the background, X11 shows a cross otherwise.
fn set_cursor(manager: &mut X11Wm) {
    let image = Cursors::new().image("default");
    let size = (image.width as u16, image.height as u16);
    let hotspot = (image.xhot as u16, image.yhot as u16);
    let size = Size::<u16, Logical>::from(size);
    let hotspot = Point::<u16, Logical>::from(hotspot);
    if let Err(error) = manager.set_cursor(&image.pixels_rgba, size, hotspot) {
        tracing::debug!("cannot set the X11 cursor: {error}");
    }
}

impl XWaylandShellHandler for State {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.protocols.xwayland_shell
    }

    fn surface_associated(&mut self, _: XwmId, _: WlSurface, surface: X11Surface) {
        // The picture can be there already.
        if let Some(window) = self.window_of_x11(&surface) {
            window.on_commit();
            self.on_x11_commit(&window);
        } else if surface.is_override_redirect() {
            self.follow_menu(&surface);
        }
    }
}

impl XwmHandler for State {
    fn xwm_state(&mut self, _: XwmId) -> &mut X11Wm {
        let manager = self.x11.manager.as_mut();
        // The trait leaves no other way. Only the window manager itself calls this,
        // and it is kept until it says that it is done.
        manager.expect("the X11 window manager is running")
    }

    fn new_window(&mut self, _: XwmId, _: X11Surface) {}

    fn new_override_redirect_window(&mut self, _: XwmId, _: X11Surface) {}

    fn map_window_request(&mut self, _: XwmId, surface: X11Surface) {
        if self.window_of_x11(&surface).is_none() {
            let window = Window::new_x11_window(surface.clone());
            self.unmapped.push(window.clone());
            self.configure_new(&window);
        }
        if let Err(error) = surface.set_mapped(true) {
            tracing::warn!("cannot show an X11 window: {error}");
        }
    }

    fn mapped_override_redirect_window(&mut self, _: XwmId, surface: X11Surface) {
        self.x11
            .menus
            .insert(0, Window::new_x11_window(surface.clone()));
        self.follow_menu(&surface);
        self.stack_x11();
    }

    fn unmapped_window(&mut self, _: XwmId, surface: X11Surface) {
        self.x11_gone(&surface);
        if !surface.is_override_redirect()
            && let Err(error) = surface.set_mapped(false)
        {
            tracing::debug!("cannot hide an X11 window: {error}");
        }
    }

    fn destroyed_window(&mut self, _: XwmId, surface: X11Surface) {
        self.x11_gone(&surface);
    }

    fn configure_request(
        &mut self,
        _: XwmId,
        surface: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        let mut rect = surface.geometry();
        let side = |wanted: Option<u32>, now| match wanted.map(i32::try_from) {
            Some(Ok(wanted)) => wanted.clamp(1, 16_384),
            _ => now,
        };
        let size = (side(w, rect.size.w), side(h, rect.size.h));
        let window = self.window_of_x11(&surface);
        let is_new = window.as_ref().is_none_or(|w| self.unmapped.contains(w));
        let size_is_free = window.as_ref().is_some_and(|w| self.x11_floats(w));
        // Otherwise it hears again what it has, as X11 expects.
        let answer = if is_new || size_is_free {
            rect.size = size.into();
            // It can still become a menu, which places itself.
            if window.is_none() {
                rect.loc = (x.unwrap_or(rect.loc.x), y.unwrap_or(rect.loc.y)).into();
            }
            surface.configure(rect)
        } else {
            surface.configure(None)
        };
        if let Err(error) = answer {
            tracing::debug!("cannot configure an X11 window: {error}");
        }
        if let Some(window) = window.filter(|_| size_is_free) {
            self.follow_size(&window);
        }
    }

    fn configure_notify(
        &mut self,
        _: XwmId,
        surface: X11Surface,
        _: Rectangle<i32, Logical>,
        _: Option<X11Window>,
    ) {
        if surface.is_override_redirect() {
            self.follow_menu(&surface);
        }
    }

    fn property_notify(&mut self, _: XwmId, surface: X11Surface, property: WmWindowProperty) {
        let Some(window) = self.window_of_x11(&surface) else {
            return;
        };
        match property {
            WmWindowProperty::Title | WmWindowProperty::Class => {
                self.protocols.windows.update(&window);
            }
            WmWindowProperty::NormalHints
            | WmWindowProperty::TransientFor
            | WmWindowProperty::WindowType => self.float_late(&window),
            _ => {}
        }
    }

    fn fullscreen_request(&mut self, _: XwmId, surface: X11Surface) {
        if let Some(window) = self.window_of_x11(&surface) {
            self.request_fullscreen(&window, true);
        }
    }

    fn unfullscreen_request(&mut self, _: XwmId, surface: X11Surface) {
        if let Some(window) = self.window_of_x11(&surface) {
            self.request_fullscreen(&window, false);
        }
    }

    fn resize_request(&mut self, _: XwmId, surface: X11Surface, _: u32, edge: ResizeEdge) {
        use ResizeEdge::{Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight};
        let edges = Edges {
            left: matches!(edge, Left | TopLeft | BottomLeft),
            right: matches!(edge, Right | TopRight | BottomRight),
            top: matches!(edge, Top | TopLeft | TopRight),
            bottom: matches!(edge, Bottom | BottomLeft | BottomRight),
        };
        if let Some(window) = self.window_of_x11(&surface) {
            self.drag_requested(window, Request::Resize(Some(edges)), None);
        }
    }

    fn move_request(&mut self, _: XwmId, surface: X11Surface, _: u32) {
        if let Some(window) = self.window_of_x11(&surface) {
            self.drag_requested(window, Request::Move, None);
        }
    }

    fn allow_selection_access(&mut self, _: XwmId, _: SelectionTarget) -> bool {
        self.x11_has_focus()
    }

    fn send_selection(
        &mut self,
        _: XwmId,
        target: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        let seat = &self.seat;
        let result = match target {
            SelectionTarget::Clipboard => request_data_device_client_selection(seat, mime_type, fd)
                .map_err(|error| error.to_string()),
            SelectionTarget::Primary => request_primary_client_selection(seat, mime_type, fd)
                .map_err(|error| error.to_string()),
        };
        if let Err(error) = result {
            tracing::warn!("cannot paste into an X11 program: {error}");
        }
    }

    fn new_selection(&mut self, _: XwmId, target: SelectionTarget, types: Vec<String>) {
        let (display, seat) = (&self.display, &self.seat);
        match target {
            SelectionTarget::Clipboard => set_data_device_selection(display, seat, types, ()),
            SelectionTarget::Primary => set_primary_selection(display, seat, types, ()),
        }
    }

    fn cleared_selection(&mut self, _: XwmId, target: SelectionTarget) {
        let (display, seat) = (&self.display, &self.seat);
        // Not if a Wayland program copied something since.
        match target {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(seat).is_some() {
                    clear_data_device_selection(display, seat);
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(seat).is_some() {
                    clear_primary_selection(display, seat);
                }
            }
        }
    }

    fn disconnected(&mut self, _: XwmId) {
        tracing::error!("Xwayland is gone, and X11 programs with it. `reload` starts it again");
        self.x11.display = None;
        // It still uses the window manager, so that can only go later.
        self.loop_handle.insert_idle(|state| {
            let is_x11 = |window: &&Window| window.is_x11();
            let hidden = state.scratchpads.hidden();
            let all = state
                .workspaces
                .windows()
                .chain(&state.unmapped)
                .chain(hidden);
            let gone: Vec<Window> = all.filter(is_x11).cloned().collect();
            for window in gone {
                state.unmapped.retain(|other| *other != window);
                state.unmap(&window);
            }
            state.x11 = X11 {
                // A reload can have been faster.
                display: state.x11.display,
                ..X11::default()
            };
        });
    }
}

smithay::delegate_xwayland_shell!(State);
