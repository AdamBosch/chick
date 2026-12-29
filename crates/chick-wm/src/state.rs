//! Everything the compositor knows, and what it does with windows.

use std::cell::Cell;
use std::collections::HashMap;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chick_common::theme::Theme;
use smithay::desktop::space::SpaceElement;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{PopupManager, Window, WindowSurfaceType};
use smithay::input::pointer::{CursorImageStatus, MotionEvent};
use smithay::input::{Seat, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{
    EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, channel,
};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State as WindowState;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::{Clock, IsAlive, Logical, Monotonic, Point, Rectangle, SERIAL_COUNTER};
use smithay::wayland::compositor::{get_parent, with_states};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::Layer as Level;
use smithay::wayland::shell::xdg::{
    SurfaceCachedState, ToplevelStateSet, ToplevelSurface, XdgToplevelSurfaceData,
};
use smithay::wayland::socket::ListeningSocketSource;
use smithay::xwayland::X11Surface;

use crate::backend::Backend;
use crate::config::Config;
use crate::input::binds::Binds;
use crate::input::drag::Drag;
use crate::input::focus::Focus;
use crate::input::pressed::Pressed;
use crate::input::swipe::Swipe;
use crate::ipc::Ipc;
use crate::label::{Design, Label};
use crate::layout::{
    Direction, Full, LayoutKind, Mode as WindowMode, Options, Place, Rect, Workspaces, confine,
};
use crate::motion::{Look, Motion, Switch, Timeline, Way};
use crate::overview::Card;
use crate::protocols::layer_shell::{Layer, visible_on};
use crate::protocols::session_lock::Lock;
use crate::protocols::windows::names;
use crate::protocols::{ClientState, Protocols};
use crate::reload::keymap;
use crate::rules::{Wishes, wishes};
use crate::scratchpad::Scratchpads;
use crate::screen::{Placed, Screen, describe, windows_on};
use crate::shapes::Border;
use crate::xwayland::{self, Loose, X11, menu_rect};
use chick_ipc::{Action, DEFAULT_MODE, LayoutTarget, Step, Toward, WorkspaceTarget};

/// A surface, and where it starts.
pub type Found = (WlSurface, Point<f64, Logical>);

/// What a surface belongs to.
pub enum Owner<'a> {
    Lock,
    Window(&'a Placed),
    Layer(&'a Layer),
    /// Of an X11 program.
    Menu,
}

pub struct State {
    pub display: DisplayHandle,
    pub loop_handle: LoopHandle<'static, State>,
    signal: LoopSignal,
    socket: OsString,
    children: Vec<Child>,
    pub clock: Clock<Monotonic>,
    pub started: Instant,

    /// From the command line, if not the usual one.
    pub config_path: Option<PathBuf>,
    pub config: Config,
    pub theme: Theme,
    pub options: Options,
    /// The sets of key bindings, by name.
    pub modes: HashMap<String, Binds>,
    /// Work in every mode, and while the screen is locked.
    pub always_binds: Binds,
    /// The set in use. It always exists.
    pub mode: String,

    pub backend: Backend,
    pub protocols: Protocols,
    pub ipc: Ipc,
    pub popups: PopupManager,
    pub x11: X11,

    pub workspaces: Workspaces<Window>,
    pub scratchpads: Scratchpads<Window>,
    /// Windows that have nothing to show yet.
    pub unmapped: Vec<Window>,
    /// Bars, wallpapers and so on. Newer ones are in front of older ones.
    pub layers: Vec<Layer>,
    /// The layer that was clicked last, if no window got the focus since.
    pub clicked_layer: Option<WlSurface>,
    /// Set while the screen is locked.
    pub lock: Option<Lock>,
    /// The outputs in use. There can be none for a while.
    pub screens: Vec<Screen>,
    /// When the last picture was made, counted like [`State::now`].
    pub drawn_at: Duration,
    /// Windows that appear the next time they are placed.
    pub opening: Vec<Window>,

    pub seat_state: SeatState<State>,
    pub seat: Seat<State>,
    pub pressed: Pressed,
    pub drag: Option<Drag>,
    /// Three fingers on the touchpad, until they changed the workspace.
    pub swipe: Option<Swipe>,
    /// The window under the pointer when it last moved.
    pub hovered: Option<Window>,
    /// The output the pointer was on when it last moved.
    pub pointer_output: Option<Output>,
    /// What a device that tells places, not distances, told last.
    pub pointed_at: Option<Point<f64, Logical>>,
    pub cursor: CursorImageStatus,
}

impl State {
    pub fn new(
        config: Config,
        theme: Theme,
        display: &mut Display<Self>,
        event_loop: &EventLoop<'static, Self>,
        mut backend: Backend,
    ) -> Result<Self, Box<dyn Error>> {
        let handle = display.handle();
        let loop_handle = event_loop.handle();
        let socket = listen(display, &loop_handle)?;

        let protocols = Protocols::new(&handle, &loop_handle, &mut backend);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&handle, "seat0");
        let input = &config.input;
        let (delay, rate) = (i32::from(input.repeat_delay), i32::from(input.repeat_rate));
        seat.add_keyboard(keymap(input), delay, rate)
            .map_err(|error| format!("cannot use the keyboard layout from the config: {error}"))?;
        seat.add_pointer();

        // Everything else works without it.
        let ipc = Ipc::listen(&socket, &loop_handle).unwrap_or_else(|error| {
            tracing::error!("chickctl will not work: {error}");
            Ipc::default()
        });
        let options = config.options();
        let (layouts, homes) = (config.workspace_layouts(), config.workspace_homes());
        Ok(Self {
            display: handle,
            loop_handle,
            signal: event_loop.get_signal(),
            socket,
            children: Vec::new(),
            clock: Clock::new(),
            started: Instant::now(),
            workspaces: Workspaces::new(&layouts, &homes, &options),
            modes: config.key_modes(backend.is_nested()),
            always_binds: config.always_binds(backend.is_nested()),
            mode: DEFAULT_MODE.to_owned(),
            options,
            config_path: None,
            config,
            theme,
            backend,
            protocols,
            ipc,
            popups: PopupManager::default(),
            x11: X11::default(),
            scratchpads: Scratchpads::default(),
            unmapped: Vec::new(),
            layers: Vec::new(),
            clicked_layer: None,
            lock: None,
            screens: Vec::new(),
            drawn_at: Duration::ZERO,
            opening: Vec::new(),
            pointer_output: None,
            pointed_at: None,
            seat_state,
            seat,
            pressed: Pressed::default(),
            drag: None,
            swipe: None,
            hovered: None,
            cursor: CursorImageStatus::default_named(),
        })
    }

    pub fn stop(&self) {
        self.signal.stop();
        self.signal.wakeup();
    }

    /// What programs need to find this compositor.
    pub fn environment(&self) -> Vec<(&'static str, OsString)> {
        let mut all = vec![
            ("WAYLAND_DISPLAY", self.socket.clone()),
            ("XDG_SESSION_TYPE", "wayland".into()),
            ("XDG_CURRENT_DESKTOP", "chick".into()),
        ];
        let display = self.x11.display;
        all.extend(display.map(|number| ("DISPLAY", format!(":{number}").into())));
        all
    }

    /// Runs a program as a client of this compositor.
    pub fn start<S: AsRef<OsStr>>(&mut self, program: &OsStr, arguments: &[S]) {
        // Forget the ones that ended.
        self.children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        match self.command(program, arguments).spawn() {
            Ok(child) => self.children.push(child),
            Err(error) => tracing::error!("cannot run {}: {error}", program.display()),
        }
    }

    /// Runs the program that everything is for. The compositor ends with it.
    pub fn start_only<S: AsRef<OsStr>>(
        &mut self,
        program: &OsStr,
        arguments: &[S],
    ) -> Result<(), Box<dyn Error>> {
        let (ended, wait) = channel::channel();
        self.loop_handle
            .insert_source(wait, |_, (), state| state.stop())
            .map_err(|error| error.error)?;
        let mut child = self
            .command(program, arguments)
            .spawn()
            .map_err(|error| format!("cannot run {}: {error}", program.display()))?;
        std::thread::spawn(move || {
            if let Ok(status) = child.wait() {
                tracing::info!("the program ended: {status}");
            }
            // Fails if the compositor ended first.
            let _ = ended.send(());
        });
        Ok(())
    }

    fn command<S: AsRef<OsStr>>(&self, program: &OsStr, arguments: &[S]) -> Command {
        let mut command = Command::new(program);
        command
            .args(arguments)
            // This one can belong to another compositor.
            .env_remove("DISPLAY")
            .envs(self.environment())
            .stdin(Stdio::null())
            // Ctrl+C in a terminal this was started from should not end it.
            .process_group(0);
        command
    }

    pub fn start_shell(&mut self, command: &str) {
        self.start(OsStr::new("sh"), &["-c", command]);
    }

    /// What is left for windows on the output with the focus, from its corner.
    pub fn area(&self) -> Rect {
        let screen = self.focused_screen();
        // Nothing is shown without an output, but actions still work.
        screen.map_or(Rect::new(0, 0, 1280, 720), |screen| screen.area)
    }

    /// The error is for the user.
    pub fn run(&mut self, action: Action) -> Result<(), String> {
        if self.is_locked() {
            // This includes quitting: what is behind it can be an open terminal.
            return Err("the screen is locked".to_owned());
        }
        // The action works with what is on the screen now.
        self.finish_drag_motion();
        tracing::debug!("action: {action}");
        self.check_overview(&action)?;
        let area = self.area();
        let before = self.workspaces.focused_output().map(str::to_owned);
        match action {
            Action::Spawn(command) => {
                self.start_shell(&command);
                return Ok(());
            }
            Action::Close => {
                let focused = self.focused_window();
                if let Some(toplevel) = focused.and_then(Window::toplevel) {
                    toplevel.send_close();
                } else if let Some(surface) = focused.and_then(Window::x11_surface)
                    && let Err(error) = surface.close()
                {
                    return Err(error.to_string());
                }
                return Ok(());
            }
            Action::Quit => {
                self.stop();
                return Ok(());
            }
            Action::KeyboardLayout(step) => {
                if let Some(keyboard) = self.seat.get_keyboard() {
                    keyboard.with_xkb_state(self, |mut keyboard| match step {
                        Step::Next => keyboard.cycle_next_layout(),
                        Step::Previous => keyboard.cycle_prev_layout(),
                    });
                }
                return Ok(());
            }
            Action::Mode(name) => {
                if !self.modes.contains_key(&name) {
                    return Err(format!("the config has no mode {name:?}"));
                }
                self.stop_repeat();
                self.mode = name;
                return Ok(());
            }
            Action::Reload => return self.reload(),
            Action::ToggleOverview => return self.toggle_overview(),
            Action::Focus(Toward::Step(step)) if self.in_overview() => {
                self.select_step(step == Step::Next);
            }
            Action::Focus(toward) => {
                let workspace = self.workspaces.active_mut();
                match direction(toward) {
                    Ok(direction) => workspace.focus_toward(direction, area, &self.options),
                    Err(step) => workspace.focus_step(step == Step::Next),
                }
            }
            Action::Move(toward) => {
                let workspace = self.workspaces.active_mut();
                match direction(toward) {
                    Ok(direction) => workspace.move_toward(direction, area, &self.options),
                    Err(step) => workspace.move_step(step == Step::Next),
                }
            }
            Action::Resize(width, height) => {
                let workspace = self.workspaces.active_mut();
                workspace.resize(width, height, area, &self.options);
            }
            Action::Workspace(target) => {
                let index = self.workspace_index(target)?;
                self.workspaces.show(index);
            }
            Action::MoveToWorkspace(target) => {
                let index = self.workspace_index(target)?;
                if self.config.workspaces.follow_window {
                    self.workspaces.follow_focused_to(index, &self.options);
                } else {
                    self.workspaces.move_focused_to(index, &self.options);
                }
            }
            Action::Layout(target) => {
                let workspace = self.workspaces.active_mut();
                let kind = match target {
                    LayoutTarget::Step(Step::Next) => workspace.kind().next(),
                    LayoutTarget::Step(Step::Previous) => workspace.kind().previous(),
                    LayoutTarget::Name(name) => {
                        let kind = name.parse::<LayoutKind>();
                        kind.map_err(|error| error.to_string())?
                    }
                };
                workspace.set_kind(kind);
            }
            Action::ToggleFloating => {
                let workspace = self.workspaces.active_mut();
                workspace.toggle_floating(area, &self.options);
            }
            Action::ToggleFullscreen => self.workspaces.active_mut().toggle_full(Full::Fullscreen),
            Action::ToggleMaximized => self.workspaces.active_mut().toggle_full(Full::Maximized),
            Action::FocusOutput(target) => {
                let Some(screen) = self.screen_toward(&target) else {
                    return Err(describe(&target));
                };
                let name = screen.output.name();
                self.workspaces.focus_output(&name);
            }
            Action::MoveToOutput(target) => {
                let Some(screen) = self.screen_toward(&target) else {
                    return Err(describe(&target));
                };
                let name = screen.output.name();
                if let Some(window) = self.workspaces.active().focused().cloned() {
                    self.workspaces
                        .move_to_output(&window, &name, &self.options);
                }
            }
            Action::ToggleScratchpad(name) => self.toggle_scratchpad(name.as_deref())?,
            Action::MoveToScratchpad => self.move_to_scratchpad(),
            Action::RestoreFromScratchpad => self.restore_from_scratchpad()?,
        }
        // The rest is about windows.
        self.clicked_layer = None;
        self.arrange();
        if self.workspaces.focused_output() != before.as_deref() {
            self.follow_focus();
        }
        Ok(())
    }

    /// Moves the pointer to the output with the focus, if it is on another one.
    fn follow_focus(&mut self) {
        let (Some(pointer), Some(screen)) = (self.seat.get_pointer(), self.focused_screen()) else {
            return;
        };
        let position = pointer.current_location();
        if self.drag.is_some() || screen.rect.contains(position.x, position.y) {
            return;
        }
        let focused = self.focused_window();
        let mut placed = screen.placed.iter();
        let placed = placed.find(|placed| Some(&placed.window) == focused);
        let target = placed.map_or(screen.rect, |placed| placed.rect);
        self.warp_pointer(target.center());
    }

    /// Puts the pointer somewhere else, without changing the focus.
    pub fn warp_pointer(&mut self, target: (f64, f64)) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let rects: Vec<Rect> = self.screens.iter().map(|screen| screen.rect).collect();
        let location = confine(&rects, target, target).into();
        let event = MotionEvent {
            location,
            serial: SERIAL_COUNTER.next_serial(),
            time: self.clock.now().as_millis(),
        };
        let under = self.surface_under(location);
        pointer.motion(self, under, &event);
        pointer.frame(self);
        self.pointer_output = self.screen_at(location).map(|s| s.output.clone());
        self.hovered = self.placed_under(location).map(|p| p.window.clone());
        self.backend.queue_redraw();
    }

    fn workspace_index(&self, target: WorkspaceTarget) -> Result<usize, String> {
        Ok(match target {
            WorkspaceTarget::Number(number) => {
                let index = number.get() as usize - 1;
                if index >= self.workspaces.all().count() {
                    return Err(format!("there is no workspace {number}"));
                }
                index
            }
            WorkspaceTarget::Step(step) => self.workspaces.step_index(step == Step::Next),
            WorkspaceTarget::Last => self.workspaces.last_index(),
        })
    }

    fn border_width(&self) -> i32 {
        i32::try_from(self.theme.border.width).unwrap_or(0).min(100)
    }

    /// Of the outer edge of the border.
    fn border_radius(&self) -> i32 {
        i32::try_from(self.theme.border.radius)
            .unwrap_or(0)
            .min(200)
    }

    /// Finds a window, mapped or not, by its main surface.
    pub fn window_of(&self, surface: &WlSurface) -> Option<Window> {
        let hidden = self.scratchpads.hidden();
        let mut all = self
            .workspaces
            .windows()
            .chain(&self.unmapped)
            .chain(hidden);
        all.find(|window| window.wl_surface().as_deref() == Some(surface))
            .cloned()
    }

    /// Finds the mapped window that has this surface somewhere.
    pub fn window_with(&self, surface: &WlSurface) -> Option<Window> {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        self.window_of(&root)
    }

    /// Puts windows in their place, and gives the right one the focus. To be
    /// called whenever windows, workspaces or the screen change.
    pub fn arrange(&mut self) {
        for screen in &mut self.screens {
            screen.backdrop_stale = true;
        }
        self.arrange_windows();
    }

    /// The same if only windows changed, and so the wallpaper is still where it was.
    pub fn arrange_windows(&mut self) {
        self.ipc.workspaces_stale = true;
        self.check_overviews();
        self.arrange_layers();
        self.arrange_lock();
        if let Some(drag) = &self.drag {
            let window = &drag.window;
            let shown = self.workspaces.output_with(window).is_some();
            let mode = self.workspaces.of_mut(window).and_then(|w| w.mode(window));
            if !shown || matches!(mode, None | Some(WindowMode::Full(_))) {
                // It closed, or is on another workspace now.
                self.end_drag();
            }
        }

        let now = self.now();
        let mut old: Vec<(usize, Placed)> = Vec::new();
        let times = &self.config.animations;
        for (index, screen) in self.screens.iter_mut().enumerate() {
            let was_open = screen.placed.iter().any(|placed| placed.card.is_some());
            old.extend(screen.placed.drain(..).map(|placed| (index, placed)));
            // Whether it goes to another workspace.
            let before = screen.workspace;
            screen.workspace = self.workspaces.index_on(&screen.output.name());
            let (length, way) = match (before, screen.workspace) {
                // It has the windows of all workspaces, so there is nothing to change.
                _ if screen.overview.is_some() => (0, Way::Fade),
                _ if was_open => (times.overview, Way::Fade),
                (Some(before), Some(after)) if after > before => (times.workspace, Way::Forward),
                (Some(before), Some(after)) if after < before => (times.workspace, Way::Back),
                _ => continue,
            };
            screen.switch = Timeline::new(now, length).map(|time| Switch {
                time,
                way,
                leaving: Vec::new(),
            });
        }
        for index in 0..self.screens.len() {
            let placed = self.arrange_screen(index, &mut old);
            self.screens[index].placed = placed;
        }
        self.opening.clear();
        for (index, placed) in old {
            let window = placed.window.clone();
            if window.alive() {
                for screen in &self.screens {
                    window.output_leave(&screen.output);
                }
                self.deactivate(&window);
            }
            // Only those that arrived now, and not ones that closed meanwhile.
            if let Some(switch) = &mut self.screens[index].switch
                && switch.time.begins_at(now)
                && placed.visible
            {
                switch.leaving.push(placed);
            }
        }

        let shown = self.focused_screen().is_some();
        let focused = self.focused_window().filter(|_| shown);
        let window = focused.and_then(Focus::of);
        let layer = self.layer_with_keyboard();
        let surface = match self.is_locked() {
            true => self.lock_with_keyboard().map(Focus::from),
            false => layer.map(|l| l.wl_surface().clone().into()).or(window),
        };
        if let Some(keyboard) = self.seat.get_keyboard()
            && keyboard.current_focus() != surface
        {
            keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
        }
        self.stack_x11();
        self.update_inhibition();
        let statuses = self.workspaces.statuses();
        let outputs: Vec<Output> = self.screens.iter().map(|s| s.output.clone()).collect();
        self.protocols
            .workspaces
            .update(&self.display, &outputs, statuses);
        // For when there is no bar.
        let number = self.workspaces.active_index() + 1;
        let layout = self.workspaces.active().kind();
        self.backend
            .set_title(format!("chick-wm: workspace {number}, {layout}"));
        self.backend.queue_redraw();
    }

    /// Places the windows of one output. Takes the ones it had before from `old`.
    fn arrange_screen(&mut self, index: usize, old: &mut Vec<(usize, Placed)>) -> Vec<Placed> {
        let Screen {
            output, rect, area, ..
        } = &self.screens[index];
        let scale = output.current_scale().integer_scale();
        let (output, screen, area) = (output.name(), *rect, *area);
        let mut lifted = None;
        let places = if self.screens[index].overview.is_some() {
            self.arrange_cards(&output, area)
        } else {
            let Some((workspace, _)) = self.workspaces.on_mut(&output) else {
                return Vec::new();
            };
            workspace.scroll_to_focus(area, &self.options);
            let mut places = workspace.arrange(area, &self.options);
            lifted = self.lift_tile(&mut places);
            places.into_iter().map(|place| (place, None)).collect()
        };
        let current = self.workspaces.focused_output() == Some(&output);
        let focused = self.focused_window().filter(|_| current).cloned();

        let mut all = Vec::with_capacity(places.len());
        for (mut place, mut card) in places {
            place.rect = place.rect.moved_by(screen);
            if place.mode == WindowMode::Full(Full::Fullscreen) {
                // It covers the bar too.
                place.rect = screen;
                place.wanted = Some((screen.w, screen.h));
            }
            let Place { rect, mode, .. } = place;
            let known = old.iter().position(|(_, p)| p.window == place.window);
            let known = known.map(|index| old.remove(index));
            let is_focused = focused.as_ref() == Some(&place.window);
            let loose = mode == WindowMode::Floating || lifted.as_ref() == Some(&place.window);
            let is_on = |other: &Screen| {
                !place.hidden && other.rect.overlaps(rect) && (loose || other.rect == screen)
            };
            let visible = self.screens.iter().any(is_on);
            match card {
                // It keeps its size.
                Some(_) => self.tell_shown(&place.window, is_focused, true),
                None => self.configure(&place, area, is_focused, visible),
            }
            for other in &self.screens {
                if is_on(other) {
                    let overlap = Rectangle::new(
                        (other.rect.x - rect.x, other.rect.y - rect.y).into(),
                        (other.rect.w, other.rect.h).into(),
                    );
                    place.window.output_enter(&other.output, overlap);
                } else {
                    place.window.output_leave(&other.output);
                }
            }
            let motion = self.motion(&place.window, rect, card.as_ref(), index, known.as_ref());
            // Reusing it tells the renderer whether it changed.
            let (mut border, seen, opaque, stale, label) = match known {
                Some((_, known)) => {
                    let label = known.card.and_then(|card| card.label);
                    (known.border, known.seen, known.opaque, known.stale, label)
                }
                None => (Border::default(), None, false, true, None),
            };
            let colors = &self.theme.colors;
            if let Some(card) = &mut card
                && let Some(letter) = card.letter
            {
                let design = Design::new(letter, scale, is_focused, colors);
                let label = label.filter(|label| label.design == design);
                card.label = Some(label.unwrap_or_else(|| Label::new(design)));
            }
            let color = match is_focused {
                true => colors.accent,
                false => colors.border,
            };
            let (width, radius) = match mode {
                WindowMode::Full(Full::Fullscreen) => (0, 0),
                _ => (self.border_width(), self.border_radius()),
            };
            border.update(width, radius, crate::render::color(color));
            all.push(Placed {
                border,
                motion,
                seen,
                opaque,
                stale,
                window: place.window,
                rect,
                card,
                mode,
                visible,
                loose,
            });
        }
        all
    }

    /// A tile that is being moved follows the pointer, in front of the others.
    fn lift_tile(&self, places: &mut Vec<Place<Window>>) -> Option<Window> {
        let drag = self.drag.as_ref()?;
        let pointer = self.seat.get_pointer()?;
        let (x, y) = drag.tile_offset(pointer.current_location())?;
        let index = places.iter().position(|p| p.window == drag.window)?;
        let mut place = places.remove(index);
        place.rect.x += x;
        place.rect.y += y;
        places.insert(0, place);
        Some(drag.window.clone())
    }

    /// How a window gets to its new place on a screen.
    fn motion(
        &self,
        window: &Window,
        rect: Rect,
        card: Option<&Card>,
        index: usize,
        known: Option<&(usize, Placed)>,
    ) -> Motion {
        let (now, times) = (self.now(), &self.config.animations);
        let appear = |length| Motion {
            open: Timeline::new(now, length),
            slide: None,
        };
        // The overview also has windows that could not be seen before.
        let known = known.filter(|(_, known)| card.is_none() || known.visible);
        let Some((before, known)) = known else {
            return match card {
                _ if self.opening.contains(window) => appear(times.open),
                Some(_) => appear(times.overview),
                None => Motion::default(),
            };
        };
        let target = card.map_or_else(|| Look::normal(rect), |card| card.look(rect));
        if known.target() == target {
            return known.motion;
        }
        let length = match known.card.is_some() == card.is_some() {
            true => times.slide,
            false => times.overview,
        };
        // The mouse has to feel direct. What cannot be seen need not move, and a
        // window that changes the output would cross the ones between.
        let slides = self.drag.is_none() && known.visible && *before == index;
        let time = Timeline::new(now, length).filter(|_| slides);
        // How far it appeared is still in `open`.
        let from = Motion {
            open: None,
            ..known.motion
        };
        let from = from.look(known.target(), now);
        Motion {
            slide: time.map(|time| (from, time)),
            ..known.motion
        }
    }

    /// Tells a window how to look. Sends nothing if it knows already.
    fn configure(&self, place: &Place<Window>, area: Rect, focused: bool, visible: bool) {
        let window = &place.window;
        let border = match place.mode {
            WindowMode::Full(Full::Fullscreen) => 0,
            _ => 2 * self.border_width(),
        };
        if let Some(surface) = window.x11_surface() {
            return configure_x11(surface, place, border / 2, focused, visible);
        }
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        let content = |(w, h): (i32, i32)| ((w - border).max(1), (h - border).max(1));
        let tiled = place.mode == WindowMode::Tiled;
        let resizing = self.drag.as_ref().is_some_and(|drag| drag.resizes(window));
        toplevel.with_pending_state(|state| {
            state.size = place.wanted.map(|size| content(size).into());
            state.bounds = Some(content((area.w, area.h)).into());
            for (name, on) in [
                (WindowState::Activated, focused),
                // Lets it stop drawing.
                (WindowState::Suspended, !visible),
                (WindowState::Resizing, resizing),
                (WindowState::TiledLeft, tiled),
                (WindowState::TiledRight, tiled),
                (WindowState::TiledTop, tiled),
                (WindowState::TiledBottom, tiled),
                (
                    WindowState::Fullscreen,
                    place.mode == WindowMode::Full(Full::Fullscreen),
                ),
                (
                    WindowState::Maximized,
                    place.mode == WindowMode::Full(Full::Maximized),
                ),
            ] {
                set(&mut state.states, name, on);
            }
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    /// Tells a window that it cannot be seen any more.
    pub fn deactivate(&self, window: &Window) {
        self.tell_shown(window, false, false);
    }

    /// Tells a window whether it can be seen, and nothing about its size.
    fn tell_shown(&self, window: &Window, focused: bool, visible: bool) {
        if let Some(surface) = window.x11_surface() {
            set_x11_states(surface, focused, visible);
        }
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|state| {
                set(&mut state.states, WindowState::Activated, focused);
                set(&mut state.states, WindowState::Resizing, false);
                set(&mut state.states, WindowState::Suspended, !visible);
            });
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            }
        }
    }

    /// Tells a new window which size it will get, so that it draws only once.
    pub fn configure_new(&self, window: &Window) {
        let area = self.area();
        let (wishes, _) = self.wishes(window);
        let place = if wishes.fullscreen == Some(true) {
            let screen = self.focused_screen().map_or(area, |screen| screen.rect);
            Place {
                window: window.clone(),
                rect: screen,
                mode: WindowMode::Full(Full::Fullscreen),
                wanted: Some((screen.w, screen.h)),
                hidden: false,
            }
        } else if wishes.floating == Some(true) {
            // X11 windows always have a size.
            let own = window.is_x11().then(|| self.outer_size(window));
            let size = wishes.size.or(own);
            Place {
                window: window.clone(),
                rect: size.map_or(area, |size| area.centered(size)),
                mode: WindowMode::Floating,
                wanted: size,
                hidden: false,
            }
        } else {
            let preview = self.workspaces.preview(window.clone(), area, &self.options);
            let rect = preview.unwrap_or(area);
            Place {
                window: window.clone(),
                rect,
                mode: WindowMode::Tiled,
                wanted: Some((rect.w, rect.h)),
                hidden: false,
            }
        };
        self.configure(&place, area, true, true);
        if let Some(toplevel) = window.toplevel() {
            toplevel.send_configure();
        }
    }

    /// How a window should open: what it asks for, unless the config says something
    /// else. Also the name of the scratchpad it goes to.
    pub fn wishes(&self, window: &Window) -> (Wishes, Option<String>) {
        let (title, app_id) = names(window);
        let mut wishes = wishes(&self.config.rules, &app_id, &title);
        let mut pads = self.config.scratchpads.iter();
        let pad = pads.find(|(name, pad)| {
            let mut pattern = pad.app_id.iter();
            pattern.any(|pattern| pattern.matches(&app_id)) && self.scratchpads.is_empty(name)
        });
        if let Some((_, pad)) = pad {
            wishes.floating = Some(true);
            wishes.size = pad.size.map(|(w, h)| (w.into(), h.into())).or(wishes.size);
        }
        wishes
            .floating
            .get_or_insert_with(|| wants_to_float(window));
        wishes
            .fullscreen
            .get_or_insert_with(|| wants_fullscreen(window));
        if let Some(surface) = window.x11_surface()
            && wishes.floating == Some(true)
            && xwayland::fixed_size(surface).is_some()
        {
            wishes
                .size
                .get_or_insert_with(|| self.floating_size(window));
        }
        (wishes, pad.map(|(name, _)| name.clone()))
    }

    /// The size a window takes, with its border.
    pub fn outer_size(&self, window: &Window) -> (i32, i32) {
        let size = window.geometry().size;
        let border = 2 * self.border_width();
        (size.w.max(1) + border, size.h.max(1) + border)
    }

    /// The size a window would like to have, with its border.
    pub fn floating_size(&self, window: &Window) -> (i32, i32) {
        let border = 2 * self.border_width();
        match window.x11_surface().and_then(xwayland::fixed_size) {
            Some(size) => (size.w + border, size.h + border),
            None => self.outer_size(window),
        }
    }

    pub fn map(&mut self, window: Window) {
        if let Some(surface) = window.x11_surface() {
            let loose = Cell::new(xwayland::floats(surface));
            window.user_data().insert_if_missing(|| Loose(loose));
        }
        self.opening.push(window.clone());
        self.unmapped.retain(|other| *other != window);
        self.clicked_layer = None;
        let (wishes, scratchpad) = self.wishes(&window);
        let fullscreen = wishes.fullscreen == Some(true);
        if scratchpad.is_some() {
            self.scratchpads.add(window.clone(), scratchpad);
        }
        let target = wishes.workspace.map(|number| number.saturating_sub(1));
        let target = target.filter(|index| *index != self.workspaces.active_index());
        if let Some(index) = target
            && let Some(status) = self.workspaces.statuses().into_iter().nth(index)
        {
            // It opens there without disturbing anyone.
            let screen = status.output.and_then(|name| self.screen_named(&name));
            let area = screen.map_or(self.area(), |screen| screen.area);
            let size = wishes.size.unwrap_or_else(|| self.outer_size(&window));
            if let Some(workspace) = self.workspaces.get_mut(index) {
                match wishes.floating {
                    Some(true) => workspace.insert_floating_as(window.clone(), size, area),
                    _ => workspace.insert(window.clone(), &self.options),
                }
                workspace.set_full(&window, fullscreen.then_some(Full::Fullscreen));
            }
            self.protocols.windows.add(&window);
            return self.arrange();
        }
        if wishes.floating == Some(true) {
            let parent = window.toplevel().and_then(|toplevel| toplevel.parent());
            let parent = parent.and_then(|parent| self.window_of(&parent));
            let x11 = window.x11_surface();
            let parent = parent.or_else(|| self.x11_parent(x11?));
            let screen = parent.as_ref().and_then(|parent| self.screen_with(parent));
            // It opens next to its parent, on whatever output that is.
            let within = screen.and_then(|screen| {
                let mut placed = screen.placed.iter();
                let placed = placed.find(|p| {
                    p.visible && p.card.is_none() && Some(&p.window) == parent.as_ref()
                })?;
                Some((screen.output.name(), placed.rect.relative_to(screen.rect)))
            });
            if let Some((output, _)) = &within {
                self.workspaces.focus_output(output);
            }
            let area = self.area();
            let within = within.map_or(area, |(_, rect)| rect);
            // It had no chance yet to take the size of a normal window.
            let size = match (wishes.size, fullscreen) {
                (Some(size), _) => size,
                (None, true) => (area.w * 3 / 4, area.h * 3 / 4),
                (None, false) => self.outer_size(&window),
            };
            let workspace = self.workspaces.active_mut();
            workspace.insert_floating(window.clone(), size, within, area);
            if wishes.size.is_some() {
                workspace.keep_float_size(&window);
            }
        } else {
            let workspace = self.workspaces.active_mut();
            workspace.insert(window.clone(), &self.options);
        }
        if fullscreen {
            let workspace = self.workspaces.active_mut();
            workspace.set_full(&window, Some(Full::Fullscreen));
        }
        self.protocols.windows.add(&window);
        if let Some(screen) = self.focused_screen_mut()
            && let Some(overview) = &mut screen.overview
        {
            overview.selected = Some(window);
        }
        self.arrange();
    }

    /// Follows the size of a floating window, which it can change by itself.
    pub fn follow_size(&mut self, window: &Window) {
        let size = self.outer_size(window);
        let answer = match window.toplevel() {
            Some(toplevel) => answer(toplevel),
            // What X11 windows are told is what they are.
            None => Some((true, true)),
        };
        let Some((floats, settled)) = answer else {
            return;
        };
        let resizing = self.drag.as_ref().is_some_and(|drag| drag.resizes(window));
        // What it shows can still be from when it was tiled or fullscreen.
        if floats
            && let Some(workspace) = self.workspaces.of_mut(window)
            && workspace.mode(window) == Some(WindowMode::Floating)
            && workspace.float_has_size(window, size, settled && !resizing)
        {
            return self.arrange_windows();
        }
        let mut placed = self.placed().filter(|placed| placed.window == *window);
        let card = placed.find_map(|placed| placed.card.as_ref());
        if card.is_some_and(|card| card.size != size) {
            // An answer to something from before the overview.
            drop(placed);
            self.arrange_windows();
        }
    }

    /// Whether an X11 window can choose its size.
    pub fn x11_floats(&self, window: &Window) -> bool {
        let mut all = self.workspaces.all();
        all.any(|workspace| workspace.mode(window) == Some(WindowMode::Floating))
    }

    /// A client wants to begin or end fullscreen.
    pub fn request_fullscreen(&mut self, window: &Window, on: bool) {
        if let Some(workspace) = self.workspaces.of_mut(window) {
            let now = workspace.mode(window) == Some(WindowMode::Full(Full::Fullscreen));
            if on != now {
                workspace.set_full(window, on.then_some(Full::Fullscreen));
                self.arrange();
            }
        } else if self.scratchpads.is_hidden(window) {
            // It only comes back when the user wants it.
        } else if let Some(surface) = window.x11_surface() {
            if let Err(error) = surface.set_fullscreen(on) {
                tracing::debug!("cannot tell an X11 window that it is fullscreen: {error}");
            }
            self.configure_new(window);
        } else if let Some(toplevel) = window.toplevel() {
            // Remembered here until it is mapped.
            toplevel.with_pending_state(|state| {
                set(&mut state.states, WindowState::Fullscreen, on);
            });
            if toplevel.is_initial_configure_sent() {
                self.configure_new(window);
            }
        }
    }

    /// Takes a window off its workspace. It is gone, or may come back.
    pub fn unmap(&mut self, window: &Window) {
        self.close_slowly(window);
        if self.hovered.as_ref() == Some(window) {
            self.hovered = None;
        }
        self.protocols.windows.remove(window);
        self.scratchpads.remove(window);
        if self.workspaces.remove(window) {
            self.arrange();
        }
    }

    /// The surface at this position, and where it starts.
    pub fn surface_under(
        &self,
        position: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.under(position)?.0
    }

    /// The window at this position, if nothing else is in front of it.
    pub fn placed_under(&self, position: Point<f64, Logical>) -> Option<&Placed> {
        match self.under(position)?.1 {
            Owner::Window(placed) => Some(placed),
            Owner::Layer(_) | Owner::Menu | Owner::Lock => None,
        }
    }

    pub fn layer_under(&self, position: Point<f64, Logical>) -> Option<&Layer> {
        match self.under(position)?.1 {
            Owner::Layer(layer) => Some(layer),
            Owner::Window(_) | Owner::Menu | Owner::Lock => None,
        }
    }

    /// What is at this position. The border of a window has no surface. The order
    /// is the same as in [`crate::render::Scene`].
    pub fn under(&self, position: Point<f64, Logical>) -> Option<(Option<Found>, Owner<'_>)> {
        const POPUP: WindowSurfaceType = WindowSurfaceType::POPUP;
        const TOPLEVEL: WindowSurfaceType = WindowSurfaceType::TOPLEVEL;
        let screen = self.screen_at(position)?;
        if let Some(lock) = &self.lock {
            let origin = Point::from((screen.rect.x, screen.rect.y));
            let surface = lock.surface_on(&screen.output)?;
            let found = under_from_surface_tree(surface, position, origin, WindowSurfaceType::ALL)?;
            return Some((Some((found.0, found.1.to_f64())), Owner::Lock));
        }
        let fullscreen = screen.has_fullscreen();
        let layer = |layer: &Layer, kind| {
            let origin = Point::from((layer.rect.x, layer.rect.y));
            let kind = kind | WindowSurfaceType::SUBSURFACE;
            let found = layer
                .surface
                .surface_under(position - origin.to_f64(), kind);
            found.map(|(surface, location)| (surface, (location + origin).to_f64()))
        };
        let on = |level, kind| {
            let mut layers = visible_on(&self.layers, &screen.output, level, fullscreen);
            layers.find_map(|l| layer(l, kind).map(|found| (Some(found), Owner::Layer(l))))
        };
        let window = |placed: &Placed, kind| {
            // Most windows have no menus, and finding that out is cheap.
            if kind == POPUP {
                let surface = placed.window.wl_surface()?;
                PopupManager::popups_for_surface(&surface).next()?;
            }
            if placed.card.is_some() {
                // Clients do not know about the smaller picture.
                return None;
            }
            let origin = placed.origin();
            let kind = kind | WindowSurfaceType::SUBSURFACE;
            let found = placed
                .window
                .surface_under(position - origin.to_f64(), kind);
            found.map(|(surface, location)| (surface, (location + origin).to_f64()))
        };
        let visible = || windows_on(&self.screens, screen);
        let popup = || {
            let popup =
                |p| window(p, WindowSurfaceType::POPUP).map(|f| (Some(f), Owner::Window(p)));
            visible().find_map(popup)
        };
        let content = || {
            let placed = visible().find(|p| p.rect.contains(position.x, position.y))?;
            let inside = placed.content().contains(position.x, position.y);
            let found = inside.then(|| window(placed, WindowSurfaceType::TOPLEVEL));
            Some((found.flatten(), Owner::Window(placed)))
        };
        let menu = || {
            self.x11.menus.iter().find_map(|menu| {
                let origin = Point::from((menu_rect(menu).x, menu_rect(menu).y));
                let found = menu.surface_under(position - origin.to_f64(), WindowSurfaceType::ALL);
                let (surface, location) = found?;
                Some((Some((surface, (location + origin).to_f64())), Owner::Menu))
            })
        };
        on(Level::Overlay, POPUP)
            .or_else(|| on(Level::Overlay, TOPLEVEL))
            .or_else(|| on(Level::Top, POPUP))
            .or_else(menu)
            .or_else(popup)
            .or_else(|| on(Level::Top, TOPLEVEL))
            .or_else(content)
            .or_else(|| on(Level::Bottom, POPUP | TOPLEVEL))
            .or_else(|| on(Level::Background, POPUP | TOPLEVEL))
    }

    pub fn set_cursor(&mut self, cursor: CursorImageStatus) {
        self.backend.show_cursor(&cursor);
        self.cursor = cursor;
        self.backend.queue_redraw();
    }

    /// Brings everything that follows the pointer up to date. To be called before
    /// drawing.
    pub fn refresh_pointer(&mut self) {
        self.finish_drag_motion();
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        if self.drag.is_some() || pointer.is_grabbed() {
            return;
        }
        let location = pointer.current_location();
        let under = self.surface_under(location);
        if pointer.current_focus() == under.as_ref().map(|u| u.0.clone()) {
            return;
        }
        let event = MotionEvent {
            location,
            serial: SERIAL_COUNTER.next_serial(),
            time: self.clock.now().as_millis(),
        };
        pointer.motion(self, under, &event);
        pointer.frame(self);
    }
}

fn set(states: &mut ToplevelStateSet, name: WindowState, on: bool) {
    if on {
        states.set(name);
    } else {
        states.unset(name);
    }
}

/// Tells an X11 window where it is, and how large.
fn configure_x11(
    surface: &X11Surface,
    place: &Place<Window>,
    border: i32,
    focused: bool,
    visible: bool,
) {
    let (w, h) = place.wanted.unwrap_or((place.rect.w, place.rect.h));
    let size = ((w - 2 * border).max(1), (h - 2 * border).max(1));
    let corner = (place.rect.x + border, place.rect.y + border);
    let rect = Rectangle::new(corner.into(), size.into());
    let fullscreen = place.mode == WindowMode::Full(Full::Fullscreen);
    let maximized = place.mode == WindowMode::Full(Full::Maximized);
    let result = (|| {
        if surface.geometry() != rect {
            surface.configure(rect).map_err(|error| error.to_string())?;
        }
        if surface.is_fullscreen() != fullscreen {
            let result = surface.set_fullscreen(fullscreen);
            result.map_err(|error| error.to_string())?;
        }
        if surface.is_maximized() != maximized {
            let result = surface.set_maximized(maximized);
            result.map_err(|error| error.to_string())?;
        }
        Ok::<_, String>(())
    })();
    if let Err(error) = result {
        // Only happens when Xwayland is gone.
        tracing::debug!("cannot configure an X11 window: {error}");
    }
    set_x11_states(surface, focused, visible);
}

fn set_x11_states(surface: &X11Surface, focused: bool, visible: bool) {
    let mut result = Ok(());
    if surface.is_activated() != focused {
        result = result.and(surface.set_activated(focused));
    }
    if surface.is_minimized() == visible {
        result = result.and(surface.set_suspended(!visible));
    }
    if let Err(error) = result {
        tracing::debug!("cannot configure an X11 window: {error}");
    }
}

/// Whether a window that is not mapped yet asked for this.
fn wants_fullscreen(window: &Window) -> bool {
    if let Some(surface) = window.x11_surface() {
        return surface.is_fullscreen();
    }
    window.toplevel().is_some_and(|toplevel| {
        toplevel.with_pending_state(|state| state.states.contains(WindowState::Fullscreen))
    })
}

/// Dialogs float, and windows that cannot be resized.
fn wants_to_float(window: &Window) -> bool {
    if let Some(surface) = window.x11_surface() {
        return xwayland::floats(surface);
    }
    let Some(toplevel) = window.toplevel() else {
        return false;
    };
    let (min, max) = with_states(toplevel.wl_surface(), |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let state = cached.current();
        (state.min_size, state.max_size)
    });
    toplevel.parent().is_some() || (min == max && min.w > 0 && min.h > 0)
}

/// Whether the picture of a window was made for floating, and whether it is the
/// answer to the last thing it was told.
fn answer(toplevel: &ToplevelSurface) -> Option<(bool, bool)> {
    with_states(toplevel.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
        let data = data.lock().ok()?;
        let shown = &data.current;
        let other = [
            WindowState::TiledLeft,
            WindowState::Fullscreen,
            WindowState::Maximized,
        ];
        let floats = !other.into_iter().any(|name| shown.states.contains(name));
        Some((floats, data.current_server_state().size == shown.size))
    })
}

pub fn direction(toward: Toward) -> Result<Direction, Step> {
    match toward {
        Toward::Left => Ok(Direction::Left),
        Toward::Right => Ok(Direction::Right),
        Toward::Up => Ok(Direction::Up),
        Toward::Down => Ok(Direction::Down),
        Toward::Step(step) => Err(step),
    }
}

/// Opens the socket for clients, and returns its name.
fn listen(
    display: &mut Display<State>,
    loop_handle: &LoopHandle<'static, State>,
) -> Result<OsString, Box<dyn Error>> {
    let socket = ListeningSocketSource::new_auto()?;
    let name = socket.socket_name().to_owned();
    loop_handle
        .insert_source(socket, |stream, (), state| {
            let data = Arc::new(ClientState::default());
            if let Err(error) = state.display.insert_client(stream, data) {
                tracing::warn!("cannot accept a client: {error}");
            }
        })
        .map_err(|error| error.error)?;

    // Only wakes up the loop. The main function then handles the messages, since
    // that needs the display and the state at the same time.
    let events = display.backend().poll_fd().try_clone_to_owned()?;
    loop_handle
        .insert_source(
            Generic::new(events, Interest::READ, Mode::Level),
            |_, _, _| Ok(PostAction::Continue),
        )
        .map_err(|error| error.error)?;
    tracing::info!("listening on {}", name.display());
    Ok(name)
}
