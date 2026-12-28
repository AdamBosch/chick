//! The Wayland protocols that clients can use.

pub mod capture;
pub mod gamma;
mod idle;
pub mod layer_shell;
pub mod session_lock;
pub mod windows;
mod workspaces;
mod xdg_shell;

use std::os::fd::OwnedFd;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::input::keyboard::LedState;
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::WmCapabilities;
use smithay::reexports::wayland_server::backend::ClientData;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, get_parent, is_sync_subsurface,
};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::dmabuf::{
    DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
};
use smithay::wayland::foreign_toplevel_list::ForeignToplevelListState;
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::idle_notify::IdleNotifierState;
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::pointer_constraints::PointerConstraintsState;
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
    set_data_device_focus,
};
use smithay::wayland::selection::ext_data_control::{DataControlHandler, DataControlState};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::session_lock::SessionLockManagerState;
use smithay::wayland::shell::wlr_layer::WlrLayerShellState;
use smithay::wayland::shell::xdg::XdgShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::XWaylandClientData;

use crate::backend::Backend;
use crate::input::focus::Focus;
use crate::state::State;
use capture::CaptureState;
use gamma::GammaState;
use windows::WindowList;
use workspaces::WorkspaceState;

/// What Smithay remembers for each protocol.
pub struct Protocols {
    compositor: CompositorState,
    shm: ShmState,
    dmabuf: DmabufState,
    xdg_shell: XdgShellState,
    layer_shell: WlrLayerShellState,
    pub xwayland_shell: XWaylandShellState,
    data_device: DataDeviceState,
    primary_selection: PrimarySelectionState,
    data_control: DataControlState,
    session_lock: SessionLockManagerState,
    idle: IdleNotifierState<State>,
    /// Surfaces that want to keep the screen on.
    inhibitors: Vec<WlSurface>,
    pub workspaces: WorkspaceState,
    pub windows: WindowList,
    pub gamma: GammaState,
    pub capture: CaptureState,
}

impl Protocols {
    pub fn new(
        display: &DisplayHandle,
        loop_handle: &LoopHandle<'static, State>,
        backend: &mut Backend,
    ) -> Self {
        // These exist as long as the display. There is nothing to remember.
        OutputManagerState::new_with_xdg_output::<State>(display);
        XdgDecorationState::new::<State>(display);
        CursorShapeManagerState::new::<State>(display);
        ViewporterState::new::<State>(display);
        IdleInhibitManagerState::new::<State>(display);
        PointerConstraintsState::new::<State>(display);
        RelativePointerManagerState::new::<State>(display);
        let primary_selection = PrimarySelectionState::new::<State>(display);
        Self {
            compositor: CompositorState::new::<State>(display),
            shm: ShmState::new::<State>(display, Vec::new()),
            dmabuf: dmabuf(display, backend),
            // Clients can leave out their buttons for the others.
            xdg_shell: XdgShellState::new_with_capabilities::<State>(
                display,
                [WmCapabilities::Fullscreen],
            ),
            layer_shell: WlrLayerShellState::new::<State>(display),
            // Only Xwayland sees it.
            xwayland_shell: XWaylandShellState::new::<State>(display),
            data_device: DataDeviceState::new::<State>(display),
            data_control: DataControlState::new::<State, _>(
                display,
                Some(&primary_selection),
                |_| true,
            ),
            primary_selection,
            session_lock: SessionLockManagerState::new::<State, _>(display, |_| true),
            idle: IdleNotifierState::new(display, loop_handle.clone()),
            inhibitors: Vec::new(),
            workspaces: WorkspaceState::new(display),
            windows: WindowList::new(ForeignToplevelListState::new::<State>(display)),
            gamma: GammaState::new(display),
            capture: CaptureState::new(display),
        }
    }
}

/// Lets clients draw with the GPU. Without it, they are slow but work.
fn dmabuf(display: &DisplayHandle, backend: &mut Backend) -> DmabufState {
    let mut state = DmabufState::new();
    let (formats, device) = backend.dmabuf_formats();
    let feedback = device.map(|device| DmabufFeedbackBuilder::new(device, formats.clone()).build());
    match feedback {
        Some(Ok(feedback)) => {
            state.create_global_with_default_feedback::<State>(display, &feedback);
        }
        other => {
            if let Some(Err(error)) = other {
                tracing::warn!("cannot tell clients about the GPU: {error}");
            }
            state.create_global::<State>(display, formats);
        }
    }
    state
}

/// What belongs to a client.
#[derive(Default)]
pub struct ClientState {
    compositor: CompositorClientState,
}

impl ClientData for ClientState {}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.protocols.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(state) = client.get_data::<XWaylandClientData>() {
            return &state.compositor_state;
        }
        let state = client.get_data::<ClientState>();
        // The trait leaves no other way. Clients have no influence on this.
        &state.expect("every client is added with this").compositor
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        if is_sync_subsurface(surface) {
            // It changes together with its parent.
            return;
        }
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if let Some(window) = self.window_of(&root) {
            window.on_commit();
            self.forget_looks(Some(&root));
            if root == *surface {
                self.on_window_commit(&window);
            }
            self.redraw_surface(&root, Some(&window));
        } else {
            self.forget_looks(Some(&root));
            self.redraw_surface(&root, None);
        }
        if root == *surface {
            self.on_layer_commit(surface);
        }
        self.on_popup_commit(surface);
    }

    fn destroyed(&mut self, _: &WlSurface) {
        // It can have been part of a window, but no longer knows of which one.
        self.forget_looks(None);
        self.backend.queue_redraw();
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.protocols.shm
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.protocols.dmabuf
    }

    fn dmabuf_imported(&mut self, _: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if self.backend.import_dmabuf(&dmabuf) {
            // Fails if the client is gone.
            let _ = notifier.successful::<Self>();
        } else {
            notifier.failed();
        }
    }
}

impl SeatHandler for State {
    type KeyboardFocus = Focus;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&Focus>) {
        let surface = focused.and_then(|focus| focus.wl_surface());
        let client = surface.and_then(|surface| surface.client());
        set_data_device_focus(&self.display, seat, client.clone());
        set_primary_focus(&self.display, seat, client);
    }

    fn led_state_changed(&mut self, _seat: &Seat<Self>, leds: LedState) {
        self.backend.set_leds(leds);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.set_cursor(image);
    }
}

// Only here because the cursor shape protocol also covers tablets.
impl TabletSeatHandler for State {}

impl OutputHandler for State {
    fn output_bound(&mut self, output: Output, bound: WlOutput) {
        self.protocols.workspaces.output_bound(&output, &bound);
    }
}

impl SelectionHandler for State {
    type SelectionUserData = ();

    fn new_selection(
        &mut self,
        target: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        self.offer_to_x11(target, source.map(|source| source.mime_types()));
    }

    fn send_selection(
        &mut self,
        target: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        _data: &(),
    ) {
        // Everything that Wayland programs copied is sent by themselves.
        self.paste_from_x11(target, mime_type, fd);
    }
}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.protocols.data_device
    }
}

impl ClientDndGrabHandler for State {}
impl ServerDndGrabHandler for State {}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.protocols.primary_selection
    }
}

impl DataControlHandler for State {
    fn data_control_state(&self) -> &DataControlState {
        &self.protocols.data_control
    }
}

smithay::delegate_compositor!(State);
smithay::delegate_cursor_shape!(State);
smithay::delegate_data_device!(State);
smithay::delegate_dmabuf!(State);
smithay::delegate_ext_data_control!(State);
smithay::delegate_output!(State);
smithay::delegate_primary_selection!(State);
smithay::delegate_seat!(State);
smithay::delegate_shm!(State);
smithay::delegate_viewporter!(State);
