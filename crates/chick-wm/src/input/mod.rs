//! Keyboard and pointer.

pub mod binds;
pub mod drag;
pub mod pressed;

use std::time::Duration;

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
    KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
};
use smithay::input::keyboard::FilterResult;
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::utils::{Logical, Point, SERIAL_COUNTER};

use crate::layout::Mode;
use crate::state::State;
use chick_ipc::Action;

/// How far a wheel click scrolls, for mice that only report clicks.
const PIXELS_PER_CLICK: f64 = 15.0;

impl State {
    pub fn on_input<B: InputBackend>(&mut self, event: InputEvent<B>) {
        match event {
            InputEvent::Keyboard { event } => self.on_key::<B>(&event),
            InputEvent::PointerMotionAbsolute { event } => {
                let position = event.position_transformed(self.output_geometry().size);
                self.on_motion(position, event.time_msec());
            }
            InputEvent::PointerButton { event } => self.on_button::<B>(&event),
            InputEvent::PointerAxis { event } => self.on_axis::<B>(&event),
            _ => {}
        }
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
            match symbol.and_then(|symbol| this.binds.get(modifiers, symbol)) {
                Some(action) => {
                    this.pressed.taken.insert(code);
                    FilterResult::Intercept(Some(action.clone()))
                }
                None => FilterResult::Forward,
            }
        });
        if let Some(Some(action)) = action {
            if binds::repeats(&action) {
                self.start_repeat(action.clone());
            }
            self.run(action);
        }
    }

    fn start_repeat(&mut self, action: Action) {
        let input = &self.config.input;
        if input.repeat_rate == 0 {
            return;
        }
        let pause = Duration::from_secs(1) / u32::from(input.repeat_rate);
        let timer = Timer::from_duration(Duration::from_millis(input.repeat_delay.into()));
        let result = self.loop_handle.insert_source(timer, move |_, (), state| {
            state.run(action.clone());
            TimeoutAction::ToDuration(pause)
        });
        match result {
            Ok(token) => self.pressed.repeat = Some(token),
            Err(error) => tracing::warn!("cannot set a timer: {error}"),
        }
    }

    fn stop_repeat(&mut self) {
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

    fn on_motion(&mut self, location: Point<f64, Logical>, time: u32) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        // Clients do not see the pointer while it drags a window.
        let under = match self.drag {
            Some(_) => None,
            None => self.surface_under(location),
        };
        // After an action, the focus can be on another window than the one below
        // the pointer. That lasts until the pointer really moves.
        let moved = pointer.current_location() != location;
        let event = MotionEvent {
            location,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        pointer.motion(self, under, &event);
        pointer.frame(self);
        if self.drag.is_some() {
            self.drag_motion();
        } else if moved && !pointer.is_grabbed() {
            self.hover(location);
        }
        if matches!(
            self.cursor,
            smithay::input::pointer::CursorImageStatus::Surface(_)
        ) {
            self.backend.queue_redraw();
        }
    }

    /// Focuses the window under the pointer when it gets there.
    fn hover(&mut self, location: Point<f64, Logical>) {
        let Some(placed) = self.placed_under(location) else {
            return;
        };
        if self.hovered.as_ref() == Some(&placed.window) {
            return;
        }
        let window = placed.window.clone();
        // Focusing a window that is partly off-screen would scroll it, and bring
        // the next one below the pointer, and so on.
        let visible = placed.mode != Mode::Tiled || self.area().covers(placed.rect);
        self.hovered = Some(window.clone());
        let menu_open = self.seat.get_keyboard().is_some_and(|k| k.is_grabbed());
        if self.config.input.focus_follows_mouse && visible && !menu_open {
            self.focus(&window, false);
        }
    }

    /// `raise` also puts a floating window on top.
    fn focus(&mut self, window: &smithay::desktop::Window, raise: bool) {
        let workspace = self.workspaces.active_mut();
        let focused = workspace.focused() != Some(window) && workspace.focus(window);
        if raise {
            workspace.raise(window);
        }
        if focused || raise {
            self.arrange();
        }
    }

    fn on_button<B: InputBackend>(&mut self, event: &B::PointerButtonEvent) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let state = event.state();
        if self.drag_button(event.button_code(), state) {
            return;
        }
        if state == ButtonState::Pressed && !pointer.is_grabbed() {
            let placed = self.placed_under(pointer.current_location());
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
