//! Rounded corners: elements that the renderer draws with shaders of our own.

use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, Uniform, UniformName,
    UniformType,
};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform};

/// The programs for the GPU, made when they are needed first.
#[derive(Clone)]
pub struct Shaders {
    rounded: GlesTexProgram,
    border: GlesPixelProgram,
    /// For [`crate::blur`].
    pub shrink: GlesTexProgram,
    pub grow: GlesTexProgram,
}

impl Shaders {
    /// `None` if the GPU cannot do this. Windows have no borders then.
    pub fn get(renderer: &mut GlesRenderer) -> Option<Self> {
        let known = renderer.egl_context().user_data().get::<Option<Self>>();
        if let Some(known) = known {
            return known.clone();
        }
        let shaders = Self::compile(renderer).inspect_err(|error| {
            tracing::error!("cannot draw borders and rounded corners: {error}");
        });
        let shaders = shaders.ok();
        let known = renderer.egl_context().user_data();
        known.insert_if_missing(|| shaders.clone());
        shaders
    }

    fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        use UniformType::{_1f, _2f, _3f, _4f};
        let spread = [
            UniformName::new("spread", _2f),
            UniformName::new("half_pixel", _2f),
        ];
        let mut grow = spread.to_vec();
        for name in ["brightness", "contrast", "saturation", "noise"] {
            grow.push(UniformName::new(name, _1f));
        }
        Ok(Self {
            rounded: renderer.compile_custom_texture_shader(
                include_str!("shaders/rounded.frag"),
                &[
                    UniformName::new("to_x", _3f),
                    UniformName::new("to_y", _3f),
                    UniformName::new("rect", _4f),
                    UniformName::new("radius", _1f),
                ],
            )?,
            border: renderer.compile_custom_pixel_shader(
                include_str!("shaders/border.frag"),
                &[
                    UniformName::new("color", _4f),
                    UniformName::new("width", _1f),
                    UniformName::new("radius", _1f),
                ],
            )?,
            shrink: renderer
                .compile_custom_texture_shader(include_str!("shaders/shrink.frag"), &spread)?,
            grow: renderer
                .compile_custom_texture_shader(include_str!("shaders/grow.frag"), &grow)?,
        })
    }
}

/// A rectangle with rounded corners, on the output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub rect: Rectangle<i32, Physical>,
    pub radius: f64,
}

impl Shape {
    /// The squares that are not completely filled.
    fn corners(&self) -> [Rectangle<i32, Physical>; 4] {
        let side = self.radius.ceil() as i32;
        let Rectangle { loc, size } = self.rect;
        let (right, bottom) = (loc.x + size.w - side, loc.y + size.h - side);
        [
            (loc.x, loc.y),
            (right, loc.y),
            (loc.x, bottom),
            (right, bottom),
        ]
        .map(|corner| Rectangle::new(corner.into(), (side, side).into()))
    }

    /// Whether something with this place would lose a corner.
    pub fn cuts(&self, geometry: Rectangle<i32, Physical>) -> bool {
        self.radius > 0.0 && self.corners().iter().any(|c| c.overlaps(geometry))
    }
}

/// How to get from a position in the framebuffer to one on the output, for each
/// axis. The two differ, because OpenGL can count from the bottom.
fn to_output(projection: &[f32; 9]) -> [(f32, f32, f32); 2] {
    let [a, b, _, c, d, _, e, f, _] = *projection;
    // The projection makes everything go from -1 to 1.
    let (width, height) = (2.0 / (a.abs() + c.abs()), 2.0 / (b.abs() + d.abs()));
    let determinant = a * d - b * c;
    let axis = |by_x: f32, by_y: f32| {
        let (by_x, by_y) = (by_x / determinant, by_y / determinant);
        let start = by_x * (-1.0 - e) + by_y * (-1.0 - f);
        (by_x * 2.0 / width, by_y * 2.0 / height, start)
    };
    [axis(d, -c), axis(-b, a)]
}

/// Something with a texture, without what is outside of a shape.
pub struct Rounded<E> {
    element: E,
    shape: Shape,
    program: GlesTexProgram,
}

impl<E> Rounded<E> {
    pub fn new(element: E, shape: Shape, shaders: &Shaders) -> Self {
        Self {
            element,
            shape,
            program: shaders.rounded.clone(),
        }
    }
}

impl<E: Element> Element for Rounded<E> {
    fn id(&self) -> &Id {
        self.element.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.element.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.element.src()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.element.geometry(scale)
    }

    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.element.location(scale)
    }

    fn transform(&self) -> Transform {
        self.element.transform()
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.element.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        let corner = self.geometry(scale).loc;
        let holes = self.shape.corners().map(|mut hole| {
            hole.loc -= corner;
            hole
        });
        let regions = self.element.opaque_regions(scale);
        Rectangle::subtract_rects_many(regions, holes)
            .into_iter()
            .collect()
    }

    fn alpha(&self) -> f32 {
        self.element.alpha()
    }

    fn kind(&self) -> Kind {
        self.element.kind()
    }
}

impl<E: RenderElement<GlesRenderer>> RenderElement<GlesRenderer> for Rounded<E> {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let [to_x, to_y] = to_output(frame.projection());
        let Rectangle { loc, size } = self.shape.rect.to_f64();
        let rect = [loc.x, loc.y, size.w, size.h].map(|value| value as f32);
        let uniforms = vec![
            Uniform::new("to_x", to_x),
            Uniform::new("to_y", to_y),
            Uniform::new("rect", rect),
            Uniform::new("radius", self.shape.radius as f32),
        ];
        frame.override_default_tex_program(self.program.clone(), uniforms);
        let result = self.element.draw(frame, src, dst, damage, opaque_regions);
        frame.clear_tex_program_override();
        result
    }

    /// The screen cannot show the buffer of a client directly, with its corners.
    fn underlying_storage(&self, _: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// The look of the border around a window. Tells the renderer when it changes.
#[derive(Debug, Clone, Default)]
pub struct Border {
    id: Option<Id>,
    /// For what is behind the window.
    pub backdrop: Option<Id>,
    commit: CommitCounter,
    /// Both in logical pixels, like the layout.
    pub width: i32,
    pub radius: i32,
    color: Color32F,
}

impl Border {
    pub fn update(&mut self, width: i32, radius: i32, color: Color32F) {
        if (self.width, self.radius, self.color) != (width, radius, color) {
            (self.width, self.radius, self.color) = (width, radius, color);
            self.commit.increment();
        }
        self.id.get_or_insert_with(Id::new);
        self.backdrop.get_or_insert_with(Id::new);
    }

    /// The radius that the content needs to fit in.
    pub fn inner_radius(&self) -> i32 {
        (self.radius - self.width).max(0)
    }

    /// `scale` includes everything that makes it larger or smaller.
    pub fn element(
        &self,
        rect: Rectangle<i32, Physical>,
        scale: f64,
        alpha: f32,
        shaders: Option<&Shaders>,
    ) -> Option<BorderElement> {
        Some(BorderElement {
            id: self.id.clone()?,
            commit: self.commit,
            rect,
            width: f64::from(self.width) * scale,
            radius: f64::from(self.radius) * scale,
            color: self.color,
            alpha,
            program: shaders?.border.clone(),
        })
    }
}

pub struct BorderElement {
    id: Id,
    commit: CommitCounter,
    rect: Rectangle<i32, Physical>,
    width: f64,
    radius: f64,
    color: Color32F,
    alpha: f32,
    program: GlesPixelProgram,
}

impl BorderElement {
    fn size(&self) -> Size<i32, Buffer> {
        (self.rect.size.w, self.rect.size.h).into()
    }
}

impl Element for BorderElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(self.size().to_f64())
    }

    fn geometry(&self, _: Scale<f64>) -> Rectangle<i32, Physical> {
        self.rect
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }
}

impl RenderElement<GlesRenderer> for BorderElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let uniforms = [
            Uniform::new("color", self.color.components()),
            Uniform::new("width", self.width as f32),
            Uniform::new("radius", self.radius as f32),
        ];
        let program = &self.program;
        frame.render_pixel_shader_to(
            program,
            src,
            dst,
            self.size(),
            Some(damage),
            self.alpha,
            &uniforms,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where a point of the framebuffer is on the output.
    fn locate(projection: &[f32; 9], x: f32, y: f32) -> (f32, f32) {
        let [a, b] = to_output(projection);
        let round = |value: f32| (value * 100.0).round() / 100.0;
        (
            round(a.0 * x + a.1 * y + a.2),
            round(b.0 * x + b.1 * y + b.2),
        )
    }

    #[test]
    fn framebuffer_to_output() {
        // An output of 200 by 100, as it is, and upside down.
        let normal = [0.01, 0.0, 0.0, 0.0, 0.02, 0.0, -1.0, -1.0, 1.0];
        assert_eq!(locate(&normal, 30.0, 40.0), (30.0, 40.0));
        let flipped = [0.01, 0.0, 0.0, 0.0, -0.02, 0.0, -1.0, 1.0, 1.0];
        assert_eq!(locate(&flipped, 30.0, 40.0), (30.0, 60.0));
        // Rotated, so the framebuffer is 100 by 200.
        let rotated = [0.0, 0.01, 0.0, 0.02, 0.0, 0.0, -1.0, -1.0, 1.0];
        assert_eq!(locate(&rotated, 40.0, 30.0), (30.0, 40.0));
    }

    #[test]
    fn only_corners_are_cut() {
        let shape = Shape {
            rect: Rectangle::new((10, 10).into(), (100, 50).into()),
            radius: 9.5,
        };
        let rect = |x, y, w, h| Rectangle::new((x, y).into(), (w, h).into());
        assert!(shape.cuts(rect(10, 10, 100, 50)));
        assert!(shape.cuts(rect(105, 55, 20, 20)));
        assert!(!shape.cuts(rect(20, 10, 80, 50)));
        let sharp = Shape {
            radius: 0.0,
            ..shape
        };
        assert!(!sharp.cuts(rect(10, 10, 100, 50)));
    }
}
