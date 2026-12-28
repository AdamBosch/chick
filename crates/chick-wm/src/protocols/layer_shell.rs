//! Bars, wallpapers, launchers and notifications.

use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::LayerSurface;
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::shell::wlr_layer::{
    Anchor, ExclusiveZone, KeyboardInteractivity, Layer as Level, LayerSurface as RawSurface,
    LayerSurfaceCachedState, WlrLayerShellHandler, WlrLayerShellState,
};
use smithay::wayland::shell::xdg::PopupSurface;

use crate::layout::{Edges, Rect, Request, Zone, arrange_layers};
use crate::state::State;

/// Far more than any screen, but safe to calculate with.
const LIMIT: i32 = 1 << 20;

pub struct Layer {
    pub surface: LayerSurface,
    pub output: Output,
    pub level: Level,
    pub rect: Rect,
    /// Whether it has something to show.
    pub mapped: bool,
    keyboard: KeyboardInteractivity,
    request: Request,
    /// Whether it asked for its size, by a commit without a picture.
    started: bool,
    /// Whether it needs an answer to that, even if it has this size already.
    waiting: bool,
}

impl Layer {
    pub fn wl_surface(&self) -> &WlSurface {
        self.surface.wl_surface()
    }

    /// Takes all keys while it is visible, like a launcher.
    fn takes_keyboard(&self) -> bool {
        let front = matches!(self.level, Level::Top | Level::Overlay);
        front && self.keyboard == KeyboardInteractivity::Exclusive
    }

    /// Whether windows are in front of it.
    pub fn is_behind(&self) -> bool {
        matches!(self.level, Level::Background | Level::Bottom)
    }

    /// Can have the keyboard after a click.
    pub fn accepts_keyboard(&self) -> bool {
        self.keyboard != KeyboardInteractivity::None
    }

    /// A fullscreen window is in front of most layers. But something that takes
    /// the keyboard has to be visible.
    pub fn is_visible(&self, fullscreen: bool) -> bool {
        self.mapped && (!fullscreen || self.level == Level::Overlay || self.takes_keyboard())
    }
}

fn request(state: &LayerSurfaceCachedState) -> Request {
    let limit = |value: i32| value.clamp(-LIMIT, LIMIT);
    let margin = state.margin;
    Request {
        anchor: Edges {
            left: state.anchor.contains(Anchor::LEFT),
            right: state.anchor.contains(Anchor::RIGHT),
            top: state.anchor.contains(Anchor::TOP),
            bottom: state.anchor.contains(Anchor::BOTTOM),
        },
        size: (state.size.w.clamp(0, LIMIT), state.size.h.clamp(0, LIMIT)),
        margin: [margin.left, margin.right, margin.top, margin.bottom].map(limit),
        zone: match state.exclusive_zone {
            ExclusiveZone::Exclusive(amount) => {
                Zone::Reserve(i32::try_from(amount).unwrap_or(LIMIT).min(LIMIT))
            }
            ExclusiveZone::Neutral => Zone::Avoid,
            ExclusiveZone::DontCare => Zone::Ignore,
        },
    }
}

/// The visible ones on a level of an output, from front to back.
pub fn visible_on<'a>(
    layers: &'a [Layer],
    output: &'a Output,
    level: Level,
    fullscreen: bool,
) -> impl Iterator<Item = &'a Layer> {
    let layers = layers.iter().rev();
    layers.filter(move |layer| {
        layer.level == level && layer.output == *output && layer.is_visible(fullscreen)
    })
}

impl State {
    pub fn layer_of(&self, surface: &WlSurface) -> Option<&Layer> {
        let mut layers = self.layers.iter();
        layers.find(|layer| layer.wl_surface() == surface)
    }

    /// The one that gets the keys instead of a window.
    pub fn layer_with_keyboard(&self) -> Option<&Layer> {
        let focused = self.focused_screen();
        // The output with the focus comes first.
        let mut front = focused.into_iter().chain(&self.screens).flat_map(|screen| {
            let fullscreen = screen.has_fullscreen();
            [Level::Overlay, Level::Top]
                .into_iter()
                .flat_map(move |level| visible_on(&self.layers, &screen.output, level, fullscreen))
        });
        front.find(|layer| layer.takes_keyboard()).or_else(|| {
            let layer = self.layer_of(self.clicked_layer.as_ref()?)?;
            let screen = self.screen_of(&layer.output)?;
            let possible = layer.accepts_keyboard() && layer.is_visible(screen.has_fullscreen());
            possible.then_some(layer)
        })
    }

    /// Puts all layers in their place. The rest is for windows.
    pub fn arrange_layers(&mut self) {
        for screen in &mut self.screens {
            let output = &screen.output;
            let ours = |layer: &Layer| layer.started && layer.output == *output;
            let requests: Vec<Request> = self
                .layers
                .iter()
                .filter(|layer| ours(layer))
                .map(|layer| layer.request)
                .collect();
            let size = Rect::new(0, 0, screen.rect.w, screen.rect.h);
            let (places, area) = arrange_layers(size, &requests);
            screen.area = area;
            let layers = self.layers.iter_mut().filter(|layer| ours(layer));
            for (layer, rect) in layers.zip(places) {
                layer.rect = rect.moved_by(screen.rect);
                let surface = layer.surface.layer_surface();
                surface.with_pending_state(|state| state.size = Some((rect.w, rect.h).into()));
                if std::mem::take(&mut layer.waiting) {
                    surface.send_configure();
                } else {
                    surface.send_pending_configure();
                }
            }
        }
    }

    pub(super) fn on_layer_commit(&mut self, surface: &WlSurface) {
        let mut layers = self.layers.iter_mut();
        let Some(layer) = layers.find(|layer| layer.wl_surface() == surface) else {
            return;
        };
        let state = layer.surface.cached_state();
        let has_buffer = with_renderer_surface_state(surface, |state| state.buffer().is_some());
        let has_buffer = has_buffer.unwrap_or(false);
        if has_buffer && !layer.surface.layer_surface().ensure_configured() {
            return;
        }

        let before = (layer.request, layer.level, layer.keyboard);
        let was = (layer.started, layer.mapped);
        layer.request = request(&state);
        layer.level = state.layer;
        layer.keyboard = state.keyboard_interactivity;
        // Without its picture it starts from the beginning, with another commit.
        layer.started = has_buffer || !layer.mapped;
        layer.mapped = has_buffer;
        layer.waiting = layer.started && !was.0 && !has_buffer;
        let now = (layer.started, layer.mapped);
        let changed = before != (layer.request, layer.level, layer.keyboard) || was != now;
        if layer.mapped && !was.1 {
            layer.output.enter(surface);
        }
        if changed {
            self.arrange();
        }
    }
}

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.protocols.layer_shell
    }

    fn new_layer_surface(
        &mut self,
        surface: RawSurface,
        output: Option<WlOutput>,
        level: Level,
        namespace: String,
    ) {
        let output = match output {
            Some(output) => Output::from_resource(&output),
            None => self.focused_screen().map(|screen| screen.output.clone()),
        };
        let Some(output) = output.filter(|output| self.screen_of(output).is_some()) else {
            // It was unplugged a moment ago.
            return surface.send_close();
        };
        self.layers.push(Layer {
            output,
            surface: LayerSurface::new(surface, namespace),
            level,
            rect: Rect::default(),
            mapped: false,
            keyboard: KeyboardInteractivity::None,
            request: request(&LayerSurfaceCachedState::default()),
            started: false,
            waiting: false,
        });
    }

    fn new_popup(&mut self, _parent: RawSurface, popup: PopupSurface) {
        // Its parent was not known before.
        self.place_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: RawSurface) {
        self.layers
            .retain(|layer| layer.wl_surface() != surface.wl_surface());
        self.arrange();
    }
}

smithay::delegate_layer_shell!(State);
