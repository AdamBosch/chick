//! The blurred wallpaper behind windows that let something through.
//!
//! Other windows are not part of it. So it only has to be made again when the
//! wallpaper changes, and showing it costs as much as showing a picture.

use std::time::Duration;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::{Element, Id, RenderElement};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform,
};
use smithay::backend::renderer::utils::{
    CommitCounter, OpaqueRegions, RendererSurfaceStateUserData,
};
use smithay::backend::renderer::{
    Bind as _, Color32F, ContextId, Frame as _, Offscreen as _, Renderer, Texture as _,
};
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::compositor::{TraversalAction, with_surface_tree_downward};

use crate::config::Blur;
use crate::render::{Element as SceneElement, Scene};
use crate::screen::{Screen, looks_on};
use crate::shapes::Shaders;
use crate::state::State;

/// Belongs to one output.
pub struct Backdrop {
    /// The wallpaper as it is.
    sharp: GlesTexture,
    /// Each one is half as large as the one before.
    smaller: Vec<GlesTexture>,
    blurred: GlesTexture,
    context: ContextId<GlesTexture>,
    /// Knows whether the wallpaper changed.
    damage: OutputDamageTracker,
    drawn: bool,
    commit: CommitCounter,
    size: Size<i32, Physical>,
    scale: f64,
    settings: Blur,
}

impl Backdrop {
    fn new(
        renderer: &mut GlesRenderer,
        size: Size<i32, Physical>,
        scale: f64,
        settings: &Blur,
    ) -> Result<Self, GlesError> {
        let mut texture = |divisor: i32| {
            let size = ((size.w / divisor).max(1), (size.h / divisor).max(1));
            renderer.create_buffer(Fourcc::Abgr8888, size.into())
        };
        Ok(Self {
            sharp: texture(1)?,
            smaller: (1..=settings.passes)
                .map(|step| texture(1 << step))
                .collect::<Result<_, _>>()?,
            blurred: texture(1)?,
            context: renderer.context_id(),
            damage: OutputDamageTracker::new(size, scale, Transform::Normal),
            drawn: false,
            commit: CommitCounter::default(),
            size,
            scale,
            settings: settings.clone(),
        })
    }

    fn update(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: &Shaders,
        wallpaper: &[SceneElement],
        background: Color32F,
    ) -> Result<(), String> {
        let text = |error: GlesError| error.to_string();
        let mut target = renderer.bind(&mut self.sharp).map_err(text)?;
        let age = usize::from(self.drawn);
        let result = self
            .damage
            .render_output(renderer, &mut target, age, wallpaper, background)
            .map_err(|error| error.to_string())?;
        if result.damage.is_none() {
            return Ok(());
        }
        drop(target);
        // If anything below fails, it starts again.
        self.drawn = false;

        let mut from = self.sharp.clone();
        for texture in &mut self.smaller {
            draw(renderer, &from, texture, &shaders.shrink, |step| {
                spread(step, self.settings.radius).to_vec()
            })
            .map_err(text)?;
            from = texture.clone();
        }
        let settings = &self.settings;
        let grow = |step, look: [f32; 4]| {
            let [brightness, contrast, saturation, noise] = look;
            let mut uniforms = spread(step, settings.radius).to_vec();
            uniforms.extend([
                Uniform::new("brightness", brightness),
                Uniform::new("contrast", contrast),
                Uniform::new("saturation", saturation),
                Uniform::new("noise", noise),
            ]);
            uniforms
        };
        for texture in self.smaller.iter_mut().rev().skip(1) {
            draw(renderer, &from, texture, &shaders.grow, |step| {
                grow(step, [1.0, 1.0, 1.0, 0.0])
            })
            .map_err(text)?;
            from = texture.clone();
        }
        let last = [
            settings.brightness,
            settings.contrast,
            settings.saturation,
            settings.noise,
        ];
        draw(renderer, &from, &mut self.blurred, &shaders.grow, |step| {
            grow(step, last)
        })
        .map_err(text)?;
        self.drawn = true;
        self.commit.increment();
        Ok(())
    }

    /// The part behind something on the output. `corner` is where the output starts
    /// in the picture.
    pub fn element(
        &self,
        id: Id,
        rect: Rectangle<i32, Physical>,
        corner: Point<i32, Physical>,
        alpha: f32,
    ) -> Option<BackdropElement> {
        let all = Rectangle::new(corner, self.size);
        Some(BackdropElement {
            id,
            rect: rect.intersection(all)?,
            corner,
            alpha,
            commit: self.commit,
            texture: self.blurred.clone(),
        })
    }

    fn fits(&self, renderer: &GlesRenderer, output: &Output, settings: &Blur) -> bool {
        self.context == renderer.context_id()
            && Some(self.size) == output.current_mode().map(|mode| mode.size)
            && self.scale == output.current_scale().fractional_scale()
            && self.settings == *settings
    }
}

/// How far apart the samples are, in a texture with pixels of this size.
fn spread((x, y): (f32, f32), radius: f32) -> [Uniform<'static>; 2] {
    [
        Uniform::new("spread", (x * radius, y * radius)),
        Uniform::new("half_pixel", (x / 2.0, y / 2.0)),
    ]
}

/// Fills a texture with another one. `uniforms` gets the size of a pixel in the latter.
fn draw(
    renderer: &mut GlesRenderer,
    from: &GlesTexture,
    to: &mut GlesTexture,
    program: &GlesTexProgram,
    uniforms: impl Fn((f32, f32)) -> Vec<Uniform<'static>>,
) -> Result<(), GlesError> {
    let (source, size) = (from.size(), to.size());
    let size = Size::<i32, Physical>::from((size.w, size.h));
    let everything = Rectangle::from_size(size);
    let mut target = renderer.bind(to)?;
    let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
    frame.render_texture_from_to(
        from,
        Rectangle::from_size(source.to_f64()),
        everything,
        &[everything],
        &[everything],
        Transform::Normal,
        1.0,
        Some(program),
        &uniforms((1.0 / source.w as f32, 1.0 / source.h as f32)),
    )?;
    // The GPU does everything in order, so there is no need to wait.
    let _ = frame.finish()?;
    Ok(())
}

/// Always drawn inside of a [`crate::shapes::Rounded`] or as it is.
pub struct BackdropElement {
    id: Id,
    rect: Rectangle<i32, Physical>,
    corner: Point<i32, Physical>,
    alpha: f32,
    commit: CommitCounter,
    texture: GlesTexture,
}

impl Element for BackdropElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        let Point { x, y, .. } = self.rect.loc - self.corner;
        let size = self.rect.size;
        Rectangle::new((x, y).into(), (size.w, size.h).into()).to_f64()
    }

    fn geometry(&self, _: Scale<f64>) -> Rectangle<i32, Physical> {
        self.rect
    }

    fn opaque_regions(&self, _: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        let all = Rectangle::from_size(self.rect.size);
        (self.alpha >= 1.0).then_some(all).into_iter().collect()
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }
}

impl RenderElement<GlesRenderer> for BackdropElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            self.alpha,
            None,
            &[],
        )
    }
}

/// Whether nothing can be seen through this part of a window, because the client says
/// so.
pub fn is_opaque(surface: &WlSurface, part: Rectangle<i32, Logical>) -> bool {
    let mut left = vec![part];
    with_surface_tree_downward(
        surface,
        Point::<i32, Logical>::default(),
        |_, states, offset| {
            let data = states.data_map.get::<RendererSurfaceStateUserData>();
            let view = data.and_then(|data| data.lock().ok()?.view());
            match view {
                Some(view) => TraversalAction::DoChildren(*offset + view.offset),
                None => TraversalAction::SkipChildren,
            }
        },
        |_, states, offset| {
            let data = states.data_map.get::<RendererSurfaceStateUserData>();
            let Some(data) = data.and_then(|data| data.lock().ok()) else {
                return;
            };
            let (Some(view), Some(regions)) = (data.view(), data.opaque_regions()) else {
                return;
            };
            let regions = regions.iter().map(|region| {
                let mut region = *region;
                region.loc += *offset + view.offset;
                region
            });
            left = Rectangle::subtract_rects_many(left.drain(..), regions);
        },
        |_, _, _| true,
    );
    left.is_empty()
}

/// Whether anything on an output lets the wallpaper through.
fn needs_backdrop(screens: &[Screen], index: usize) -> bool {
    let screen = &screens[index];
    let mut looks = looks_on(screens, screen, Duration::ZERO);
    !screen.has_fullscreen()
        && (screen.closing.iter().any(|closing| !closing.opaque)
            || looks.any(|(placed, _)| !placed.opaque))
}

impl State {
    /// Blurs the wallpaper of an output again, if it changed. To be called before
    /// drawing.
    pub fn update_backdrop(&mut self, output: &Output) {
        // Windows can reach into other outputs.
        for screen in &mut self.screens {
            screen.update_opaque();
        }
        let mut screens = self.screens.iter();
        let Some(index) = screens.position(|screen| screen.output == *output) else {
            return;
        };
        let screen = &mut self.screens[index];
        let settings = &self.config.blur;
        if !settings.enabled {
            screen.backdrop = None;
            return;
        }
        if !screen.backdrop_stale || self.lock.is_some() || !needs_backdrop(&self.screens, index) {
            return;
        }
        let screen = &mut self.screens[index];
        screen.backdrop_stale = false;
        let known = screen.backdrop.take();
        let screen = &self.screens[index];
        let renderer = self.backend.renderer();
        let size = output.current_mode().map(|mode| mode.size);
        let size = size.unwrap_or_default();
        let (Some(shaders), false) = (Shaders::get(renderer), size.is_empty()) else {
            return;
        };
        let scene = Scene {
            screens: &self.screens,
            screen,
            layers: &self.layers,
            menus: &[],
            lock: None,
            cursor: &self.cursor,
            named_cursor: None,
            pointer: Point::default(),
            now: self.drawn_at,
            region: Rectangle::from_size(size),
        };
        let wallpaper = scene.wallpaper(renderer);
        if wallpaper.is_empty() {
            // One colour stays the same.
            return;
        }
        let background = crate::render::color(self.theme.colors.background);
        let known = known.filter(|known| known.fits(renderer, output, settings));
        let scale = output.current_scale().fractional_scale();
        let backdrop = match known {
            Some(known) => Ok(known),
            None => Backdrop::new(renderer, size, scale, settings),
        };
        let updated = backdrop
            .map_err(|error| error.to_string())
            .and_then(|mut backdrop| {
                backdrop.update(renderer, &shaders, &wallpaper, background)?;
                Ok(backdrop)
            });
        match updated {
            Ok(backdrop) => self.screens[index].backdrop = Some(backdrop),
            Err(error) => {
                self.screens[index].backdrop_stale = true;
                tracing::warn!("cannot blur the wallpaper: {error}");
            }
        }
    }
}
