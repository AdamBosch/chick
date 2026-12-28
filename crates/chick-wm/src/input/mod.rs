//! Keyboard and pointer.

pub mod binds;
mod constraint;
pub mod drag;
pub mod focus;
pub mod pressed;
pub mod swipe;

use std::num::NonZeroU32;
use std::sync::LazyLock;
use std::time::Duration;

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, GestureBeginEvent as _,
    GestureSwipeUpdateEvent as _, InputBackend, InputEvent, KeyState, KeyboardKeyEvent,
    PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
};
use smithay::desktop::Window;
use smithay::input::keyboard::{FilterResult, Keysym};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, MotionEvent, PointerHandle, RelativeMotionEvent,
};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Point, SERIAL_COUNTER};

use crate::input::binds::Binds;
use crate::input::constraint::Movement;
use crate::input::swipe::Swipe;
use crate::layout::{Mode, Rect, confine};
use crate::state::{Found, Owner, State};
use chick_ipc::{Action, Step, WorkspaceTarget};

/// How far a wheel click scrolls, for mice that only report clicks.
const PIXELS_PER_CLICK: f64 = 15.0;

/// What the pointer is on.
enum Target {
    Window(Window),
    Layer,
    Other,
}

/// What a key does, if clients do not get it.
enum Press {
    Action(Action),
    /// Runs a command, even while the screen is locked, and maybe again.
    Command(String, bool),
    /// Switches to another virtual terminal.
    Terminal(i32),
    /// Only in a window: adds an output, or removes it.
    Plug,
    /// Leaves the overview, and goes to this window or to the selected one.
    Choose(Option<Window>),
}

impl State {
    pub fn on_input<B: InputBackend>(&mut self, event: InputEvent<B>) {
        if !matches!(
            event,
            InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }
        ) {
            self.on_activity();
        }
        match event {
            InputEvent::Keyboard { event } => self.on_key::<B>(&event),
            InputEvent::PointerMotionAbsolute { event } => {
                if let Some(position) = self.absolute_position::<B>(&event) {
                    // Such devices only tell places, but games want distances.
                    let last = self.pointed_at.replace(position).unwrap_or(position);
                    self.move_pointer(Movement {
                        event: RelativeMotionEvent {
                            delta: position - last,
                            delta_unaccel: position - last,
                            utime: event.time(),
                        },
                        target: position,
                        time: event.time_msec(),
                    });
                }
            }
            InputEvent::PointerMotion { event } => {
                if let Some(pointer) = self.seat.get_pointer() {
                    let from = pointer.current_location();
                    let to = from + event.delta();
                    let screens: Vec<Rect> = self.screens.iter().map(|s| s.rect).collect();
                    let to = confine(&screens, from.into(), to.into());
                    self.move_pointer(Movement {
                        event: RelativeMotionEvent {
                            delta: event.delta(),
                            delta_unaccel: event.delta_unaccel(),
                            utime: event.time(),
                        },
                        target: to.into(),
                        time: event.time_msec(),
                    });
                }
            }
            InputEvent::PointerButton { event } => self.on_button::<B>(&event),
            InputEvent::PointerAxis { event } => self.on_axis::<B>(&event),
            InputEvent::GestureSwipeBegin { event } => self.swipe = Swipe::begin(event.fingers()),
            InputEvent::GestureSwipeUpdate { event } => self.on_swipe(event.delta().into()),
            InputEvent::GestureSwipeEnd { .. } => self.swipe = None,
            _ => {}
        }
    }

    /// For devices that tell a place, not a distance. That place is on the outputs
    /// next to each other, in the order of the list, which is how they are shown
    /// in a window.
    fn absolute_position<B: InputBackend>(
        &self,
        event: &B::PointerMotionAbsoluteEvent,
    ) -> Option<Point<f64, Logical>> {
        let width = self.screens.iter().map(|screen| screen.rect.w).sum();
        let mut x = event.x_transformed(width);
        let last = self.screens.last()?;
        let mut screen = last;
        for next in &self.screens {
            screen = next;
            if x < f64::from(next.rect.w) || next.output == last.output {
                break;
            }
            x -= f64::from(next.rect.w);
        }
        let y = event.y_transformed(screen.rect.h);
        Some((f64::from(screen.rect.x) + x, f64::from(screen.rect.y) + y).into())
    }

    fn on_key<B: InputBackend>(&mut self, event: &B::KeyboardKeyEvent) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        self.stop_repeat();
        let code = event.key_code();
        let state = event.state();
        let serial = SERIAL_COUNTER.next_serial();
        let time = event.time_msec();
        let action = keyboard.input(self, code, state, serial, time, |this, modifiers, key| {
            if state == KeyState::Released {
                // Clients did not see it being pressed.
                return match this.pressed.taken.remove(&code) {
                    true => FilterResult::Intercept(None),
                    false => FilterResult::Forward,
                };
            }
            let symbol = key.raw_latin_sym_or_raw_current_sym();
            let all = [modifiers.ctrl, modifiers.alt, modifiers.shift];
            let press = if let Some(number) = binds::terminal(key.modified_sym()) {
                Press::Terminal(number)
            } else if this.backend.is_nested() && all == [true; 3] && symbol == Some(Keysym::o) {
                Press::Plug
            } else if let Some(key) = symbol
                && let Some(Action::Spawn(command)) = this.always_binds.get_own(modifiers, key)
            {
                Press::Command(command.clone(), binds::is_step(key))
            } else if let Some(action) =
                symbol.and_then(|symbol| this.binds().get(modifiers, symbol))
                && !this.is_locked()
            {
                Press::Action(action.clone())
            } else if let Some(choice) = symbol.and_then(|symbol| this.overview_key(symbol)) {
                Press::Choose(choice)
            } else {
                return FilterResult::Forward;
            };
            this.pressed.taken.insert(code);
            FilterResult::Intercept(Some(press))
        });
        match action.flatten() {
            Some(Press::Action(action)) => {
                if binds::repeats(&action) {
                    self.start_repeat(action.clone());
                }
                self.run_bind(action);
            }
            Some(Press::Command(command, repeats)) => {
                if repeats {
                    self.start_repeat(Action::Spawn(command.clone()));
                }
                self.start_shell(&command);
            }
            Some(Press::Terminal(number)) => self.backend.switch_terminal(number),
            Some(Press::Plug) => self.plug_output(),
            Some(Press::Choose(window)) => self.leave_overview(window),
            None => {}
        }
    }

    fn run_bind(&mut self, action: Action) {
        let text = action.to_string();
        if let Err(error) = self.run(action) {
            tracing::warn!("`{text}`: {error}");
        }
    }

    /// The key bindings in use.
    pub fn binds(&self) -> &Binds {
        // The mode always exists.
        static NONE: LazyLock<Binds> = LazyLock::new(|| Binds::empty(binds::Modifier::Super));
        self.modes.get(&self.mode).unwrap_or(&NONE)
    }

    fn start_repeat(&mut self, action: Action) {
        let input = &self.config.input;
        if input.repeat_rate == 0 {
            return;
        }
        let pause = Duration::from_secs(1) / u32::from(input.repeat_rate);
        let timer = Timer::from_duration(Duration::from_millis(input.repeat_delay.into()));
        let result = self.loop_handle.insert_source(timer, move |_, (), state| {
            match &action {
                Action::Spawn(command) => state.start_shell(command),
                action => state.run_bind(action.clone()),
            }
            TimeoutAction::ToDuration(pause)
        });
        match result {
            Ok(token) => self.pressed.repeat = Some(token),
            Err(error) => tracing::warn!("cannot set a timer: {error}"),
        }
    }

    pub fn stop_repeat(&mut self) {
        if let Some(token) = self.pressed.repeat.take() {
            self.loop_handle.remove(token);
        }
    }

    /// For when the backend stops telling about keys. Otherwise the ones that
    /// are down now, such as `super`, would stay down.
    pub fn release_keys(&mut self) {
        self.stop_repeat();
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let time = self.clock.now().as_millis();
        for code in keyboard.pressed_keys() {
            let taken = self.pressed.taken.remove(&code);
            let serial = SERIAL_COUNTER.next_serial();
            keyboard.input::<(), _>(self, code, KeyState::Released, serial, time, |_, _, _| {
                match taken {
                    true => FilterResult::Intercept(()),
                    false => FilterResult::Forward,
                }
            });
        }
    }

    fn on_motion(
        &mut self,
        pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
        time: u32,
    ) {
        // Clients do not see the pointer while it drags a window.
        let (under, target) = match self.drag {
            Some(_) => (None, Target::Other),
            None => self.target_at(location),
        };
        // After an action, the focus can be on another window than the one below
        // the pointer. That lasts until the pointer really moves.
        let before = pointer.current_location();
        let moved = before != location;
        let event = MotionEvent {
            location,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        pointer.motion(self, under, &event);
        pointer.frame(self);
        if self.drag.is_some() {
            self.follow_drag();
        } else if moved && !pointer.is_grabbed() {
            self.hover(location, target);
        }
        if moved && self.backend.draws(&self.cursor) {
            for screen in &self.screens {
                let near = |point: Point<f64, Logical>| near(screen.rect, point.into());
                if near(before) || near(location) {
                    self.backend.queue_redraw_of(&screen.output);
                }
            }
        }
    }

    fn target_at(&self, location: Point<f64, Logical>) -> (Option<Found>, Target) {
        let Some((found, owner)) = self.under(location) else {
            return (None, Target::Other);
        };
        let target = match owner {
            Owner::Window(placed) => Target::Window(placed.window.clone()),
            Owner::Layer(_) => Target::Layer,
            Owner::Menu | Owner::Lock => Target::Other,
        };
        (found, target)
    }

    /// Focuses the window under the pointer when it gets there.
    fn hover(&mut self, location: Point<f64, Logical>, mut target: Target) {
        if self.enter_output(location) {
            // Windows can have another place now.
            target = self.target_at(location).1;
        }
        let window = match target {
            Target::Window(window) => window,
            Target::Layer => {
                // Coming back from there counts as getting to the window.
                self.hovered = None;
                return;
            }
            Target::Other => return,
        };
        if self.hovered.as_ref() == Some(&window) {
            return;
        }
        let Some(placed) = self.placed().find(|placed| placed.window == window) else {
            return;
        };
        // Focusing a window that is partly off-screen would scroll it, and bring
        // the next one below the pointer, and so on.
        let area = self.screen_with(&window).map(|screen| screen.global_area());
        let covered = area.is_some_and(|area| area.covers(placed.rect));
        let visible = placed.mode != Mode::Tiled || placed.card.is_some() || covered;
        self.hovered = Some(window.clone());
        let menu_open = self.seat.get_keyboard().is_some_and(|k| k.is_grabbed());
        if self.config.input.focus_follows_mouse && visible && !menu_open {
            self.focus(&window, false);
        }
    }

    /// Focuses an output when the pointer gets there, even if it has no windows.
    /// Returns whether it is another one.
    fn enter_output(&mut self, location: Point<f64, Logical>) -> bool {
        let output = self.screen_at(location).map(|s| &s.output);
        if self.pointer_output.as_ref() == output {
            return false;
        }
        self.pointer_output = output.cloned();
        // Coming back counts as getting to a window.
        self.hovered = None;
        let menu_open = self.seat.get_keyboard().is_some_and(|k| k.is_grabbed());
        if self.config.input.focus_follows_mouse && !menu_open {
            self.focus_output_of_pointer();
        }
        true
    }

    fn focus_output_of_pointer(&mut self) {
        let name = self.pointer_output.as_ref().map(|output| output.name());
        if let Some(name) = name
            && self.workspaces.focused_output() != Some(&name)
        {
            self.workspaces.focus_output(&name);
            self.arrange();
        }
    }

    /// `raise` also puts a floating window on top.
    fn focus(&mut self, window: &Window, raise: bool) {
        if let Some(changed) = self.select(window) {
            if changed {
                self.arrange_windows();
            }
            return;
        }
        let focused = self.workspaces.active().focused() != Some(window)
            && self.workspaces.focus_window(window);
        if raise {
            self.workspaces.active_mut().raise(window);
        }
        let from_layer = self.clicked_layer.take().is_some();
        if focused || raise || from_layer {
            self.arrange();
        }
    }

    fn on_button<B: InputBackend>(&mut self, event: &B::PointerButtonEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let state = event.state();
        if self.overview_button(event.button_code(), state)
            || self.drag_button(event.button_code(), state)
        {
            return;
        }
        if state == ButtonState::Pressed && !pointer.is_grabbed() {
            let position = pointer.current_location();
            self.pointer_output = self.screen_at(position).map(|s| s.output.clone());
            self.focus_output_of_pointer();
            if let Some(layer) = self.layer_under(position)
                && layer.accepts_keyboard()
            {
                self.clicked_layer = Some(layer.wl_surface().clone());
                self.arrange();
            }
            let placed = self.placed_under(position);
            if let Some(window) = placed.map(|placed| placed.window.clone()) {
                self.focus(&window, true);
            }
        }
        let event = ButtonEvent {
            button: event.button_code(),
            state,
            serial: SERIAL_COUNTER.next_serial(),
            time: event.time_msec(),
        };
        pointer.button(self, &event);
        pointer.frame(self);
    }

    /// Handles a button that is pressed in the overview, unless it is for something in
    /// front of it, such as the bar. Clients see nothing of it.
    fn overview_button(&mut self, button: u32, state: ButtonState) -> bool {
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        let position = pointer.current_location();
        let screen = self.screen_at(position);
        let open = screen.is_some_and(|screen| screen.overview.is_some());
        if state == ButtonState::Released || !open || self.is_locked() || pointer.is_grabbed() {
            return false;
        }
        let window = match self.under(position) {
            Some((_, Owner::Window(placed))) => Some(placed.window.clone()),
            Some((_, Owner::Layer(layer))) if !layer.is_behind() => return false,
            Some((_, Owner::Menu | Owner::Lock)) => return false,
            _ => None,
        };
        self.pressed.buttons.insert(button);
        if let Some(window) = window {
            self.pointer_output = self.screen_at(position).map(|s| s.output.clone());
            // Also when the focus does not follow the pointer.
            self.focus(&window, false);
            match button {
                drag::LEFT => self.leave_overview(Some(window)),
                drag::RIGHT => self.run_bind(Action::Close),
                _ => {}
            }
        }
        true
    }

    /// Goes to another workspace that has windows, at most once until the fingers are lifted.
    fn on_swipe(&mut self, delta: (f64, f64)) {
        let distance = self.config.input.touchpad.swipe_distance;
        if distance == 0 || self.config.kiosk || self.is_locked() || self.in_overview() {
            self.swipe = None;
            return;
        }
        let swipe = self.swipe.as_mut();
        if let Some(step) = swipe.and_then(|swipe| swipe.moved(delta, distance.into())) {
            self.swipe = None;
            let index = self.workspaces.step_used_index(step == Step::Next);
            if index != self.workspaces.active_index()
                && let Some(number) = NonZeroU32::new(index as u32 + 1)
            {
                self.run_bind(Action::Workspace(WorkspaceTarget::Number(number)));
            }
        }
    }

    fn on_axis<B: InputBackend>(&mut self, event: &B::PointerAxisEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let source = event.source();
        let mut frame = AxisFrame::new(event.time_msec()).source(source);
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let clicks = event.amount_v120(axis);
            let amount = event
                .amount(axis)
                .or(clicks.map(|clicks| clicks / 120.0 * PIXELS_PER_CLICK))
                .unwrap_or(0.0);
            if amount != 0.0 {
                frame = frame.value(axis, amount);
                if let Some(clicks) = clicks {
                    frame = frame.v120(axis, clicks as i32);
                }
            } else if source == AxisSource::Finger && event.amount(axis).is_some() {
                // The finger was lifted.
                frame = frame.stop(axis);
            }
        }
        pointer.axis(self, frame);
        pointer.frame(self);
    }
}

/// Whether a cursor at this place can be seen on an output. Its picture also reaches
/// beyond the place it points at.
fn near(output: Rect, (x, y): (f64, f64)) -> bool {
    const REACH: i32 = 256;
    output.shrink(-REACH, -REACH).contains(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_reach_over_the_edge() {
        let output = Rect::new(1920, 0, 1920, 1080);
        assert!(near(output, (2000.0, 500.0)));
        assert!(near(output, (1900.0, 500.0)));
        assert!(!near(output, (1000.0, 500.0)));
    }
}
