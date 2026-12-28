//! Animations: where windows appear while they are on their way. Everything but the
//! picture already uses the place they go to.

use std::time::Duration;

use smithay::backend::renderer::element::Id;
use smithay::backend::renderer::gles::GlesTexture;
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::backend::renderer::{ContextId, Renderer as _};
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Size, Transform};
use smithay::wayland::compositor::{TraversalAction, with_surface_tree_downward};
use smithay::wayland::seat::WaylandFocus;

use crate::layout::Rect;
use crate::screen::{Placed, Screen};
use crate::shapes::Border;
use crate::state::State;

/// How large a window is when it appears, and when it is gone.
const SMALL: f64 = 0.9;

/// Times count from the start of the program.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timeline {
    start: Duration,
    length: Duration,
}

impl Timeline {
    /// `None` if it takes no time.
    pub fn new(now: Duration, milliseconds: u16) -> Option<Self> {
        (milliseconds > 0).then(|| Self {
            start: now,
            length: Duration::from_millis(milliseconds.into()),
        })
    }

    fn is_over(&self, now: Duration) -> bool {
        now >= self.start + self.length
    }

    pub fn begins_at(&self, now: Duration) -> bool {
        self.start == now
    }

    /// From 0 to 1. Fast at first, and slower towards the end.
    pub fn progress(&self, now: Duration) -> f64 {
        if self.is_over(now) {
            return 1.0;
        }
        let passed = now.saturating_sub(self.start).as_secs_f64();
        1.0 - (1.0 - passed / self.length.as_secs_f64()).powi(5)
    }
}

/// How a window looks at some moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// Includes the border.
    pub rect: Rect,
    /// Around the middle.
    pub zoom: f64,
    pub alpha: f32,
}

impl Look {
    /// As it is.
    pub fn normal(rect: Rect) -> Self {
        Self {
            rect,
            zoom: 1.0,
            alpha: 1.0,
        }
    }

    /// From gone at 0 to `self` at 1.
    fn appearing(self, progress: f64) -> Self {
        Self {
            zoom: self.zoom * (SMALL + (1.0 - SMALL) * progress),
            alpha: self.alpha * progress as f32,
            ..self
        }
    }
}

/// What a window is doing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Motion {
    /// Coming from somewhere else, or from another size.
    pub slide: Option<(Look, Timeline)>,
    pub open: Option<Timeline>,
}

impl Motion {
    pub fn look(&self, target: Look, now: Duration) -> Look {
        let look = match self.slide {
            Some((from, time)) => {
                let progress = time.progress(now);
                Look {
                    rect: between(from.rect, target.rect, progress),
                    zoom: from.zoom + (target.zoom - from.zoom) * progress,
                    ..target
                }
            }
            None => target,
        };
        look.appearing(self.open.map_or(1.0, |time| time.progress(now)))
    }

    fn settle(&mut self, now: Duration) {
        self.slide = self.slide.filter(|(_, time)| !time.is_over(now));
        self.open = self.open.filter(|time| !time.is_over(now));
    }
}

fn between(from: Rect, to: Rect, progress: f64) -> Rect {
    let step = |from: i32, to: i32| {
        let distance = f64::from(to) - f64::from(from);
        (f64::from(from) + distance * progress).round() as i32
    };
    // The edges, so that windows next to each other stay together.
    let (x, y) = (step(from.x, to.x), step(from.y, to.y));
    let right = step(from.x + from.w, to.x + to.w);
    let bottom = step(from.y + from.h, to.y + to.h);
    Rect::new(x, y, right - x, bottom - y)
}

/// How one workspace makes place for another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// The new one comes from the right.
    Forward,
    Back,
    /// After the overview, what does not belong to the workspace fades out.
    Fade,
}

/// One workspace makes place for another.
pub struct Switch {
    pub time: Timeline,
    pub way: Way,
    /// The windows of the old one.
    pub leaving: Vec<Placed>,
}

impl Switch {
    /// How far the new workspace is from its place, and the old one from where it
    /// was, on an output of this width.
    pub fn offsets(&self, width: i32, now: Duration) -> (i32, i32) {
        let done = (f64::from(width) * self.time.progress(now)).round() as i32;
        match self.way {
            Way::Forward => (width - done, -done),
            Way::Back => (done - width, done),
            Way::Fade => (0, 0),
        }
    }

    /// How much can still be seen of the old workspace.
    pub fn alpha(&self, now: Duration) -> f32 {
        match self.way {
            Way::Fade => 1.0 - self.time.progress(now) as f32,
            Way::Forward | Way::Back => 1.0,
        }
    }
}

/// A window that is gone, as it looked last.
pub struct Closing {
    pub parts: Vec<(Id, Part)>,
    /// The content without its shadow, seen from the main surface.
    pub geometry: Rectangle<i32, Logical>,
    pub opaque: bool,
    /// Before it started to disappear.
    pub from: Look,
    pub border: Border,
    pub time: Timeline,
}

impl Closing {
    pub fn look(&self, now: Duration) -> Look {
        self.from.appearing(1.0 - self.time.progress(now))
    }
}

/// What a window showed in the last picture. When it closes, its surfaces can be gone
/// before anyone hears of it.
pub struct Seen {
    parts: Vec<Part>,
    geometry: Rectangle<i32, Logical>,
    opaque: bool,
}

/// The picture of one surface. Keeps no buffer from the client.
pub struct Part {
    pub context: ContextId<GlesTexture>,
    pub texture: GlesTexture,
    /// From the corner of the main surface.
    pub offset: Point<i32, Logical>,
    pub src: Rectangle<f64, Logical>,
    pub size: Size<i32, Logical>,
    pub scale: i32,
    pub transform: Transform,
}

/// Everything that a window shows, from front to back.
/// Also returns whether all of it was drawn already.
fn parts(surface: &WlSurface, context: &ContextId<GlesTexture>) -> (Vec<Part>, bool) {
    let mut parts = Vec::new();
    let mut complete = true;
    let view = |data: &RendererSurfaceStateUserData| data.lock().ok()?.view();
    with_surface_tree_downward(
        surface,
        Point::<i32, Logical>::default(),
        |_, states, offset| {
            let data = states.data_map.get::<RendererSurfaceStateUserData>();
            match data.and_then(view) {
                Some(view) => TraversalAction::DoChildren(*offset + view.offset),
                None => TraversalAction::SkipChildren,
            }
        },
        |_, states, offset| {
            let data = states.data_map.get::<RendererSurfaceStateUserData>();
            let Some(data) = data.and_then(|data| data.lock().ok()) else {
                return;
            };
            let Some(view) = data.view() else {
                return;
            };
            let Some(texture) = data.texture(context.clone()) else {
                complete = false;
                return;
            };
            parts.push(Part {
                context: context.clone(),
                texture: texture.clone(),
                offset: *offset + view.offset,
                src: view.src,
                size: view.dst,
                scale: data.buffer_scale(),
                transform: data.buffer_transform(),
            });
        },
        |_, _, _| true,
    );
    (parts, complete)
}

impl Screen {
    fn is_moving(&self) -> bool {
        let mut placed = self.placed.iter();
        self.switch.is_some()
            || !self.closing.is_empty()
            || placed.any(|placed| placed.motion != Motion::default())
    }

    fn settle(&mut self, now: Duration) {
        for placed in &mut self.placed {
            placed.motion.settle(now);
        }
        self.switch.take_if(|switch| switch.time.is_over(now));
        self.closing.retain(|closing| !closing.time.is_over(now));
    }
}

impl State {
    pub fn now(&self) -> Duration {
        self.started.elapsed()
    }

    /// To be called after drawing. Draws again as long as something moves.
    pub fn keep_moving(&mut self, output: &Output, changed: bool) {
        if changed && self.config.animations.close > 0 && !self.is_locked() {
            self.remember_looks(output);
        }
        let now = self.drawn_at;
        let mut screens = self.screens.iter_mut();
        let Some(screen) = screens.find(|screen| screen.output == *output) else {
            return;
        };
        if !screen.is_moving() {
            return;
        }
        // Other outputs only show it if it can reach into them.
        let mut placed = screen.placed.iter();
        let everywhere = placed.any(|p| p.loose && p.motion != Motion::default());
        let target = (!everywhere).then(|| output.clone());
        // What ends now can still need one more picture: a window that was only visible
        // while it moved has to go.
        screen.settle(now);
        if changed {
            // As soon as this picture is on the screen.
            return self.backend.queue_redraw_on(target.as_ref());
        }
        // Nothing else says when it is time for the next one.
        let timer = Timer::from_duration(screen.frame());
        let result = self.loop_handle.insert_source(timer, move |_, (), state| {
            state.backend.queue_redraw_on(target.as_ref());
            TimeoutAction::Drop
        });
        if let Err(error) = result {
            tracing::warn!("cannot set a timer: {error}");
        }
    }

    fn remember_looks(&mut self, output: &Output) {
        let context = self.backend.renderer().context_id();
        let mut screens = self.screens.iter_mut();
        let Some(screen) = screens.find(|screen| screen.output == *output) else {
            return;
        };
        for placed in screen.placed.iter_mut().filter(|placed| placed.visible) {
            if !placed.stale && placed.seen.is_some() && !placed.window.is_x11() {
                continue;
            }
            if let Some(surface) = placed.window.wl_surface() {
                let (parts, complete) = parts(&surface, &context);
                placed.stale = !complete;
                placed.seen = Some(Seen {
                    parts,
                    geometry: placed.window.geometry(),
                    opaque: placed.opaque,
                });
            }
        }
    }

    /// Lets a window fade out that is about to go away.
    pub fn close_slowly(&mut self, window: &Window) {
        let now = self.now();
        let Some(time) = Timeline::new(now, self.config.animations.close) else {
            return;
        };
        if self.is_locked() {
            return;
        }
        for screen in &mut self.screens {
            let mut placed = screen.placed.iter_mut();
            let placed = placed.find(|placed| placed.window == *window && placed.visible);
            if let Some(placed) = placed
                && let Some(seen) = placed.seen.take()
            {
                screen.closing.push(Closing {
                    parts: seen.parts.into_iter().map(|p| (Id::new(), p)).collect(),
                    geometry: seen.geometry,
                    opaque: seen.opaque,
                    from: Look {
                        alpha: 1.0,
                        ..placed.look(now)
                    },
                    border: placed.border.clone(),
                    time,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(time: u64) -> Duration {
        Duration::from_millis(time)
    }

    #[test]
    fn goes_from_start_to_end() {
        let time = Timeline::new(ms(1000), 100).unwrap();
        assert_eq!(time.progress(ms(1000)), 0.0);
        // Times before the start must do no harm.
        assert_eq!(time.progress(ms(900)), 0.0);
        let half = time.progress(ms(1050));
        assert!(half > 0.9 && half < 1.0, "{half}");
        assert_eq!(time.progress(ms(1100)), 1.0);
        assert_eq!(time.progress(ms(9999)), 1.0);
        assert_eq!(Timeline::new(ms(0), 0), None);
    }

    #[test]
    fn neighbours_stay_together() {
        let left = (Rect::new(0, 0, 100, 50), Rect::new(0, 0, 33, 50));
        let right = (Rect::new(100, 0, 100, 50), Rect::new(33, 0, 167, 50));
        for progress in [0.0, 0.1, 0.33, 0.5, 0.77, 1.0] {
            let a = between(left.0, left.1, progress);
            let b = between(right.0, right.1, progress);
            assert_eq!(a.x + a.w, b.x, "at {progress}");
        }
        assert_eq!(between(right.0, right.1, 1.0), right.1);
    }

    #[test]
    fn workspaces_push_each_other() {
        let mut switch = Switch {
            time: Timeline::new(ms(0), 100).unwrap(),
            way: Way::Forward,
            leaving: Vec::new(),
        };
        assert_eq!(switch.offsets(800, ms(0)), (800, 0));
        assert_eq!(switch.offsets(800, ms(100)), (0, -800));
        let (new, old) = switch.offsets(800, ms(20));
        assert_eq!(new - old, 800);
        assert_eq!(switch.alpha(ms(50)), 1.0);
        switch.way = Way::Back;
        assert_eq!(switch.offsets(800, ms(0)), (-800, 0));
        assert_eq!(switch.offsets(800, ms(100)), (0, 800));
        switch.way = Way::Fade;
        assert_eq!(switch.offsets(800, ms(20)), (0, 0));
        assert_eq!(switch.alpha(ms(0)), 1.0);
        assert_eq!(switch.alpha(ms(100)), 0.0);
    }

    #[test]
    fn ends_where_it_should() {
        let target = Look::normal(Rect::new(5, 5, 50, 50));
        let from = Look::normal(Rect::new(0, 0, 10, 10));
        let mut motion = Motion {
            slide: Timeline::new(ms(0), 100).map(|time| (from, time)),
            open: Timeline::new(ms(0), 50),
        };
        assert_ne!(motion.look(target, ms(10)).rect, target.rect);
        motion.settle(ms(60));
        assert!(motion.slide.is_some() && motion.open.is_none());
        motion.settle(ms(100));
        assert_eq!(motion, Motion::default());
        assert_eq!(motion.look(target, ms(100)), target);
    }

    #[test]
    fn gets_smaller_on_the_way_into_the_overview() {
        let from = Look::normal(Rect::new(0, 0, 100, 100));
        let target = Look {
            rect: Rect::new(200, 0, 100, 100),
            zoom: 0.5,
            alpha: 1.0,
        };
        let motion = Motion {
            slide: Timeline::new(ms(0), 100).map(|time| (from, time)),
            open: None,
        };
        assert_eq!(motion.look(target, ms(0)), from);
        let half = motion.look(target, ms(10));
        assert!(half.zoom > 0.5 && half.zoom < 1.0, "{half:?}");
        // The client is not asked for another size.
        assert_eq!((half.rect.w, half.rect.h), (100, 100));
        assert_eq!(motion.look(target, ms(100)), target);
    }
}
