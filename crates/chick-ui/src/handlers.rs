//! Turns Wayland events into calls to the program.

use std::time::Duration;

use smithay_client_toolkit::compositor::CompositorHandler;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::{OutputData, OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::client::protocol::wl_keyboard::WlKeyboard;
use smithay_client_toolkit::reexports::client::protocol::wl_output::{Transform, WlOutput};
use smithay_client_toolkit::reexports::client::protocol::wl_pointer::WlPointer;
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, Proxy, QueueHandle};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::{self, WpFractionalScaleManagerV1},
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::{self, WpViewport},
    wp_viewporter::{self, WpViewporter},
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers, RepeatInfo,
};
use smithay_client_toolkit::seat::pointer::{self, CursorIcon, PointerHandler, ThemeSpec};
use smithay_client_toolkit::seat::pointer::{PointerEventKind, ThemedPointer};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::session_lock::{
    SessionLock, SessionLockHandler, SessionLockSurface, SessionLockSurfaceConfigure,
};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};

use zeroize::Zeroize;

use crate::app::{App, State};
use crate::input::{Key, KeyboardEvent, PointerEvent, PointerKind};
use crate::output::{Output, OutputId};
use crate::scale::Scale;
use crate::surface::SurfaceId;

/// A user's set of input devices. Nearly always there is exactly one.
pub(crate) struct Seat {
    seat: WlSeat,
    pointer: Option<ThemedPointer>,
    keyboard: Option<WlKeyboard>,
    modifiers: Modifiers,
    /// `None` if keys do not repeat, or if the compositor repeats them.
    repeat: Option<RepeatSpeed>,
    /// The key that repeats while it is held down.
    pub held: Option<HeldKey>,
    pub pointer_focus: Option<SurfaceId>,
    pub keyboard_focus: Option<SurfaceId>,
}

#[derive(Clone, Copy)]
struct RepeatSpeed {
    delay: Duration,
    interval: Duration,
}

pub(crate) struct HeldKey {
    event: KeyEvent,
    /// Tells its timer apart from those of earlier keys.
    id: u64,
}

impl Drop for HeldKey {
    fn drop(&mut self) {
        // It may be part of a password.
        self.event.utf8.zeroize();
    }
}

impl Seat {
    fn new(seat: WlSeat) -> Self {
        Self {
            seat,
            pointer: None,
            keyboard: None,
            modifiers: Modifiers::default(),
            repeat: None,
            held: None,
            pointer_focus: None,
            keyboard_focus: None,
        }
    }

    /// Uses the cursor-shape protocol, or else the cursor theme.
    pub fn show_cursor(&self, connection: &Connection, icon: CursorIcon) {
        if let Some(pointer) = &self.pointer
            && let Err(error) = pointer.set_cursor(connection, icon)
        {
            tracing::debug!("cannot show cursor {}: {error}", icon.name());
        }
    }

    fn drop_pointer(&mut self) {
        self.pointer_focus = None;
        self.pointer = None;
    }

    fn drop_keyboard(&mut self) {
        self.keyboard_focus = None;
        self.held = None;
        self.repeat = None;
        self.modifiers = Modifiers::default();
        if let Some(keyboard) = self.keyboard.take()
            && keyboard.version() >= 3
        {
            keyboard.release();
        }
    }
}

impl<A: App> State<A> {
    fn surface_closed(&mut self, id: SurfaceId) {
        self.ui.close(id);
        self.app.closed(&mut self.ui, id);
    }

    fn seat(&mut self, seat: &WlSeat) -> &mut Seat {
        let seats = &mut self.ui.seats;
        let index = seats.iter().position(|known| known.seat == *seat);
        let index = index.unwrap_or_else(|| {
            seats.push(Seat::new(seat.clone()));
            seats.len() - 1
        });
        &mut seats[index]
    }

    fn seat_of_keyboard(&mut self, keyboard: &WlKeyboard) -> Option<&mut Seat> {
        let mut seats = self.ui.seats.iter_mut();
        seats.find(|seat| seat.keyboard.as_ref() == Some(keyboard))
    }

    /// Passes a key to the focused surface.
    fn key(&mut self, keyboard: &WlKeyboard, event: KeyEvent, wrap: fn(Key) -> KeyboardEvent) {
        let Some(seat) = self.seat_of_keyboard(keyboard) else {
            return;
        };
        let modifiers = seat.modifiers;
        if let Some(id) = seat.keyboard_focus {
            let event = wrap(Key::from_wayland(event, modifiers));
            self.app.keyboard(&mut self.ui, id, event);
        }
    }
}

/// Key repeat. `smithay-client-toolkit` has this too, but as of 0.21.1 it panics
/// if a keyboard is unplugged while a key is held.
impl<A: App> State<A> {
    fn start_repeat(&mut self, keyboard: &WlKeyboard, event: KeyEvent) {
        self.ui.next_id += 1;
        let id = self.ui.next_id;
        // From here on the text is cleared, also if the key does not repeat.
        let held = HeldKey { event, id };
        let Some(seat) = self.seat_of_keyboard(keyboard) else {
            return;
        };
        // As in the default keymaps, everything else repeats.
        if held.event.keysym.is_modifier_key() || seat.keyboard_focus.is_none() {
            return;
        }
        let Some(speed) = seat.repeat else {
            return;
        };
        seat.held = Some(held);

        let keyboard = keyboard.clone();
        let timer = Timer::from_duration(speed.delay);
        let added = (self.ui.loop_handle).insert_source(timer, move |_, _, state| {
            let seat = state.seat_of_keyboard(&keyboard);
            let held = seat.and_then(|seat| seat.held.as_ref());
            // The timer is not stopped when the key is released. It ends here.
            let Some(held) = held.filter(|held| held.id == id) else {
                return TimeoutAction::Drop;
            };
            let event = held.event.clone();
            state.key(&keyboard, event, KeyboardEvent::Repeat);
            TimeoutAction::ToDuration(speed.interval)
        });
        if let Err(error) = added {
            tracing::warn!("cannot repeat keys: {error}");
        }
    }
}

impl<A: App> CompositorHandler for State<A> {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &WlSurface,
        factor: i32,
    ) {
        // Otherwise the exact scale comes through `ScaleListener`.
        if !self.ui.has_fractional_scale()
            && let Some(id) = self.ui.find_surface(surface)
            && let Some(surface) = self.ui.surfaces.get_mut(&id)
        {
            surface.set_scale(Scale::from_integer(factor));
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        if let Some(id) = self.ui.find_surface(surface)
            && let Some(surface) = self.ui.surfaces.get_mut(&id)
        {
            surface.frame_shown();
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl<A: App> LayerShellHandler for State<A> {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if let Some(id) = self.ui.find_surface(layer.wl_surface()) {
            self.surface_closed(id);
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if let Some(id) = self.ui.find_surface(layer.wl_surface())
            && let Some(surface) = self.ui.surfaces.get_mut(&id)
        {
            surface.configure(configure.new_size);
        }
    }
}

impl<A: App> SessionLockHandler for State<A> {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.app.locked(&mut self.ui);
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.app.lock_ended(&mut self.ui);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        lock_surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        if let Some(id) = self.ui.find_surface(lock_surface.wl_surface())
            && let Some(surface) = self.ui.surfaces.get_mut(&id)
        {
            surface.configure(configure.new_size);
        }
    }
}

impl<A: App> OutputHandler for State<A> {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.ui.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        if let Some(info) = self.ui.outputs.info(&output) {
            let output = Output::from_info(&info);
            tracing::debug!("new output: {output:?}");
            self.app.output_added(&mut self.ui, &output);
        }
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        if let Some(info) = self.ui.outputs.info(&output) {
            let output = Output::from_info(&info);
            tracing::debug!("output changed: {output:?}");
            self.app.output_changed(&mut self.ui, &output);
        }
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        let Some(info) = self.ui.outputs.info(&output).or_else(|| {
            let data = output.data::<OutputData>()?;
            Some(data.with_output_info(Clone::clone))
        }) else {
            return;
        };
        let output = Output::from_info(&info);
        tracing::debug!("output removed: {output:?}");

        // The compositor should close these itself, but may do so later.
        let on_output = |options: Option<OutputId>| options == Some(output.id);
        let surfaces = self.ui.surfaces.iter();
        let orphans: Vec<_> = surfaces
            .filter(|(_, surface)| on_output(surface.output))
            .map(|(&id, _)| id)
            .collect();
        for id in orphans {
            self.surface_closed(id);
        }
        self.app.output_removed(&mut self.ui, &output);
    }
}

impl<A: App> SeatHandler for State<A> {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.ui.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        queue_handle: &QueueHandle<Self>,
        wl_seat: WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Pointer if self.seat(&wl_seat).pointer.is_none() => {
                let cursor_surface = self.ui.compositor.create_surface(queue_handle);
                let pointer = self.ui.seat_state.get_pointer_with_theme::<_, ()>(
                    queue_handle,
                    &wl_seat,
                    self.ui.shm.wl_shm(),
                    cursor_surface,
                    ThemeSpec::System,
                );
                match pointer {
                    Ok(pointer) => self.seat(&wl_seat).pointer = Some(pointer),
                    Err(error) => tracing::warn!("cannot use the pointer: {error}"),
                }
            }
            Capability::Keyboard if self.seat(&wl_seat).keyboard.is_none() => {
                let keyboard = (self.ui.seat_state).get_keyboard(queue_handle, &wl_seat, None);
                match keyboard {
                    Ok(keyboard) => self.seat(&wl_seat).keyboard = Some(keyboard),
                    Err(error) => tracing::warn!("cannot use the keyboard: {error}"),
                }
            }
            _ => {}
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        wl_seat: WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Pointer => self.seat(&wl_seat).drop_pointer(),
            Capability::Keyboard => self.seat(&wl_seat).drop_keyboard(),
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, wl_seat: WlSeat) {
        self.ui.last_press.take_if(|(seat, _)| *seat == wl_seat);
        self.ui.last_key_press.take_if(|(seat, _)| *seat == wl_seat);
        let seat = self.seat(&wl_seat);
        seat.drop_pointer();
        seat.drop_keyboard();
        self.ui.seats.retain(|seat| seat.seat != wl_seat);
    }
}

impl<A: App> PointerHandler for State<A> {
    fn pointer_frame(
        &mut self,
        connection: &Connection,
        _: &QueueHandle<Self>,
        pointer: &WlPointer,
        events: &[pointer::PointerEvent],
    ) {
        for event in events {
            let id = self.ui.find_surface(&event.surface);
            let mut seats = self.ui.seats.iter_mut();
            let seat = seats.find(|seat| {
                let known = seat.pointer.as_ref();
                known.is_some_and(|known| known.pointer() == pointer)
            });
            let (Some(id), Some(seat)) = (id, seat) else {
                continue;
            };
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    seat.pointer_focus = Some(id);
                    // The compositor forgets the cursor on every enter.
                    if let Some(surface) = self.ui.surfaces.get(&id) {
                        seat.show_cursor(connection, surface.cursor);
                    }
                }
                PointerEventKind::Leave { .. } => seat.pointer_focus = None,
                PointerEventKind::Press { serial, .. } => {
                    self.ui.last_press = Some((seat.seat.clone(), serial));
                }
                _ => {}
            }
            let event = PointerEvent {
                position: event.position,
                kind: PointerKind::from_wayland(&event.kind),
            };
            self.app.pointer(&mut self.ui, id, event);
        }
    }
}

impl<A: App> KeyboardHandler for State<A> {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        surface: &WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        let id = self.ui.find_surface(surface);
        if let Some(seat) = self.seat_of_keyboard(keyboard) {
            seat.keyboard_focus = id;
        }
        if let Some(id) = id {
            self.app.keyboard(&mut self.ui, id, KeyboardEvent::Enter);
        }
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        surface: &WlSurface,
        _: u32,
    ) {
        if let Some(seat) = self.seat_of_keyboard(keyboard) {
            seat.keyboard_focus = None;
            seat.held = None;
        }
        if let Some(id) = self.ui.find_surface(surface) {
            self.app.keyboard(&mut self.ui, id, KeyboardEvent::Leave);
        }
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        if let Some(seat) = self.seat_of_keyboard(keyboard) {
            let wl_seat = seat.seat.clone();
            self.ui.last_key_press = Some((wl_seat, serial));
        }
        self.key(keyboard, event.clone(), KeyboardEvent::Press);
        self.start_repeat(keyboard, event);
    }

    // Only for compositors that repeat keys themselves.
    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.key(keyboard, event, KeyboardEvent::Repeat);
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        if let Some(seat) = self.seat_of_keyboard(keyboard)
            && (seat.held.as_ref()).is_some_and(|held| held.event.raw_code == event.raw_code)
        {
            seat.held = None;
        }
        self.key(keyboard, event, KeyboardEvent::Release);
    }

    fn update_repeat_info(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        info: RepeatInfo,
    ) {
        if let Some(seat) = self.seat_of_keyboard(keyboard) {
            seat.repeat = match info {
                RepeatInfo::Repeat { rate, delay } => Some(RepeatSpeed {
                    delay: Duration::from_millis(delay.into()),
                    interval: Duration::from_secs(1) / rate.get(),
                }),
                RepeatInfo::Disable => None,
            };
        }
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        layout: u32,
    ) {
        let Some(seat) = self.seat_of_keyboard(keyboard) else {
            return;
        };
        seat.modifiers = modifiers;
        if let Some(id) = seat.keyboard_focus {
            let event = KeyboardEvent::Modifiers { modifiers, layout };
            self.app.keyboard(&mut self.ui, id, event);
        }
    }
}

impl<A: App> ShmHandler for State<A> {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.ui.shm
    }
}

impl<A: App> ProvidesRegistryState for State<A> {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.ui.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(@<A: App> State<A>);
delegate_dispatch2!(@<A: App> State<A>);

/// User data for a surface's fractional scale object.
pub(crate) struct ScaleListener(pub WlSurface);

impl<A: App> Dispatch2<WpFractionalScaleV1, State<A>> for ScaleListener {
    fn event(
        &self,
        state: &mut State<A>,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<State<A>>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(id) = state.ui.find_surface(&self.0)
            && let Some(surface) = state.ui.surfaces.get_mut(&id)
        {
            surface.set_scale(Scale::from_120ths(scale));
        }
    }
}

/// User data for objects that never send events.
pub(crate) struct NoEvents;

macro_rules! no_events {
    ($($interface:ty, $module:ident;)*) => {$(
        impl<A: App> Dispatch2<$interface, State<A>> for NoEvents {
            fn event(
                &self,
                _: &mut State<A>,
                _: &$interface,
                _: $module::Event,
                _: &Connection,
                _: &QueueHandle<State<A>>,
            ) {
            }
        }
    )*};
}

no_events! {
    WpFractionalScaleManagerV1, wp_fractional_scale_manager_v1;
    WpViewporter, wp_viewporter;
    WpViewport, wp_viewport;
}
