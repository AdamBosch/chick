//! What to draw.

use chick_common::theme::{Color, Colors};
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::utils::CropRenderElement;
use smithay::backend::renderer::element::{Element as _, Kind};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::{PopupManager, Window};
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale};
use smithay::wayland::compositor::with_states;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::Layer as Level;

use crate::cursor::CursorPicture;
use crate::layout::Rect;
use crate::protocols::layer_shell::{Layer, visible_on};
use crate::protocols::session_lock::Lock;
use crate::screen::{Placed, Screen, windows_on};
use crate::xwayland::menu_rect;

type Surface = WaylandSurfaceRenderElement<GlesRenderer>;

smithay::backend::renderer::element::render_elements! {
    pub Element<=GlesRenderer>;
    Surface = Surface,
    Cropped = CropRenderElement<Surface>,
    Border = CropRenderElement<SolidColorRenderElement>,
    Picture = MemoryRenderBufferRenderElement<GlesRenderer>,
}

/// The renderer wants colours multiplied by their alpha.
pub fn color(color: Color) -> Color32F {
    let part = |value: u8| f32::from(value) / 255.0;
    let alpha = part(color.a);
    Color32F::new(
        part(color.r) * alpha,
        part(color.g) * alpha,
        part(color.b) * alpha,
        alpha,
    )
}

/// What is behind everything.
pub fn background(lock: Option<&Lock>, fullscreen: bool, colors: &Colors) -> Color32F {
    match lock {
        // Nobody is there to unlock it.
        Some(lock) if !lock.is_held() => color(colors.urgent),
        Some(_) => color(colors.background),
        // Around a fullscreen window that is smaller than the screen.
        None if fullscreen => Color32F::BLACK,
        None => color(colors.background),
    }
}

/// What can be seen on one output.
pub struct Scene<'a> {
    pub screens: &'a [Screen],
    pub screen: &'a Screen,
    pub layers: &'a [Layer],
    /// Of X11 programs.
    pub menus: &'a [Window],
    /// Hides everything else.
    pub lock: Option<&'a Lock>,
    pub cursor: &'a CursorImageStatus,
    /// The picture for a cursor that no client draws, if the backend does not
    /// show it in another way.
    pub named_cursor: Option<&'a CursorPicture>,
    pub pointer: Point<f64, Logical>,
    /// The part of the picture that belongs to this output.
    pub region: Rectangle<i32, Physical>,
}

impl Scene<'_> {
    fn scale(&self) -> Scale<f64> {
        let scale = self.screen.output.current_scale();
        scale.fractional_scale().into()
    }

    /// From front to back.
    pub fn elements(&self, renderer: &mut GlesRenderer) -> Vec<Element> {
        let fullscreen = self.screen.has_fullscreen();
        let layers = |level| visible_on(self.layers, &self.screen.output, level, fullscreen);
        let windows = || windows_on(self.screens, self.screen);

        let mut elements = self.cursor_elements(renderer);
        if let Some(lock) = self.lock {
            if let Some(surface) = lock.surface_on(&self.screen.output) {
                let corner = self.region.loc;
                self.surface_elements(
                    surface,
                    corner,
                    Kind::Unspecified,
                    self.region,
                    renderer,
                    &mut elements,
                );
            }
            return elements;
        }
        for layer in layers(Level::Overlay) {
            self.popup_elements(layer.wl_surface(), layer.rect, renderer, &mut elements);
        }
        for layer in layers(Level::Overlay) {
            self.layer_elements(layer, renderer, &mut elements);
        }
        for layer in layers(Level::Top) {
            self.popup_elements(layer.wl_surface(), layer.rect, renderer, &mut elements);
        }
        for menu in self.menus {
            let rect = menu_rect(menu);
            if let Some(surface) = menu.wl_surface()
                && self.screen.rect.overlaps(rect)
            {
                self.surface_elements(
                    &surface,
                    self.locate((rect.x, rect.y).into()),
                    Kind::Unspecified,
                    self.region,
                    renderer,
                    &mut elements,
                );
            }
        }
        // A menu can be larger than its window, and is on top of all of them.
        for placed in windows() {
            if let Some(surface) = placed.window.wl_surface() {
                self.popup_elements(&surface, placed.content(), renderer, &mut elements);
            }
        }
        for layer in layers(Level::Top) {
            self.layer_elements(layer, renderer, &mut elements);
        }
        for placed in windows() {
            self.window_elements(placed, renderer, &mut elements);
        }
        let below = || layers(Level::Bottom).chain(layers(Level::Background));
        for layer in below() {
            self.popup_elements(layer.wl_surface(), layer.rect, renderer, &mut elements);
        }
        for layer in below() {
            self.layer_elements(layer, renderer, &mut elements);
        }
        elements
    }

    /// Where something is in the picture.
    fn locate(&self, position: Point<i32, Logical>) -> Point<i32, Physical> {
        let corner = Point::from((self.screen.rect.x, self.screen.rect.y));
        (position - corner).to_physical_precise_round(self.scale()) + self.region.loc
    }

    fn locate_rect(&self, rect: Rect) -> Rectangle<i32, Physical> {
        let start = self.locate((rect.x, rect.y).into());
        let end = self.locate((rect.x + rect.w, rect.y + rect.h).into());
        Rectangle::from_extremities(start, end)
    }

    /// Adds a surface and what belongs to it, without the parts outside of `crop`.
    fn surface_elements(
        &self,
        surface: &WlSurface,
        location: Point<i32, Physical>,
        kind: Kind,
        crop: Rectangle<i32, Physical>,
        renderer: &mut GlesRenderer,
        elements: &mut Vec<Element>,
    ) {
        let scale = self.scale();
        let surfaces: Vec<Surface> =
            render_elements_from_surface_tree(renderer, surface, location, scale, 1.0, kind);
        for surface in surfaces {
            if crop.contains_rect(surface.geometry(scale)) {
                elements.push(surface.into());
            } else if let Some(part) = CropRenderElement::from_element(surface, scale, crop) {
                elements.push(part.into());
            }
        }
    }

    fn layer_elements(
        &self,
        layer: &Layer,
        renderer: &mut GlesRenderer,
        elements: &mut Vec<Element>,
    ) {
        self.surface_elements(
            layer.wl_surface(),
            self.locate((layer.rect.x, layer.rect.y).into()),
            Kind::Unspecified,
            self.region,
            renderer,
            elements,
        );
    }

    fn cursor_elements(&self, renderer: &mut GlesRenderer) -> Vec<Element> {
        let mut elements = Vec::new();
        let corner = Point::<i32, Logical>::from((self.screen.rect.x, self.screen.rect.y));
        let locate = |hotspot: Point<f64, Logical>| {
            let position = self.pointer - corner.to_f64() - hotspot;
            position.to_physical(self.scale()) + self.region.loc.to_f64()
        };
        match (self.cursor, self.named_cursor) {
            (CursorImageStatus::Surface(surface), _) => {
                let hotspot = with_states(surface, |states| {
                    let data = states.data_map.get::<CursorImageSurfaceData>();
                    data.and_then(|data| data.lock().ok().map(|data| data.hotspot))
                });
                let location = locate(hotspot.unwrap_or_default().to_f64()).to_i32_round();
                self.surface_elements(
                    surface,
                    location,
                    Kind::Cursor,
                    self.region,
                    renderer,
                    &mut elements,
                );
            }
            (CursorImageStatus::Named(_), Some(picture)) => {
                let element = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    locate(picture.hotspot).to_i32_round::<i32>().to_f64(),
                    &picture.buffer,
                    None,
                    None,
                    None,
                    Kind::Cursor,
                );
                match element {
                    Ok(element) => {
                        if self.region.overlaps(element.geometry(self.scale())) {
                            elements.push(element.into());
                        }
                    }
                    Err(error) => tracing::warn!("cannot draw the cursor: {error}"),
                }
            }
            _ => {}
        }
        elements
    }

    fn popup_elements(
        &self,
        surface: &WlSurface,
        content: Rect,
        renderer: &mut GlesRenderer,
        elements: &mut Vec<Element>,
    ) {
        for (popup, offset) in PopupManager::popups_for_surface(surface) {
            let location: Point<i32, Logical> =
                Point::from((content.x, content.y)) + offset - popup.geometry().loc;
            self.surface_elements(
                popup.wl_surface(),
                self.locate(location),
                Kind::Unspecified,
                self.region,
                renderer,
                elements,
            );
        }
    }

    fn window_elements(
        &self,
        placed: &Placed,
        renderer: &mut GlesRenderer,
        elements: &mut Vec<Element>,
    ) {
        let Some(surface) = placed.window.wl_surface() else {
            return;
        };
        let content = placed.content();
        // A window can be larger than it was told to be.
        if let Some(crop) = self.locate_rect(content).intersection(self.region) {
            self.surface_elements(
                &surface,
                self.locate(placed.origin()),
                Kind::Unspecified,
                crop,
                renderer,
                elements,
            );
        }

        if placed.border_width == 0 {
            return;
        }
        let rect = placed.rect;
        let corners = [
            (rect.x, rect.y),
            (rect.x, content.y + content.h),
            (rect.x, content.y),
            (content.x + content.w, content.y),
        ];
        let scale = self.scale();
        for (buffer, corner) in placed.border.iter().zip(corners) {
            let element = SolidColorRenderElement::from_buffer(
                buffer,
                self.locate(corner.into()),
                scale,
                1.0,
                Kind::Unspecified,
            );
            let part = CropRenderElement::from_element(element, scale, self.region);
            elements.extend(part.map(Element::from));
        }
    }
}
