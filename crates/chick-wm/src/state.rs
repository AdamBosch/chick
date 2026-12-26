//! Everything the compositor knows, and what it does with windows.

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chick_common::theme::Theme;
use smithay::backend::renderer::element::solid::SolidColorBuffer;
use smithay::desktop::space::SpaceElement;
use smithay::desktop::{PopupManager, Window, WindowSurfaceType};
use smithay::input::keyboard::XkbConfig;
use smithay::input::pointer::{CursorImageStatus, MotionEvent};
use smithay::input::{Seat, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{
    EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken,
};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State as WindowState;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::{Clock, IsAlive, Logical, Monotonic, Point, Rectangle, SERIAL_COUNTER};
use smithay::wayland::compositor::{get_parent, with_states};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::xdg::{
    SurfaceCachedState, ToplevelStateSet, ToplevelSurface, XdgToplevelSurfaceData,
};
use smithay::wayland::socket::ListeningSocketSource;

use crate::backend::winit::Backend;
use crate::config::Config;
use crate::input::binds::Binds;
use crate::input::drag::Drag;
use crate::input::pressed::Pressed;
use crate::layout::{Direction, Full, Mode as WindowMode, Options, Place, Rect, Workspaces};
use crate::protocols::{ClientState, Protocols};
use chick_ipc::{Action, LayoutTarget, Step, Toward, WorkspaceTarget};

/// How long to wait before a client may draw again, if nothing on the screen
/// changed and so nothing else sets the pace.
const FRAME: Duration = Duration::from_millis(16);

/// A window on the workspace that is shown.
pub struct Placed {
    pub window: Window,
    /// Includes the border.
    pub rect: Rect,
    pub mode: WindowMode,
    /// Whether any of it is on the screen.
    pub visible: bool,
    pub border_width: i32,
    /// Top, bottom, left, right.
    pub border: [SolidColorBuffer; 4],
}

impl Placed {
    /// Where the content of the window goes.
    pub fn content(&self) -> Rect {
        let content = self.rect.shrink(self.border_width, self.border_width);
        if self.mode == WindowMode::Full(Full::Fullscreen) {
            // It can refuse to be that large.
            let size = self.window.geometry().size;
            return content.centered((size.w.min(content.w), size.h.min(content.h)));
        }
        content
    }

    /// Where its main surface starts, which can have a shadow around the content.
    pub fn origin(&self) -> Point<i32, Logical> {
        let content = self.content();
        Point::from((content.x, content.y)) - self.window.geometry().loc
    }
}

pub struct State {
    pub display: DisplayHandle,
    pub loop_handle: LoopHandle<'static, State>,
    signal: LoopSignal,
    socket: OsString,
    children: Vec<Child>,
    pub clock: Clock<Monotonic>,
    started: Instant,

    pub config: Config,
    pub theme: Theme,
    pub options: Options,
    pub binds: Binds,

    pub backend: Backend,
    pub output: Output,
    pub protocols: Protocols,
    pub popups: PopupManager,

    pub workspaces: Workspaces<Window>,
    /// Windows that have nothing to show yet.
    pub unmapped: Vec<Window>,
    /// The windows of the active workspace, from front to back.
    pub placed: Vec<Placed>,

    pub seat_state: SeatState<State>,
    pub seat: Seat<State>,
    pub pressed: Pressed,
    pub drag: Option<Drag>,
    /// The window under the pointer when it last moved.
    pub hovered: Option<Window>,
    pub cursor: CursorImageStatus,
    /// Set while clients wait for [`FRAME`] to pass.
    frame_timer: Option<RegistrationToken>,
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

        let output = backend.create_output();
        output.create_global::<Self>(&handle);
        let protocols = Protocols::new(&handle, &mut backend);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&handle, "seat0");
        let input = &config.input;
        let keyboard = XkbConfig {
            layout: &input.keyboard_layout,
            variant: &input.keyboard_variant,
            options: (!input.keyboard_options.is_empty()).then(|| input.keyboard_options.clone()),
            ..Default::default()
        };
        let (delay, rate) = (i32::from(input.repeat_delay), i32::from(input.repeat_rate));
        seat.add_keyboard(keyboard, delay, rate)
            .map_err(|error| format!("cannot use the keyboard layout from the config: {error}"))?;
        seat.add_pointer();

        let options = config.options();
        Ok(Self {
            display: handle,
            loop_handle,
            signal: event_loop.get_signal(),
            socket,
            children: Vec::new(),
            clock: Clock::new(),
            started: Instant::now(),
            workspaces: Workspaces::new(&config.workspace_layouts(), &options),
            // The only backend so far runs in a window.
            binds: config.binds(true),
            options,
            config,
            theme,
            backend,
            output,
            protocols,
            popups: PopupManager::default(),
            unmapped: Vec::new(),
            placed: Vec::new(),
            seat_state,
            seat,
            pressed: Pressed::default(),
            drag: None,
            hovered: None,
            cursor: CursorImageStatus::default_named(),
            frame_timer: None,
        })
    }

    pub fn stop(&self) {
        self.signal.stop();
        self.signal.wakeup();
    }

    /// Runs a program as a client of this compositor.
    pub fn start<S: AsRef<OsStr>>(&mut self, program: &OsStr, arguments: &[S]) {
        // Forget the ones that ended.
        self.children
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        let mut command = Command::new(program);
        command
            .args(arguments)
            .env("WAYLAND_DISPLAY", &self.socket)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_CURRENT_DESKTOP", "chick")
            // Without XWayland, this one belongs to another compositor.
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            // Ctrl+C in a terminal this was started from should not end it.
            .process_group(0);
        match command.spawn() {
            Ok(child) => self.children.push(child),
            Err(error) => tracing::error!("cannot run {}: {error}", program.display()),
        }
    }

    pub fn run(&mut self, action: Action) {
        tracing::debug!("action: {action}");
        let area = self.area();
        match action {
            Action::Spawn(command) => {
                self.start(OsStr::new("sh"), &["-c", &command]);
                return;
            }
            Action::Close => {
                let focused = self.workspaces.active().focused();
                if let Some(toplevel) = focused.and_then(Window::toplevel) {
                    toplevel.send_close();
                }
                return;
            }
            Action::Quit => return self.stop(),
            Action::KeyboardLayout(step) => {
                if let Some(keyboard) = self.seat.get_keyboard() {
                    keyboard.with_xkb_state(self, |mut keyboard| match step {
                        Step::Next => keyboard.cycle_next_layout(),
                        Step::Previous => keyboard.cycle_prev_layout(),
                    });
                }
                return;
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
                let index = self.workspace_index(target);
                self.workspaces.show(index);
            }
            Action::MoveToWorkspace(target) => {
                let index = self.workspace_index(target);
                self.workspaces.move_focused_to(index, &self.options);
            }
            Action::Layout(target) => {
                let workspace = self.workspaces.active_mut();
                let kind = match target {
                    LayoutTarget::Step(Step::Next) => workspace.kind().next(),
                    LayoutTarget::Step(Step::Previous) => workspace.kind().previous(),
                    LayoutTarget::Name(name) => match name.parse() {
                        Ok(kind) => kind,
                        Err(error) => return tracing::warn!("{error}"),
                    },
                };
                workspace.set_kind(kind);
            }
            Action::ToggleFloating => {
                let workspace = self.workspaces.active_mut();
                workspace.toggle_floating(area, &self.options);
            }
            Action::ToggleFullscreen => self.workspaces.active_mut().toggle_full(Full::Fullscreen),
            Action::ToggleMaximized => self.workspaces.active_mut().toggle_full(Full::Maximized),
            Action::FocusOutput(_)
            | Action::MoveToOutput(_)
            | Action::ToggleScratchpad(_)
            | Action::MoveToScratchpad
            | Action::Mode(_)
            | Action::Reload => return tracing::warn!("`{action}` is not supported yet"),
        }
        self.arrange();
    }

    fn workspace_index(&self, target: WorkspaceTarget) -> usize {
        match target {
            WorkspaceTarget::Number(number) => number.get() as usize - 1,
            WorkspaceTarget::Step(step) => self.workspaces.step_index(step == Step::Next),
            WorkspaceTarget::Last => self.workspaces.last_index(),
        }
    }

    /// The space for windows.
    pub fn area(&self) -> Rect {
        let size = self.output_geometry().size;
        Rect::new(0, 0, size.w, size.h)
    }

    pub fn output_geometry(&self) -> Rectangle<i32, Logical> {
        let scale = self.output.current_scale().fractional_scale();
        let mode = self.output.current_mode();
        let size = mode.map(|mode| mode.size).unwrap_or_default();
        Rectangle::from_size(size.to_f64().to_logical(scale).to_i32_round())
    }

    fn border_width(&self) -> i32 {
        i32::try_from(self.theme.border.width).unwrap_or(0).min(100)
    }

    /// Finds a window, mapped or not, by its main surface.
    pub fn window_of(&self, surface: &WlSurface) -> Option<Window> {
        let mut all = self.workspaces.windows().chain(&self.unmapped);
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
        let area = self.area();
        let workspace = self.workspaces.active_mut();
        let dragged = self.drag.as_ref().map(|drag| &drag.window);
        let dragged = dragged.map(|window| workspace.mode(window));
        if matches!(dragged, Some(None | Some(WindowMode::Full(_)))) {
            // It closed, or is on another workspace now.
            self.end_drag();
        }
        let workspace = self.workspaces.active_mut();
        workspace.scroll_to_focus(area, &self.options);
        let mut places = workspace.arrange(area, &self.options);
        let focused = workspace.focused().cloned();
        self.lift_tile(&mut places);

        let mut old = std::mem::take(&mut self.placed);
        for place in places {
            let Place { rect, mode, .. } = place;
            // Reusing the borders tells the renderer which ones changed.
            let known = old.iter().position(|placed| placed.window == place.window);
            let border = known.map(|index| old.swap_remove(index).border);
            let border_width = match mode {
                WindowMode::Full(Full::Fullscreen) => 0,
                _ => self.border_width(),
            };
            let is_focused = focused.as_ref() == Some(&place.window);
            let visible = !place.hidden && area.overlaps(rect);
            self.configure(&place, is_focused, visible);
            let placed = Placed {
                border: self.borders(border.unwrap_or_default(), rect, border_width, is_focused),
                border_width,
                window: place.window,
                rect,
                mode,
                visible,
            };
            if visible {
                let overlap = Rectangle::new(
                    (area.x - rect.x, area.y - rect.y).into(),
                    (area.w, area.h).into(),
                );
                placed.window.output_enter(&self.output, overlap);
            } else {
                placed.window.output_leave(&self.output);
            }
            self.placed.push(placed);
        }
        for Placed { window, .. } in old {
            if window.alive() {
                window.output_leave(&self.output);
                self.deactivate(&window);
            }
        }

        let surface = focused.and_then(|window| window.wl_surface().map(|s| s.into_owned()));
        if let Some(keyboard) = self.seat.get_keyboard()
            && keyboard.current_focus() != surface
        {
            keyboard.set_focus(self, surface, SERIAL_COUNTER.next_serial());
        }
        // The only place to show this without a bar.
        let number = self.workspaces.active_index() + 1;
        let layout = self.workspaces.active().kind();
        self.backend
            .set_title(format!("chick-wm: workspace {number}, {layout}"));
        self.backend.queue_redraw();
    }

    /// A tile that is being moved follows the pointer, in front of the others.
    fn lift_tile(&self, places: &mut Vec<Place<Window>>) {
        let (Some(drag), Some(pointer)) = (&self.drag, self.seat.get_pointer()) else {
            return;
        };
        let offset = drag.tile_offset(pointer.current_location());
        let index = places.iter().position(|p| p.window == drag.window);
        if let (Some((x, y)), Some(index)) = (offset, index) {
            let mut place = places.remove(index);
            place.rect.x += x;
            place.rect.y += y;
            places.insert(0, place);
        }
    }

    fn borders(
        &self,
        mut border: [SolidColorBuffer; 4],
        rect: Rect,
        width: i32,
        focused: bool,
    ) -> [SolidColorBuffer; 4] {
        let colors = &self.theme.colors;
        let color = crate::render::color(if focused {
            colors.accent
        } else {
            colors.border
        });
        let side = (width, (rect.h - 2 * width).max(0));
        let [top, bottom, left, right] = &mut border;
        top.update((rect.w, width), color);
        bottom.update((rect.w, width), color);
        left.update(side, color);
        right.update(side, color);
        border
    }

    /// Tells a window how to look. Sends nothing if it knows already.
    fn configure(&self, place: &Place<Window>, focused: bool, visible: bool) {
        let window = &place.window;
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        let border = match place.mode {
            WindowMode::Full(Full::Fullscreen) => 0,
            _ => 2 * self.border_width(),
        };
        let content = |(w, h): (i32, i32)| ((w - border).max(1), (h - border).max(1));
        let area = self.area();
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
    fn deactivate(&self, window: &Window) {
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|state| {
                set(&mut state.states, WindowState::Activated, false);
                set(&mut state.states, WindowState::Resizing, false);
                set(&mut state.states, WindowState::Suspended, true);
            });
            if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure();
            }
        }
    }

    /// Tells a new window which size it will get, so that it draws only once.
    pub fn configure_new(&self, window: &Window) {
        let area = self.area();
        let place = if wants_fullscreen(window) {
            Place {
                window: window.clone(),
                rect: area,
                mode: WindowMode::Full(Full::Fullscreen),
                wanted: Some((area.w, area.h)),
                hidden: false,
            }
        } else if wants_to_float(window) {
            Place {
                window: window.clone(),
                rect: area,
                mode: WindowMode::Floating,
                wanted: None,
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
        self.configure(&place, true, true);
        if let Some(toplevel) = window.toplevel() {
            toplevel.send_configure();
        }
    }

    /// The size a window takes, with its border.
    fn outer_size(&self, window: &Window) -> (i32, i32) {
        let size = window.geometry().size;
        let border = 2 * self.border_width();
        (size.w.max(1) + border, size.h.max(1) + border)
    }

    pub fn map(&mut self, window: Window) {
        self.unmapped.retain(|other| *other != window);
        let fullscreen = wants_fullscreen(&window);
        if wants_to_float(&window) {
            let area = self.area();
            let parent = window.toplevel().and_then(|toplevel| toplevel.parent());
            let parent = parent.and_then(|parent| self.window_of(&parent));
            let parent = self
                .placed
                .iter()
                .find(|p| Some(&p.window) == parent.as_ref());
            let within = parent.filter(|p| p.visible).map_or(area, |p| p.rect);
            // It had no chance yet to take the size of a normal window.
            let size = match fullscreen {
                true => (area.w * 3 / 4, area.h * 3 / 4),
                false => self.outer_size(&window),
            };
            let workspace = self.workspaces.active_mut();
            workspace.insert_floating(window.clone(), size, within, area);
        } else {
            let workspace = self.workspaces.active_mut();
            workspace.insert(window.clone(), &self.options);
        }
        if fullscreen {
            let workspace = self.workspaces.active_mut();
            workspace.set_full(&window, Some(Full::Fullscreen));
        }
        self.arrange();
    }

    /// Follows the size of a floating window, which it can change by itself.
    pub fn follow_size(&mut self, window: &Window) {
        let size = self.outer_size(window);
        let Some((floats, settled)) = window.toplevel().and_then(answer) else {
            return;
        };
        let resizing = self.drag.as_ref().is_some_and(|drag| drag.resizes(window));
        // What it shows can still be from when it was tiled or fullscreen.
        if floats
            && let Some(workspace) = self.workspaces.of_mut(window)
            && workspace.mode(window) == Some(WindowMode::Floating)
            && workspace.float_has_size(window, size, settled && !resizing)
        {
            self.arrange();
        }
    }

    /// A client wants to begin or end fullscreen.
    pub fn request_fullscreen(&mut self, window: &Window, on: bool) {
        if let Some(workspace) = self.workspaces.of_mut(window) {
            let now = workspace.mode(window) == Some(WindowMode::Full(Full::Fullscreen));
            if on != now {
                workspace.set_full(window, on.then_some(Full::Fullscreen));
                self.arrange();
            }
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
        if self.hovered.as_ref() == Some(window) {
            self.hovered = None;
        }
        if self.workspaces.remove(window) {
            self.arrange();
        }
    }

    /// The surface at this position, and where it starts.
    pub fn surface_under(
        &self,
        position: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        // Popups can be over other windows.
        let popups = self.placed.iter().filter(|placed| placed.visible);
        let popups = popups.map(|placed| (placed, WindowSurfaceType::POPUP));
        let window = self.placed_under(position).filter(|placed| {
            let content = placed.content();
            content.contains(position.x, position.y)
        });
        let window = window.map(|placed| (placed, WindowSurfaceType::TOPLEVEL));
        popups.chain(window).find_map(|(placed, kind)| {
            let origin = placed.origin();
            let kind = kind | WindowSurfaceType::SUBSURFACE;
            let found = placed
                .window
                .surface_under(position - origin.to_f64(), kind);
            found.map(|(surface, location)| (surface, (location + origin).to_f64()))
        })
    }

    pub fn placed_under(&self, position: Point<f64, Logical>) -> Option<&Placed> {
        let mut visible = self.placed.iter().filter(|placed| placed.visible);
        visible.find(|placed| placed.rect.contains(position.x, position.y))
    }

    pub fn set_cursor(&mut self, cursor: CursorImageStatus) {
        self.backend.show_cursor(&cursor);
        self.cursor = cursor;
        self.backend.queue_redraw();
    }

    /// Gives the pointer to another surface if things moved below it.
    pub fn refresh_pointer(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let location = pointer.current_location();
        let under = self.surface_under(location);
        if self.drag.is_some()
            || pointer.is_grabbed()
            || pointer.current_focus() == under.as_ref().map(|u| u.0.clone())
        {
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

    /// Lets the visible windows draw again.
    pub fn send_frames(&mut self) {
        let time = self.started.elapsed();
        for Placed {
            window, visible, ..
        } in &self.placed
        {
            if *visible {
                window.send_frame(&self.output, time, Some(Duration::ZERO), |_, _| {
                    Some(self.output.clone())
                });
            }
        }
        if let CursorImageStatus::Surface(surface) = &self.cursor {
            smithay::desktop::utils::send_frames_surface_tree(
                surface,
                &self.output,
                time,
                Some(Duration::ZERO),
                |_, _| Some(self.output.clone()),
            );
        }
    }

    /// Like [`Self::send_frames`], a bit later.
    pub fn send_frames_soon(&mut self) {
        if self.frame_timer.is_some() {
            return;
        }
        let timer = Timer::from_duration(FRAME);
        let result = self.loop_handle.insert_source(timer, |_, (), state| {
            state.frame_timer = None;
            state.send_frames();
            TimeoutAction::Drop
        });
        match result {
            Ok(token) => self.frame_timer = Some(token),
            Err(error) => {
                tracing::warn!("cannot set a timer: {error}");
                self.send_frames();
            }
        }
    }
}

fn set(states: &mut ToplevelStateSet, name: WindowState, on: bool) {
    if on {
        states.set(name);
    } else {
        states.unset(name);
    }
}

/// Whether a window that is not mapped yet asked for this.
fn wants_fullscreen(window: &Window) -> bool {
    window.toplevel().is_some_and(|toplevel| {
        toplevel.with_pending_state(|state| state.states.contains(WindowState::Fullscreen))
    })
}

/// Dialogs float, and windows that cannot be resized.
fn wants_to_float(window: &Window) -> bool {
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

fn direction(toward: Toward) -> Result<Direction, Step> {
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
