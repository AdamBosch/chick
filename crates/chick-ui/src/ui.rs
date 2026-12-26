//! What a program can ask of the toolkit.

use std::collections::BTreeMap;

use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::reexports::client::globals::GlobalList;
use smithay_client_toolkit::reexports::client::protocol::wl_output::WlOutput;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::seat::pointer::CursorIcon;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::LayerShell;
use smithay_client_toolkit::shm::Shm;

use crate::app::{App, Error, State};
use crate::handlers::{NoEvents, ScaleListener, Seat};
use crate::output::{self, Output, OutputId};
use crate::scale::Scale;
use crate::surface::{Fractional, LayerOptions, Margin, Surface, SurfaceId};

/// The connection to the compositor, with the program's surfaces.
pub struct Ui<A: App> {
    pub(crate) connection: Connection,
    pub(crate) queue_handle: QueueHandle<State<A>>,
    pub(crate) loop_handle: LoopHandle<'static, State<A>>,
    globals: GlobalList,

    pub(crate) registry: RegistryState,
    pub(crate) outputs: OutputState,
    pub(crate) seat_state: SeatState,
    pub(crate) seats: Vec<Seat>,
    pub(crate) compositor: CompositorState,
    pub(crate) shm: Shm,
    layer_shell: Option<LayerShell>,
    fractional: Option<(WpFractionalScaleManagerV1, WpViewporter)>,

    pub(crate) surfaces: BTreeMap<SurfaceId, Surface>,
    pub(crate) next_id: u64,
    pub(crate) exiting: bool,
    pub(crate) failure: Option<Error>,
}

impl<A: App> Ui<A> {
    pub(crate) fn new(
        connection: Connection,
        globals: GlobalList,
        queue_handle: QueueHandle<State<A>>,
        loop_handle: LoopHandle<'static, State<A>>,
    ) -> Result<Self, Error> {
        let qh = &queue_handle;
        let compositor =
            CompositorState::bind(&globals, qh).map_err(|_| Error::Unsupported("wl_compositor"))?;
        let shm = Shm::bind(&globals, qh).map_err(|_| Error::Unsupported("wl_shm"))?;
        let scale_manager = globals.bind(qh, 1..=1, NoEvents).ok();
        let viewporter = globals.bind(qh, 1..=1, NoEvents).ok();
        Ok(Self {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, qh),
            seat_state: SeatState::new(&globals, qh),
            seats: Vec::new(),
            compositor,
            shm,
            layer_shell: LayerShell::bind(&globals, qh).ok(),
            fractional: scale_manager.zip(viewporter),
            surfaces: BTreeMap::new(),
            next_id: 0,
            exiting: false,
            failure: None,
            connection,
            queue_handle,
            loop_handle,
            globals,
        })
    }

    /// Ends the program after the current callback.
    pub fn exit(&mut self) {
        self.exiting = true;
    }

    /// Ends the program and makes [`run`](crate::run) return `error`.
    pub(crate) fn fail(&mut self, error: Error) {
        self.failure.get_or_insert(error);
        self.exiting = true;
    }

    /// For adding timers, sockets and other event sources.
    pub fn loop_handle(&self) -> &LoopHandle<'static, State<A>> {
        &self.loop_handle
    }

    /// For binding protocols this crate does not cover.
    pub fn globals(&self) -> &GlobalList {
        &self.globals
    }

    pub fn queue_handle(&self) -> &QueueHandle<State<A>> {
        &self.queue_handle
    }

    /// The outputs known so far. Empty while the program is being created.
    pub fn outputs(&self) -> Vec<Output> {
        let infos = (self.outputs.outputs()).filter_map(|output| self.outputs.info(&output));
        infos.map(|info| Output::from_info(&info)).collect()
    }

    /// For protocols that work on an output.
    pub fn wl_output(&self, id: OutputId) -> Option<WlOutput> {
        let has_id = |output: &WlOutput| (self.outputs.info(output)).is_some_and(|o| o.id == id.0);
        self.outputs.outputs().find(has_id)
    }

    /// For protocols that work on a surface.
    pub fn wl_surface(&self, id: SurfaceId) -> Option<&WlSurface> {
        self.surfaces.get(&id).map(Surface::wl_surface)
    }

    /// Creates a layer-shell surface. [`App::draw`] is called when it is ready.
    ///
    /// Returns `None` if the output is gone. Without layer-shell support the
    /// program ends with [`Error::Unsupported`].
    pub fn layer_surface(&mut self, options: LayerOptions) -> Option<SurfaceId> {
        let Some(layer_shell) = &self.layer_shell else {
            self.fail(Error::Unsupported("wlr-layer-shell-unstable-v1"));
            return None;
        };
        let output = match options.output {
            Some(id) => Some(self.wl_output(id)?),
            None => None,
        };

        let qh = &self.queue_handle;
        let wl_surface = self.compositor.create_surface(qh);
        let fractional = self.fractional.as_ref().map(|(manager, viewporter)| {
            let listener = ScaleListener(wl_surface.clone());
            Fractional {
                scale: manager.get_fractional_scale(&wl_surface, qh, listener),
                viewport: viewporter.get_viewport(&wl_surface, qh, NoEvents),
            }
        });
        if options.click_through {
            // A new region is empty.
            if let Ok(region) = Region::new(&self.compositor) {
                wl_surface.set_input_region(Some(region.wl_region()));
            }
        }

        let layer = layer_shell.create_layer_surface(
            qh,
            wl_surface,
            options.layer,
            Some(options.namespace.clone()),
            output.as_ref(),
        );
        let (width, height) = options.valid_size(options.size);
        let Margin {
            top,
            right,
            bottom,
            left,
        } = options.margin;
        layer.set_anchor(options.anchor);
        layer.set_size(width, height);
        layer.set_exclusive_zone(options.exclusive_zone);
        layer.set_margin(top, right, bottom, left);
        layer.set_keyboard_interactivity(options.keyboard);
        layer.commit();

        let scale = self.first_scale(output.as_ref());
        let id = SurfaceId(self.next_id);
        self.next_id += 1;
        let surface = Surface::new(layer, options, fractional, scale);
        self.surfaces.insert(id, surface);
        Some(id)
    }

    /// The likely scale of a new surface, so that it need not be drawn twice.
    /// The compositor sends the real one later.
    fn first_scale(&self, output: Option<&WlOutput>) -> Scale {
        let info = output.and_then(|output| self.outputs.info(output));
        match info {
            Some(info) if self.fractional.is_some() => output::exact_scale(&info),
            Some(info) => Scale::from_integer(info.scale_factor),
            None => Scale::from_integer(1),
        }
    }

    /// Asks for [`App::draw`] to be called for a surface. Calling this often is
    /// fine: it draws at most once per frame, and not while hidden.
    pub fn redraw(&mut self, id: SurfaceId) {
        if let Some(surface) = self.surfaces.get_mut(&id) {
            surface.redraw();
        }
    }

    pub fn redraw_all(&mut self) {
        self.surfaces.values_mut().for_each(Surface::redraw);
    }

    /// In logical pixels. `None` until the compositor has given it a size.
    pub fn surface_size(&self, id: SurfaceId) -> Option<(u32, u32)> {
        self.surfaces.get(&id)?.size()
    }

    /// Asks for another size, with the same rules as [`LayerOptions::size`].
    /// The surface is redrawn once the compositor agrees.
    pub fn resize(&mut self, id: SurfaceId, size: (u32, u32)) {
        if let Some(surface) = self.surfaces.get_mut(&id) {
            surface.options.size = size;
            let (width, height) = surface.options.valid_size(size);
            surface.layer.set_size(width, height);
            surface.layer.commit();
        }
    }

    /// Destroys a surface.
    pub fn close(&mut self, id: SurfaceId) {
        self.surfaces.remove(&id);
        self.forget_focus(id);
    }

    /// Sets the pointer image shown over a surface.
    pub fn set_cursor(&mut self, id: SurfaceId, icon: CursorIcon) {
        let Some(surface) = self.surfaces.get_mut(&id) else {
            return;
        };
        if surface.cursor != icon {
            surface.cursor = icon;
            for seat in &self.seats {
                if seat.pointer_focus == Some(id) {
                    seat.show_cursor(&self.connection, icon);
                }
            }
        }
    }

    pub(crate) fn find_surface(&self, wl_surface: &WlSurface) -> Option<SurfaceId> {
        let mut surfaces = self.surfaces.iter();
        let found = surfaces.find(|(_, surface)| surface.wl_surface() == wl_surface);
        found.map(|(&id, _)| id)
    }

    pub(crate) fn forget_focus(&mut self, id: SurfaceId) {
        for seat in &mut self.seats {
            if seat.pointer_focus == Some(id) {
                seat.pointer_focus = None;
            }
            if seat.keyboard_focus == Some(id) {
                seat.keyboard_focus = None;
                seat.held = None;
            }
        }
    }

    pub(crate) fn has_fractional_scale(&self) -> bool {
        self.fractional.is_some()
    }
}
