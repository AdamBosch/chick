//! What to draw.

use chick_common::theme::Color;
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::utils::CropRenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::desktop::PopupManager;
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::utils::{Logical, Physical, Point, Rectangle, Scale};
use smithay::wayland::compositor::with_states;
use smithay::wayland::seat::WaylandFocus;

use crate::layout::Rect;
use crate::state::Placed;

type Surface = WaylandSurfaceRenderElement<GlesRenderer>;

smithay::backend::renderer::element::render_elements! {
    pub Element<=GlesRenderer>;
    Surface = Surface,
    Cropped = CropRenderElement<Surface>,
    Solid = SolidColorRenderElement,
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

/// The parts of the state that can be seen.
pub struct Scene<'a> {
    pub scale: Scale<f64>,
    pub area: Rect,
    pub border: i32,
    pub placed: &'a [Placed],
    pub cursor: &'a CursorImageStatus,
    pub pointer: Point<f64, Logical>,
}

impl Scene<'_> {
    /// From front to back.
    pub fn elements(&self, renderer: &mut GlesRenderer) -> Vec<Element> {
        let visible = || self.placed.iter().filter(|p| self.area.overlaps(p.rect));

        let mut elements = self.cursor_elements(renderer);
        for placed in visible() {
            self.popup_elements(placed, renderer, &mut elements);
        }
        for placed in visible() {
            self.window_elements(placed, renderer, &mut elements);
        }
        elements
    }

    /// Only for cursors drawn by a client. The backend shows the others.
    fn cursor_elements(&self, renderer: &mut GlesRenderer) -> Vec<Element> {
        let CursorImageStatus::Surface(surface) = self.cursor else {
            return Vec::new();
        };
        let hotspot = with_states(surface, |states| {
            let data = states.data_map.get::<CursorImageSurfaceData>();
            data.and_then(|data| data.lock().ok().map(|data| data.hotspot))
        });
        let location = self.pointer - hotspot.unwrap_or_default().to_f64();
        let location = location.to_physical(self.scale).to_i32_round();
        render_elements_from_surface_tree(
            renderer,
            surface,
            location,
            self.scale,
            1.0,
            Kind::Cursor,
        )
    }

    fn popup_elements(
        &self,
        placed: &Placed,
        renderer: &mut GlesRenderer,
        elements: &mut Vec<Element>,
    ) {
        let Some(surface) = placed.window.wl_surface() else {
            return;
        };
        let content = placed.rect.shrink(self.border, self.border);
        for (popup, offset) in PopupManager::popups_for_surface(&surface) {
            let location: Point<i32, Logical> =
                Point::from((content.x, content.y)) + offset - popup.geometry().loc;
            elements.extend(render_elements_from_surface_tree::<_, Element>(
                renderer,
                popup.wl_surface(),
                location.to_physical_precise_round(self.scale),
                self.scale,
                1.0,
                Kind::Unspecified,
            ));
        }
    }

    fn window_elements(
        &self,
        Placed {
            window,
            rect,
            border,
        }: &Placed,
        renderer: &mut GlesRenderer,
        elements: &mut Vec<Element>,
    ) {
        let Some(surface) = window.wl_surface() else {
            return;
        };
        let content = rect.shrink(self.border, self.border);
        let origin = Point::from((content.x, content.y)) - window.geometry().loc;
        let surfaces: Vec<Surface> = render_elements_from_surface_tree(
            renderer,
            &surface,
            origin.to_physical_precise_round(self.scale),
            self.scale,
            1.0,
            Kind::Unspecified,
        );
        // A window can be larger than it was told to be.
        let crop = physical(content, self.scale);
        elements.extend(
            surfaces
                .into_iter()
                .filter_map(|surface| CropRenderElement::from_element(surface, self.scale, crop))
                .map(Element::from),
        );

        let corners = [
            (rect.x, rect.y),
            (rect.x, content.y + content.h),
            (rect.x, content.y),
            (content.x + content.w, content.y),
        ];
        for (buffer, corner) in border.iter().zip(corners) {
            let location =
                Point::<i32, Logical>::from(corner).to_physical_precise_round(self.scale);
            let element = SolidColorRenderElement::from_buffer(
                buffer,
                location,
                self.scale,
                1.0,
                Kind::Unspecified,
            );
            elements.push(element.into());
        }
    }
}

fn physical(rect: Rect, scale: Scale<f64>) -> Rectangle<i32, Physical> {
    Rectangle::<i32, Logical>::new((rect.x, rect.y).into(), (rect.w, rect.h).into())
        .to_physical_precise_round(scale)
}
