//! Outputs, and what is on them.
//!
//! Layouts and layers are calculated from the corner of their output. Everything
//! else is in the space that all outputs share.

use std::time::Duration;

use smithay::desktop::Window;
use smithay::desktop::space::SpaceElement;
use smithay::desktop::utils::send_frames_surface_tree;
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Point};
use smithay::wayland::seat::WaylandFocus;

use chick_ipc::{OutputTarget, Step, Toward};

use crate::blur::{Backdrop, is_opaque};
use crate::layout::{Full, Mode, Rect, arrange_screens, neighbour};
use crate::motion::{Closing, Look, Motion, Seen, Switch};
use crate::overview::{Card, Overview};
use crate::shapes::Border;
use crate::state::{State, direction};
use crate::xwayland::menu_rect;

/// How long clients can still ask for an output that is gone. Without this, the
/// ones that did not know yet would get an error.
const GRACE: Duration = Duration::from_secs(10);

pub struct Screen {
    pub output: Output,
    global: GlobalId,
    pub rect: Rect,
    /// What layers leave for windows, from the corner of this output.
    pub area: Rect,
    /// The windows of its workspace, from front to back. In the overview, all windows of
    /// this output.
    pub placed: Vec<Placed>,
    /// The workspace that it shows.
    pub workspace: Option<usize>,
    /// Set while it goes to another one.
    pub switch: Option<Switch>,
    /// Set while all windows are shown at once.
    pub overview: Option<Overview>,
    /// Windows that are gone, but still fade out.
    pub closing: Vec<Closing>,
    /// Behind windows that let something through.
    pub backdrop: Option<Backdrop>,
    /// Whether what the backdrop shows may have changed since it was made.
    pub backdrop_stale: bool,
    /// Set while clients wait to draw again.
    pub frame_timer: Option<RegistrationToken>,
}

/// A window on a workspace that is shown.
pub struct Placed {
    pub window: Window,
    /// Includes the border.
    pub rect: Rect,
    /// Set in the overview, where `rect` is smaller than the window.
    pub card: Option<Card>,
    pub mode: Mode,
    /// Whether any of it is on an output.
    pub visible: bool,
    /// Whether it can reach into other outputs.
    pub loose: bool,
    pub border: Border,
    pub motion: Motion,
    /// `None` until it was drawn.
    pub seen: Option<Seen>,
    /// Whether nothing can be seen through it.
    pub opaque: bool,
    /// Whether the window may have changed since `opaque` and `seen` were set.
    pub stale: bool,
}

impl Placed {
    /// Where the content of the window goes.
    pub fn content(&self) -> Rect {
        self.content_in(self.rect)
    }

    /// The same if the window was here, because it is still moving.
    pub fn content_in(&self, rect: Rect) -> Rect {
        let content = rect.shrink(self.border.width, self.border.width);
        if self.mode == Mode::Full(Full::Fullscreen) {
            // It can refuse to be that large.
            let size = self.window.geometry().size;
            return content.centered((size.w.min(content.w), size.h.min(content.h)));
        }
        content
    }

    /// Where its main surface starts, which can have a shadow around the content.
    pub fn origin(&self) -> Point<i32, Logical> {
        self.origin_in(self.rect)
    }

    pub fn origin_in(&self, rect: Rect) -> Point<i32, Logical> {
        let content = self.content_in(rect);
        Point::from((content.x, content.y)) - self.window.geometry().loc
    }

    /// How it looks once it is where it goes.
    pub fn target(&self) -> Look {
        let normal = || Look::normal(self.rect);
        self.card
            .as_ref()
            .map_or_else(normal, |card| card.look(self.rect))
    }

    /// How it looks on the way there.
    pub fn look(&self, now: Duration) -> Look {
        self.motion.look(self.target(), now)
    }

    fn can_be_seen(&self) -> bool {
        self.visible || self.motion.slide.is_some()
    }
}

impl Screen {
    pub fn has_fullscreen(&self) -> bool {
        let mut placed = self.placed.iter();
        placed.any(|placed| placed.mode == Mode::Full(Full::Fullscreen))
    }

    /// Also the windows of a workspace that is leaving.
    fn all_placed_mut(&mut self) -> impl Iterator<Item = &mut Placed> {
        let leaving = self.switch.iter_mut().flat_map(|s| &mut s.leaving);
        self.placed.iter_mut().chain(leaving)
    }

    /// Finds out which windows let something through, if they changed.
    pub fn update_opaque(&mut self) {
        for placed in self.all_placed_mut() {
            // X11 windows can get another size without drawing.
            if (placed.stale || placed.window.is_x11())
                && placed.can_be_seen()
                && let Some(surface) = placed.window.wl_surface()
            {
                placed.opaque = is_opaque(&surface, placed.window.geometry());
            }
        }
    }

    /// The part for windows, in the space that all outputs share.
    pub fn global_area(&self) -> Rect {
        self.area.moved_by(self.rect)
    }

    /// The time between two pictures.
    pub fn frame(&self) -> Duration {
        let refresh = self.output.current_mode().map_or(60_000, |m| m.refresh);
        Duration::from_secs(1000) / u32::try_from(refresh).unwrap_or(0).clamp(10_000, 1_000_000)
    }
}

/// The windows that can be seen on an output, from front to back.
pub fn windows_on<'a>(
    screens: &'a [Screen],
    screen: &'a Screen,
) -> impl Iterator<Item = &'a Placed> {
    let others = screens
        .iter()
        // They would hide a part of the overview.
        .filter(|other| other.output != screen.output && screen.overview.is_none())
        .flat_map(|other| &other.placed)
        .filter(|placed| placed.loose && screen.rect.overlaps(placed.rect));
    others.chain(&screen.placed).filter(|p| p.can_be_seen())
}

/// The same, and how each one looks. Also the ones of a workspace that is leaving.
pub fn looks_on<'a>(
    screens: &'a [Screen],
    screen: &'a Screen,
    now: Duration,
) -> impl Iterator<Item = (&'a Placed, Look)> {
    let offsets = screen.switch.as_ref();
    let (new, old) = offsets.map_or((0, 0), |switch| switch.offsets(screen.rect.w, now));
    let leaving = screen.switch.iter().flat_map(|switch| &switch.leaving);
    let leaving = leaving.filter(|placed| placed.window.alive());
    let fading = offsets.map_or(1.0, |switch| switch.alpha(now));
    let all = windows_on(screens, screen).map(move |placed| (placed, new, 1.0));
    all.chain(leaving.map(move |placed| (placed, old, fading)))
        .map(move |(placed, offset, alpha)| {
            let mut look = placed.look(now);
            look.rect.x += offset;
            look.alpha *= alpha;
            (placed, look)
        })
}

fn logical_size(output: &Output) -> (i32, i32) {
    let scale = output.current_scale().fractional_scale();
    let size = output.current_mode().map(|mode| mode.size);
    let size = size.unwrap_or_default().to_f64().to_logical(scale);
    let size = size.to_i32_round::<i32>();
    (size.w, size.h)
}

impl State {
    pub fn screen_of(&self, output: &Output) -> Option<&Screen> {
        self.screens.iter().find(|screen| screen.output == *output)
    }

    pub fn screen_named(&self, name: &str) -> Option<&Screen> {
        let mut screens = self.screens.iter();
        screens.find(|screen| screen.output.name() == name)
    }

    /// The one where new windows go.
    pub fn focused_screen(&self) -> Option<&Screen> {
        self.screen_named(self.workspaces.focused_output()?)
    }

    pub fn screen_at(&self, position: Point<f64, Logical>) -> Option<&Screen> {
        let mut screens = self.screens.iter();
        screens.find(|screen| screen.rect.contains(position.x, position.y))
    }

    /// The one that shows the workspace of a window.
    pub fn screen_with(&self, window: &Window) -> Option<&Screen> {
        self.screen_named(self.workspaces.output_with(window)?)
    }

    pub fn placed(&self) -> impl Iterator<Item = &Placed> {
        self.screens.iter().flat_map(|screen| &screen.placed)
    }

    pub fn screen_toward(&self, target: &OutputTarget) -> Option<&Screen> {
        let toward = match target {
            OutputTarget::Name(name) => return self.screen_named(name),
            OutputTarget::Toward(toward) => *toward,
        };
        let focused = self.workspaces.focused_output()?;
        let mut names = self.screens.iter().map(|screen| screen.output.name());
        let from = names.position(|name| name == focused)?;
        let index = match direction(toward) {
            Ok(direction) => {
                let rects: Vec<Rect> = self.screens.iter().map(|s| s.rect).collect();
                neighbour(&rects, from, direction)?
            }
            Err(Step::Next) => (from + 1) % self.screens.len(),
            Err(Step::Previous) => (from + self.screens.len() - 1) % self.screens.len(),
        };
        self.screens.get(index)
    }

    /// Starts to use an output, which has its mode and scale already.
    pub fn add_output(&mut self, output: Output) {
        tracing::info!("using the output {}", output.name());
        let global = output.create_global::<Self>(&self.display);
        self.workspaces.add_output(&output.name());
        self.screens.push(Screen {
            output,
            global,
            rect: Rect::default(),
            area: Rect::default(),
            placed: Vec::new(),
            workspace: None,
            switch: None,
            overview: None,
            closing: Vec::new(),
            backdrop: None,
            backdrop_stale: true,
            frame_timer: None,
        });
        self.place_screens();
        if let [only] = &self.screens[..] {
            self.warp_pointer(only.rect.center());
        }
    }

    pub fn remove_output(&mut self, output: &Output) {
        let mut screens = self.screens.iter();
        let Some(index) = screens.position(|screen| screen.output == *output) else {
            return;
        };
        tracing::info!("the output {} is gone", output.name());
        let screen = self.screens.remove(index);
        if let Some(token) = screen.frame_timer {
            self.loop_handle.remove(token);
        }
        for Placed { window, .. } in &screen.placed {
            window.output_leave(output);
            self.deactivate(window);
        }
        self.layers.retain(|layer| {
            let stays = layer.output != *output;
            if !stays {
                layer.surface.layer_surface().send_close();
            }
            stays
        });
        self.workspaces.remove_output(&output.name());
        self.protocols.gamma.remove_output(output);
        self.display.disable_global::<Self>(screen.global.clone());
        let global = screen.global;
        let timer = Timer::from_duration(GRACE);
        let result = self.loop_handle.insert_source(timer, move |_, (), state| {
            state.display.remove_global::<Self>(global.clone());
            TimeoutAction::Drop
        });
        if let Err(error) = result {
            tracing::warn!("cannot set a timer: {error}");
        }
        self.place_screens();
    }

    /// Gives every output its position. To be called when a size changes.
    pub fn place_screens(&mut self) {
        let settings = &self.config.outputs;
        let sizes: Vec<_> = self
            .screens
            .iter()
            .map(|screen| {
                let settings = settings.get(&screen.output.name());
                let position = settings.and_then(|settings| settings.position);
                (logical_size(&screen.output), position)
            })
            .collect();
        for (screen, rect) in self.screens.iter_mut().zip(arrange_screens(&sizes)) {
            if screen.rect != rect || rect.x != 0 || rect.y != 0 {
                let position = (rect.x, rect.y).into();
                screen
                    .output
                    .change_current_state(None, None, None, Some(position));
            }
            screen.rect = rect;
        }
        self.arrange();
    }

    /// Draws what shows a surface, which has no parent. A window that is hidden needs
    /// nothing, and neither do the other outputs.
    pub fn redraw_surface(&mut self, root: &WlSurface, window: Option<&Window>) {
        if let Some(window) = window {
            for screen in &self.screens {
                if windows_on(&self.screens, screen).any(|placed| placed.window == *window) {
                    self.backend.queue_redraw_of(&screen.output);
                }
            }
        } else if let Some(layer) = self.layer_of(root) {
            let output = layer.output.clone();
            self.backend.queue_redraw_of(&output);
        } else {
            // A menu, a cursor or a lock screen.
            self.backend.queue_redraw();
        }
    }

    /// Something in the tree of this surface changed, so what is remembered about it is
    /// old. Everything is if there is no surface.
    pub fn forget_looks(&mut self, root: Option<&WlSurface>) {
        let layer = root.and_then(|root| self.layer_of(root));
        let output = layer.map(|layer| layer.output.clone());
        for screen in &mut self.screens {
            if root.is_none() || output.as_ref() == Some(&screen.output) {
                screen.backdrop_stale = true;
            }
            if output.is_some() {
                continue;
            }
            for placed in screen.all_placed_mut() {
                let is_it = |root| placed.window.wl_surface().as_deref() == Some(root);
                placed.stale |= root.is_none_or(is_it);
            }
        }
    }

    /// Lets everything visible on an output draw again.
    pub fn send_frames(&self, output: &Output) {
        let Some(screen) = self.screen_of(output) else {
            return;
        };
        let time = self.started.elapsed();
        let now = Some(Duration::ZERO);
        if let Some(lock) = &self.lock {
            // Nothing else can be seen.
            if let Some(surface) = lock.surface_on(output) {
                send_frames_surface_tree(surface, output, time, now, |_, _| Some(output.clone()));
            }
            return self.send_cursor_frame(output);
        }
        for placed in windows_on(&self.screens, screen) {
            let window = &placed.window;
            window.send_frame(output, time, now, |_, _| Some(output.clone()));
        }
        for menu in &self.x11.menus {
            if screen.rect.overlaps(menu_rect(menu)) {
                menu.send_frame(output, time, now, |_, _| Some(output.clone()));
            }
        }
        let fullscreen = screen.has_fullscreen();
        for layer in &self.layers {
            if layer.output == *output && layer.is_visible(fullscreen) {
                let surface = &layer.surface;
                surface.send_frame(output, time, now, |_, _| Some(output.clone()));
            }
        }
        self.send_cursor_frame(output);
    }

    fn send_cursor_frame(&self, output: &Output) {
        if let CursorImageStatus::Surface(surface) = &self.cursor {
            let time = self.started.elapsed();
            let now = Some(Duration::ZERO);
            send_frames_surface_tree(surface, output, time, now, |_, _| Some(output.clone()));
        }
    }

    /// Like [`Self::send_frames`], a bit later. For when nothing on the output
    /// changed, and so nothing else sets the pace.
    pub fn send_frames_soon(&mut self, output: &Output) {
        let mut screens = self.screens.iter_mut();
        let Some(screen) = screens.find(|screen| screen.output == *output) else {
            return;
        };
        if screen.frame_timer.is_some() {
            return;
        }
        let timer = Timer::from_duration(screen.frame());
        let target = output.clone();
        let result = self.loop_handle.insert_source(timer, move |_, (), state| {
            let mut screens = state.screens.iter_mut();
            if let Some(screen) = screens.find(|screen| screen.output == target) {
                screen.frame_timer = None;
            }
            state.send_frames(&target);
            TimeoutAction::Drop
        });
        match result {
            Ok(token) => screen.frame_timer = Some(token),
            Err(error) => {
                tracing::warn!("cannot set a timer: {error}");
                self.send_frames(output);
            }
        }
    }
}

/// For the text of a target in messages.
pub fn describe(target: &OutputTarget) -> String {
    match target {
        OutputTarget::Name(name) => format!("no output is called {name:?}"),
        OutputTarget::Toward(Toward::Step(_)) => "there is no other output".to_owned(),
        OutputTarget::Toward(_) => "there is no output on that side".to_owned(),
    }
}
