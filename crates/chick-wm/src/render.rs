//! What to draw.

use std::time::Duration;

use chick_common::theme::{Color, Colors};
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::texture::TextureRenderElement;
use smithay::backend::renderer::element::utils::{
    CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::{Element as _, Kind};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::desktop::{PopupManager, Window};
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale, Size};
use smithay::wayland::compositor::with_states;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::Layer as Level;

use crate::blur::BackdropElement;
use crate::cursor::CursorPicture;
use crate::label;
use crate::layout::Rect;
use crate::motion::{Closing, Look};
use crate::protocols::layer_shell::{Layer, visible_on};
use crate::protocols::session_lock::Lock;
use crate::screen::{Placed, Screen, looks_on};
use crate::shapes::{Border, BorderElement, Rounded, Shaders, Shape};
use crate::xwayland::menu_rect;

type Surface = WaylandSurfaceRenderElement<GlesRenderer>;
type Resized<E> = RelocateRenderElement<RescaleRenderElement<CropRenderElement<E>>>;

smithay::backend::renderer::element::render_elements! {
    pub Element<=GlesRenderer>;
    Surface = Surface,
    Cropped = CropRenderElement<Surface>,
    Resized = Resized<Surface>,
    Rounded = Rounded<Resized<Surface>>,
    Closing = Resized<TextureRenderElement<GlesTexture>>,
    RoundedClosing = Rounded<Resized<TextureRenderElement<GlesTexture>>>,
    Border = CropRenderElement<BorderElement>,
    Backdrop = BackdropElement,
    RoundedBackdrop = Rounded<BackdropElement>,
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
    /// The moment to show, for what moves.
    pub now: Duration,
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
        let windows = || looks_on(self.screens, self.screen, self.now);
        let shaders = Shaders::get(renderer);
        let shaders = shaders.as_ref();

        let mut elements = self.cursor_elements(renderer);
        // Most windows have a surface, a border and what is behind them.
        elements.reserve(3 * self.screen.placed.len() + self.layers.len());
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
        for (placed, look) in windows() {
            // In the overview, they would be too large.
            if placed.card.is_none()
                && let Some(surface) = placed.window.wl_surface()
            {
                let content = placed.content_in(look.rect);
                self.popup_elements(&surface, content, renderer, &mut elements);
            }
        }
        for layer in layers(Level::Top) {
            self.layer_elements(layer, renderer, &mut elements);
        }
        for closing in &self.screen.closing {
            self.closing_elements(closing, shaders, &mut elements);
        }
        if self.screen.overview.is_some() {
            for (placed, look) in windows() {
                self.label_element(placed, look, renderer, &mut elements);
            }
        }
        for (placed, look) in windows() {
            self.window_elements(placed, look, shaders, renderer, &mut elements);
        }
        for layer in layers(Level::Bottom).chain(layers(Level::Background)) {
            self.popup_elements(layer.wl_surface(), layer.rect, renderer, &mut elements);
        }
        elements.extend(self.wallpaper(renderer));
        elements
    }

    /// What is behind all windows.
    pub fn wallpaper(&self, renderer: &mut GlesRenderer) -> Vec<Element> {
        let fullscreen = self.screen.has_fullscreen();
        let mut elements = Vec::new();
        for level in [Level::Bottom, Level::Background] {
            for layer in visible_on(self.layers, &self.screen.output, level, fullscreen) {
                self.layer_elements(layer, renderer, &mut elements);
            }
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

    /// The letter in the middle of a window.
    fn label_element(
        &self,
        placed: &Placed,
        look: Look,
        renderer: &mut GlesRenderer,
        elements: &mut Vec<Element>,
    ) {
        let label = placed.card.as_ref().and_then(|card| card.label.as_ref());
        let Some(label) = label else {
            return;
        };
        let size = Size::<i32, Logical>::from(label::SIZE);
        let size = size.to_physical_precise_round::<_, i32>(self.scale());
        let corner = middle(self.locate_rect(look.rect)) - size.downscale(2).to_point();
        let element = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            corner.to_f64(),
            &label.buffer,
            Some(look.alpha),
            None,
            None,
            Kind::Unspecified,
        );
        match element {
            Ok(element) => elements.push(element.into()),
            Err(error) => tracing::warn!("cannot draw a letter: {error}"),
        }
    }

    fn window_elements(
        &self,
        placed: &Placed,
        look: Look,
        shaders: Option<&Shaders>,
        renderer: &mut GlesRenderer,
        elements: &mut Vec<Element>,
    ) {
        let Some(surface) = placed.window.wl_surface() else {
            return;
        };
        let frame = self.frame(look, &placed.border, placed.content_in(look.rect));
        let origin = self.locate(placed.origin_in(look.rect));
        let scale = self.scale();
        let surfaces: Vec<Surface> = render_elements_from_surface_tree(
            renderer,
            &surface,
            origin,
            scale,
            look.alpha,
            Kind::Unspecified,
        );
        for surface in surfaces {
            let geometry = surface.geometry(scale);
            // A window can be larger than it was told to be.
            if look.zoom == 1.0 && frame.crop.contains_rect(geometry) && !frame.shape.cuts(geometry)
            {
                // The screen may be able to show it directly.
                elements.push(surface.into());
                continue;
            }
            let Some(part) = frame.fit(surface, scale) else {
                continue;
            };
            elements.push(match shaders {
                Some(shaders) if frame.shape.cuts(part.geometry(scale)) => {
                    Rounded::new(part, frame.shape, shaders).into()
                }
                _ => part.into(),
            });
        }
        if !placed.opaque {
            self.backdrop_element(&placed.border, look, &frame, shaders, elements);
        }
        self.border_element(&placed.border, look, shaders, elements);
    }

    fn closing_elements(
        &self,
        closing: &Closing,
        shaders: Option<&Shaders>,
        elements: &mut Vec<Element>,
    ) {
        let look = closing.look(self.now);
        let width = closing.border.width;
        let content = look.rect.shrink(width, width);
        let frame = self.frame(look, &closing.border, content);
        let origin = Point::from((content.x, content.y)) - closing.geometry.loc;
        let scale = self.scale();
        for (id, part) in &closing.parts {
            let place = self.locate(origin + part.offset);
            let texture = TextureRenderElement::from_static_texture(
                id.clone(),
                part.context.clone(),
                place.to_f64(),
                part.texture.clone(),
                part.scale,
                part.transform,
                Some(look.alpha),
                Some(part.src),
                Some(part.size),
                None,
                Kind::Unspecified,
            );
            let Some(texture) = frame.fit(texture, scale) else {
                continue;
            };
            elements.push(match shaders {
                Some(shaders) if frame.shape.cuts(texture.geometry(scale)) => {
                    Rounded::new(texture, frame.shape, shaders).into()
                }
                _ => texture.into(),
            });
        }
        if !closing.opaque {
            self.backdrop_element(&closing.border, look, &frame, shaders, elements);
        }
        self.border_element(&closing.border, look, shaders, elements);
    }

    fn backdrop_element(
        &self,
        border: &Border,
        look: Look,
        frame: &Frame,
        shaders: Option<&Shaders>,
        elements: &mut Vec<Element>,
    ) {
        let part = frame.shape.rect.intersection(self.region);
        let (Some(backdrop), Some(id), Some(part), Some(shaders)) =
            (&self.screen.backdrop, &border.backdrop, part, shaders)
        else {
            return;
        };
        if self.screen.has_fullscreen() {
            return;
        }
        let element = backdrop.element(id.clone(), part, self.region.loc, look.alpha);
        elements.extend(element.map(|element| match frame.shape.cuts(part) {
            true => Rounded::new(element, frame.shape, shaders).into(),
            false => Element::from(element),
        }));
    }

    fn border_element(
        &self,
        border: &Border,
        look: Look,
        shaders: Option<&Shaders>,
        elements: &mut Vec<Element>,
    ) {
        if border.width == 0 {
            return;
        }
        let rect = self.locate_rect(look.rect);
        let rect = zoomed(rect, middle(rect), look.zoom);
        let scale = self.scale();
        // The line keeps its width, or it would be too thin to see in the overview.
        let element = border.element(rect, scale.x, look.alpha, shaders);
        let part = element.and_then(|e| CropRenderElement::from_element(e, scale, self.region));
        elements.extend(part.map(Element::from));
    }

    /// What the parts of a window have to fit in.
    fn frame(&self, look: Look, border: &Border, content: Rect) -> Frame {
        let outer = self.locate_rect(look.rect);
        let origin = middle(outer);
        let inside = look.rect.shrink(border.width, border.width);
        let content = self.locate_rect(content);
        let mut rect = zoomed(content, origin, look.zoom);
        if look.zoom != 1.0 && content == self.locate_rect(inside) {
            // The border keeps its width, and nothing may show between the two.
            let outer = zoomed(outer, origin, look.zoom);
            let width = f64::from(border.width) * self.scale().x;
            let width = (width.round() as i32).clamp(0, outer.size.w.min(outer.size.h).max(0) / 2);
            rect.loc = outer.loc + Point::from((width, width));
            rect.size = outer.size - Size::from((2 * width, 2 * width));
        }
        let part = |now: i32, before: i32| f64::from(now) / f64::from(before.max(1));
        let zoom = Scale {
            x: part(rect.size.w, content.size.w),
            y: part(rect.size.h, content.size.h),
        };
        // What ends up in the region.
        let region = match look.zoom {
            zoom if zoom > 0.0 => zoomed(self.region, origin, 1.0 / zoom),
            _ => self.region,
        };
        Frame {
            crop: content.intersection(region).unwrap_or_default(),
            from: content.loc,
            zoom,
            shape: Shape {
                rect,
                radius: f64::from(border.inner_radius()) * self.scale().x,
            },
        }
    }
}

struct Frame {
    /// Before zooming.
    crop: Rectangle<i32, Physical>,
    /// This corner goes to the one of `shape`.
    from: Point<i32, Physical>,
    zoom: Scale<f64>,
    shape: Shape,
}

impl Frame {
    /// `None` if nothing is left of it.
    fn fit<E: smithay::backend::renderer::element::Element>(
        &self,
        element: E,
        scale: Scale<f64>,
    ) -> Option<Resized<E>> {
        let part = CropRenderElement::from_element(element, scale, self.crop)?;
        let part = RescaleRenderElement::from_element(part, self.from, self.zoom);
        let by = self.shape.rect.loc - self.from;
        Some(RelocateRenderElement::from_element(
            part,
            by,
            Relocate::Relative,
        ))
    }
}

fn middle(rect: Rectangle<i32, Physical>) -> Point<i32, Physical> {
    rect.loc + rect.size.downscale(2).to_point()
}

fn zoomed(
    rect: Rectangle<i32, Physical>,
    origin: Point<i32, Physical>,
    zoom: f64,
) -> Rectangle<i32, Physical> {
    let loc = (rect.loc - origin).to_f64().upscale(zoom).to_i32_round();
    let size = rect.size.to_f64().upscale(zoom).to_i32_round();
    Rectangle::new(loc + origin, size)
}
