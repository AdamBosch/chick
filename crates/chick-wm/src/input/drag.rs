//! Moving and resizing windows with the mouse.

use smithay::backend::input::ButtonState;
use smithay::desktop::Window;
use smithay::input::pointer::{CursorIcon, CursorImageStatus, MotionEvent};
use smithay::utils::{Logical, Point, SERIAL_COUNTER, Serial};

use crate::layout::{Edges, Mode, Rect, Workspace};
use crate::state::State;

/// The button codes of Linux.
pub const LEFT: u32 = 0x110;
pub const RIGHT: u32 = 0x111;

/// What the pointer does with a window until its button is released.
pub struct Drag {
    pub window: Window,
    button: u32,
    start: Point<f64, Logical>,
    kind: Kind,
    /// Whether the pointer moved since the window followed it.
    moved: bool,
}

enum Kind {
    /// A floating window, which was here at first.
    Move(Rect),
    /// A tile, which swaps with the one it is dropped on.
    MoveTile,
    Resize(Edges, Rect),
    /// Has the workspace as it was at first.
    ResizeTile(Edges, Box<Workspace<Window>>),
}

pub enum Request {
    Move,
    /// Without edges, the closest corner is taken.
    Resize(Option<Edges>),
}

impl Drag {
    /// How far a tile is from its place.
    pub fn tile_offset(&self, pointer: Point<f64, Logical>) -> Option<(i32, i32)> {
        matches!(self.kind, Kind::MoveTile).then(|| self.distance(pointer))
    }

    pub fn resizes(&self, window: &Window) -> bool {
        matches!(self.kind, Kind::Resize(..) | Kind::ResizeTile(..)) && self.window == *window
    }

    fn distance(&self, pointer: Point<f64, Logical>) -> (i32, i32) {
        let distance = (pointer - self.start).to_i32_round();
        (distance.x, distance.y)
    }
}

impl State {
    /// Handles the button if it belongs to moving or resizing a window. Clients
    /// see nothing of it then.
    pub(super) fn drag_button(&mut self, button: u32, state: ButtonState) -> bool {
        if state == ButtonState::Released {
            let ours = self.pressed.buttons.remove(&button);
            if self.drag.as_ref().is_some_and(|drag| drag.button == button) {
                self.drop_window();
            }
            return ours;
        }
        if self.drag.is_some() {
            self.pressed.buttons.insert(button);
            return true;
        }
        let request = match button {
            LEFT => Request::Move,
            RIGHT => Request::Resize(None),
            _ => return false,
        };
        let (Some(keyboard), Some(pointer)) = (self.seat.get_keyboard(), self.seat.get_pointer())
        else {
            return false;
        };
        let grabbed = pointer.is_grabbed() || keyboard.is_grabbed();
        if grabbed || !self.binds().is_main(&keyboard.modifier_state()) {
            return false;
        }
        let location = pointer.current_location();
        let Some(window) = self.placed_under(location).map(|p| p.window.clone()) else {
            return false;
        };
        self.pressed.buttons.insert(button);
        self.start_drag(window, request, button, location);
        true
    }

    /// A client wants this, because the user pressed a button on its title bar or
    /// its edge. X11 has no serial for that button.
    pub fn drag_requested(&mut self, window: Window, request: Request, serial: Option<Serial>) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        // Otherwise the button is up again, or this is not about a button.
        let start = pointer
            .grab_start_data()
            .filter(|_| serial.is_none_or(|serial| pointer.has_grab(serial)));
        let Some(start) = start else {
            return;
        };
        let pressed = start
            .focus
            .and_then(|(surface, _)| self.window_with(&surface));
        if pressed.as_ref() != Some(&window) || self.drag.is_some() {
            return;
        }
        let time = self.clock.now().as_millis();
        pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
        self.start_drag(window, request, start.button, start.location);
    }

    fn start_drag(
        &mut self,
        window: Window,
        request: Request,
        button: u32,
        start: Point<f64, Logical>,
    ) {
        self.focus(&window, true);
        let workspace = self.workspaces.active();
        let Some(rect) = self.placed().find(|p| p.window == window).map(|p| p.rect) else {
            return;
        };
        let (kind, icon) = match (request, workspace.mode(&window)) {
            (Request::Move, Some(Mode::Floating)) => (Kind::Move(rect), CursorIcon::Grabbing),
            (Request::Move, Some(Mode::Tiled)) => (Kind::MoveTile, CursorIcon::Grabbing),
            (Request::Resize(edges), Some(mode @ (Mode::Floating | Mode::Tiled))) => {
                let edges = edges.unwrap_or_else(|| Edges::closest(rect, start.x, start.y));
                let kind = match mode {
                    Mode::Tiled => Kind::ResizeTile(edges, Box::new(workspace.clone())),
                    _ => Kind::Resize(edges, rect),
                };
                (kind, icon(edges))
            }
            // A window that fills the screen stays there.
            _ => return,
        };
        self.drag = Some(Drag {
            window,
            button,
            start,
            kind,
            moved: false,
        });
        // The pointer leaves the client, which then has no say in the cursor.
        self.leave_clients();
        self.set_cursor(CursorImageStatus::Named(icon));
        self.drag_motion();
    }

    fn leave_clients(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let event = MotionEvent {
            location: pointer.current_location(),
            serial: SERIAL_COUNTER.next_serial(),
            time: self.clock.now().as_millis(),
        };
        pointer.motion(self, None, &event);
        pointer.frame(self);
    }

    /// The pointer moved during a drag. A mouse can tell that far more often than the
    /// screen shows it, so the window only follows before the next picture.
    pub(super) fn follow_drag(&mut self) {
        if let Some(drag) = &mut self.drag {
            drag.moved = true;
            self.backend.queue_redraw();
        }
    }

    /// Lets the window catch up with the pointer.
    pub fn finish_drag_motion(&mut self) {
        if let Some(drag) = &mut self.drag
            && std::mem::take(&mut drag.moved)
        {
            self.drag_motion();
        }
    }

    fn drag_motion(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let location = pointer.current_location();
        if let Some(drag) = &self.drag
            && matches!(drag.kind, Kind::Move(_))
        {
            let window = drag.window.clone();
            self.bring_to(&window, location);
        }
        let Some(drag) = &self.drag else {
            return;
        };
        let Some(screen) = self.screen_with(&drag.window) else {
            return self.end_drag();
        };
        let (area, corner) = (screen.area, screen.rect);
        let (x, y) = drag.distance(location);
        let Some(workspace) = self.workspaces.of_mut(&drag.window) else {
            return self.end_drag();
        };
        let possible = match &drag.kind {
            Kind::Move(from) => {
                let from = from.relative_to(corner);
                workspace.move_float(&drag.window, from.x + x, from.y + y, area);
                true
            }
            Kind::MoveTile => true,
            Kind::Resize(edges, from) => {
                workspace.pull_float(&drag.window, *from, *edges, (x, y));
                true
            }
            Kind::ResizeTile(edges, before) => {
                workspace.pull_tile(before, &drag.window, *edges, (x, y), area, &self.options)
            }
        };
        if !possible {
            self.end_drag();
        }
        self.arrange_windows();
    }

    /// Moves a window to the output at this position. Returns whether it was on
    /// another one.
    fn bring_to(&mut self, window: &Window, location: Point<f64, Logical>) -> bool {
        let Some(target) = self.screen_at(location) else {
            return false;
        };
        let name = target.output.name();
        if self.workspaces.output_with(window) == Some(&name) {
            return false;
        }
        self.workspaces.move_to_output(window, &name, &self.options);
        true
    }

    fn drop_window(&mut self) {
        self.finish_drag_motion();
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        if let Some(drag) = &self.drag
            && matches!(drag.kind, Kind::MoveTile)
        {
            let position = pointer.current_location();
            let window = drag.window.clone();
            if !self.bring_to(&window, position) {
                let below = self.screen_at(position).and_then(|screen| {
                    let mut placed = screen.placed.iter();
                    placed.find(|placed| {
                        placed.mode == Mode::Tiled
                            && placed.window != window
                            && placed.rect.contains(position.x, position.y)
                    })
                });
                if let Some(below) = below.map(|placed| placed.window.clone())
                    && let Some(workspace) = self.workspaces.of_mut(&window)
                {
                    workspace.swap(&window, &below);
                }
            }
        }
        self.end_drag();
        self.arrange();
    }

    /// Lets go of the window where it is.
    pub fn end_drag(&mut self) {
        if self.drag.take().is_some() {
            // The client below sets another one once the pointer enters it, which
            // happens before the next picture.
            self.set_cursor(CursorImageStatus::default_named());
        }
    }
}

fn icon(edges: Edges) -> CursorIcon {
    match (edges.left, edges.right, edges.top, edges.bottom) {
        (true, _, true, _) => CursorIcon::NwResize,
        (true, _, _, true) => CursorIcon::SwResize,
        (_, true, true, _) => CursorIcon::NeResize,
        (_, true, _, true) => CursorIcon::SeResize,
        (true, ..) => CursorIcon::WResize,
        (_, true, ..) => CursorIcon::EResize,
        (_, _, true, _) => CursorIcon::NResize,
        _ => CursorIcon::SResize,
    }
}
