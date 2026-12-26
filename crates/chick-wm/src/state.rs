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
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::socket::ListeningSocketSource;

use crate::backend::winit::Backend;
use crate::config::Config;
use crate::input::binds::Binds;
use crate::input::pressed::Pressed;
use crate::layout::{Direction, Options, Rect, Workspaces};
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
    /// Top, bottom, left, right.
    pub border: [SolidColorBuffer; 4],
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
    /// The windows of the active workspace, some of which can be off-screen.
    pub placed: Vec<Placed>,

    pub seat_state: SeatState<State>,
    pub seat: Seat<State>,
    pub pressed: Pressed,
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
            Action::ToggleFloating
            | Action::ToggleFullscreen
            | Action::ToggleMaximized
            | Action::FocusOutput(_)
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

    /// Where the content of a window goes.
    pub fn content(&self, rect: Rect) -> Rect {
        let border = self.border_width();
        rect.shrink(border, border)
    }

    pub fn border_width(&self) -> i32 {
        i32::try_from(self.theme.border.width).unwrap_or(0).min(100)
    }

    /// Finds a window, mapped or not, by its main surface.
    pub fn window_of(&self, surface: &WlSurface) -> Option<Window> {
        let mut all = self.workspaces.windows().chain(&self.unmapped);
        all.find(|window| window.wl_surface().as_deref() == Some(surface))
            .cloned()
    }

    /// Puts windows in their place, and gives the right one the focus. To be
    /// called whenever windows, workspaces or the screen change.
    pub fn arrange(&mut self) {
        let area = self.area();
        let workspace = self.workspaces.active_mut();
        workspace.scroll_to_focus(area, &self.options);
        let places = workspace.arrange(area, &self.options);
        let focused = workspace.focused().cloned();

        let mut old = std::mem::take(&mut self.placed);
        for (window, rect) in places {
            // Reusing the borders tells the renderer which ones changed.
            let known = old.iter().position(|placed| placed.window == window);
            let border = known.map(|index| old.swap_remove(index).border);
            let is_focused = focused.as_ref() == Some(&window);
            let placed = Placed {
                border: self.borders(border.unwrap_or_default(), rect, is_focused),
                window,
                rect,
            };
            let visible = area.overlaps(rect);
            self.configure(&placed.window, rect, is_focused, visible);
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
        for Placed { window, rect, .. } in old {
            if window.alive() {
                window.output_leave(&self.output);
                self.configure(&window, rect, false, false);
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
            .set_title(&format!("chick-wm: workspace {number}, {layout}"));
        self.backend.queue_redraw();
    }

    fn borders(
        &self,
        mut border: [SolidColorBuffer; 4],
        rect: Rect,
        focused: bool,
    ) -> [SolidColorBuffer; 4] {
        let colors = &self.theme.colors;
        let color = crate::render::color(if focused {
            colors.accent
        } else {
            colors.border
        });
        let width = self.border_width();
        let side = (width, (rect.h - 2 * width).max(0));
        let [top, bottom, left, right] = &mut border;
        top.update((rect.w, width), color);
        bottom.update((rect.w, width), color);
        left.update(side, color);
        right.update(side, color);
        border
    }

    /// Tells a window how to look. Sends nothing if it knows already.
    fn configure(&self, window: &Window, rect: Rect, focused: bool, visible: bool) {
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        let content = self.content(rect);
        toplevel.with_pending_state(|state| {
            state.size = Some((content.w, content.h).into());
            for tiled in [
                WindowState::TiledLeft,
                WindowState::TiledRight,
                WindowState::TiledTop,
                WindowState::TiledBottom,
            ] {
                state.states.set(tiled);
            }
            for (name, on) in [
                (WindowState::Activated, focused),
                // Lets it stop drawing.
                (WindowState::Suspended, !visible),
            ] {
                if on {
                    state.states.set(name);
                } else {
                    state.states.unset(name);
                }
            }
        });
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    /// Tells a new window which size it will get, so that it draws only once.
    pub fn configure_new(&self, window: &Window) {
        let area = self.area();
        let rect = self
            .workspaces
            .preview(window.clone(), area, &self.options)
            .unwrap_or(area);
        self.configure(window, rect, true, true);
        if let Some(toplevel) = window.toplevel() {
            toplevel.send_configure();
        }
    }

    pub fn map(&mut self, window: Window) {
        self.unmapped.retain(|other| *other != window);
        self.workspaces.active_mut().insert(window, &self.options);
        self.arrange();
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
        for kind in [WindowSurfaceType::POPUP, WindowSurfaceType::TOPLEVEL] {
            for Placed { window, rect, .. } in &self.placed {
                let content = self.content(*rect);
                if kind == WindowSurfaceType::TOPLEVEL && !content.contains(position.x, position.y)
                {
                    continue;
                }
                let origin = Point::from((content.x, content.y)) - window.geometry().loc;
                let kind = kind | WindowSurfaceType::SUBSURFACE;
                if let Some((surface, location)) =
                    window.surface_under(position - origin.to_f64(), kind)
                {
                    return Some((surface, (location + origin).to_f64()));
                }
            }
        }
        None
    }

    pub fn placed_under(&self, position: Point<f64, Logical>) -> Option<&Placed> {
        let mut placed = self.placed.iter();
        placed.find(|placed| placed.rect.contains(position.x, position.y))
    }

    /// Gives the pointer to another surface if things moved below it.
    pub fn refresh_pointer(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let location = pointer.current_location();
        let under = self.surface_under(location);
        if pointer.is_grabbed() || pointer.current_focus() == under.as_ref().map(|u| u.0.clone()) {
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
        let area = self.area();
        for Placed { window, rect, .. } in &self.placed {
            if area.overlaps(*rect) {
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
