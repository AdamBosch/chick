//! Windows on top of the others, and windows that fill the screen.

use super::workspace::{Tile, Workspace};
use super::{Direction, Edges, Options, Rect};

/// Floating windows do not get smaller than this, unless they want to.
const MIN_SIZE: i32 = 40;
/// How much of a floating window always stays on the screen.
const REACHABLE: i32 = 40;
/// How far a floating window goes at once with the keyboard.
const STEP: i32 = 50;

/// A window that fills the screen, and hides the ones below.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    /// All of it, without a border.
    Fullscreen,
    /// All space for windows.
    Maximized,
}

/// How a window is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Tiled,
    Floating,
    Full(Full),
}

/// Where a window goes.
#[derive(Debug, Clone, PartialEq)]
pub struct Place<W> {
    pub window: W,
    pub rect: Rect,
    pub mode: Mode,
    /// The size to ask for. `None` lets the window decide.
    pub wanted: Option<(i32, i32)>,
    /// Behind a window that fills the screen.
    pub hidden: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Float<W> {
    pub(super) window: W,
    /// Has the size of what the window shows, which can differ from `wanted`.
    rect: Rect,
    wanted: Option<(i32, i32)>,
    /// The edges that were pulled last. The opposite ones stay where they are
    /// when the window gets another size.
    pulled: Edges,
    /// Stays visible when another window fills the screen.
    over_full: bool,
    /// Had the focus before, and gets it back.
    before: Option<W>,
    /// The place in the list to go back to when it is tiled.
    index: Option<usize>,
}

/// A window on the way to another workspace, or to a scratchpad.
#[derive(Debug, Clone)]
pub struct Taken<W> {
    window: W,
    float: Option<Float<W>>,
    full: Option<Full>,
}

impl<W> Taken<W> {
    /// Whether it becomes a tile.
    pub fn is_tile(&self) -> bool {
        self.float.is_none()
    }
}

impl Rect {
    /// A rectangle of this size in the middle of `self`.
    pub fn centered(self, (w, h): (i32, i32)) -> Self {
        Self::new(self.x + (self.w - w) / 2, self.y + (self.h - h) / 2, w, h)
    }

    /// Moves it so that a part of it is in `area`.
    fn reachable(self, area: Self) -> Self {
        let clamp = |start: i32, size: i32, from: i32, space: i32| {
            let part = REACHABLE.min(size).min(space);
            start.clamp(from + part - size, from + space - part)
        };
        Self {
            x: clamp(self.x, self.w, area.x, area.w),
            y: clamp(self.y, self.h, area.y, area.h),
            ..self
        }
    }
}

impl<W: Clone + PartialEq> Workspace<W> {
    /// Adds a floating window and focuses it. It goes to the middle of `within`,
    /// but stays in `area` if it fits.
    pub fn insert_floating(&mut self, window: W, size: (i32, i32), within: Rect, area: Rect) {
        let fits = (size.0.min(area.w), size.1.min(area.h));
        let mut rect = within.centered(fits);
        rect.x = rect.x.clamp(area.x, area.x + area.w - rect.w);
        rect.y = rect.y.clamp(area.y, area.y + area.h - rect.h);
        self.add_float(Float {
            before: self.focused().cloned(),
            window,
            rect,
            wanted: (fits != size).then_some(fits),
            pulled: Edges::default(),
            over_full: true,
            index: None,
        });
    }

    /// Adds a floating window in the middle, and asks it to have this size.
    pub fn insert_floating_as(&mut self, window: W, size: (i32, i32), area: Rect) {
        self.insert_floating(window.clone(), size, area, area);
        self.keep_float_size(&window);
    }

    /// Asks a floating window to have the size of its place, instead of any.
    pub fn keep_float_size(&mut self, window: &W) {
        if let Some(float) = self.float_mut(window) {
            float.want(float.rect.w, float.rect.h);
        }
    }

    fn add_float(&mut self, float: Float<W>) {
        self.focused_float = Some(float.window.clone());
        self.floats.push(float);
    }

    fn float(&self, window: &W) -> Option<&Float<W>> {
        self.floats.iter().find(|float| float.window == *window)
    }

    fn float_mut(&mut self, window: &W) -> Option<&mut Float<W>> {
        self.floats.iter_mut().find(|float| float.window == *window)
    }

    /// The focused window, if it floats.
    fn focused_float_mut(&mut self) -> Option<&mut Float<W>> {
        let window = self.focused_float.clone()?;
        self.float_mut(&window)
    }

    /// Returns `None` if the window is not here.
    pub fn mode(&self, window: &W) -> Option<Mode> {
        match self.full() {
            Some((full, how)) if full == window => Some(Mode::Full(how)),
            _ if self.float(window).is_some() => Some(Mode::Floating),
            _ => self.position(window).map(|_| Mode::Tiled),
        }
    }

    /// The window that fills the screen.
    fn full(&self) -> Option<(&W, Full)> {
        self.full.as_ref().map(|(window, how)| (window, *how))
    }

    pub(super) fn focused_is_full(&self) -> bool {
        self.full().is_some_and(|(w, _)| self.focused() == Some(w))
    }

    /// Makes a window fill the screen and focuses it, or ends that.
    pub fn set_full(&mut self, window: &W, full: Option<Full>) {
        match full {
            Some(full) if self.mode(window).is_some() => {
                self.full = Some((window.clone(), full));
                self.focus(window);
                self.raise(window);
                for float in &mut self.floats {
                    float.over_full = false;
                }
            }
            None if self.full().is_some_and(|(full, _)| full == window) => self.full = None,
            _ => {}
        }
    }

    /// For the focused window.
    pub fn toggle_full(&mut self, full: Full) {
        if let Some(window) = self.focused().cloned() {
            let on = self.mode(&window) != Some(Mode::Full(full));
            self.set_full(&window, on.then_some(full));
        }
    }

    /// Floats or tiles the focused window.
    pub fn toggle_floating(&mut self, area: Rect, options: &Options) {
        let Some(window) = self.focused().cloned() else {
            return;
        };
        self.set_full(&window, None);
        if let Some(float) = self.take_float(&window) {
            self.insert(window, options);
            if let Some(index) = float.index {
                let tile = self.tiles.remove(self.focus);
                self.focus = index.min(self.tiles.len());
                self.tiles.insert(self.focus, tile);
            }
            return;
        }
        let rects = self.rects(area, options);
        let (Some(index), Some(rect)) = (self.position(&window), rects.get(self.focus)) else {
            return;
        };
        let size = (rect.w.min(area.w * 3 / 4), rect.h.min(area.h * 3 / 4));
        self.remove(&window);
        self.add_float(Float {
            window,
            rect: area.centered(size),
            wanted: Some(size),
            pulled: Edges::default(),
            over_full: true,
            before: None,
            index: Some(index),
        });
    }

    fn take_float(&mut self, window: &W) -> Option<Float<W>> {
        let index = self.floats.iter().position(|f| f.window == *window)?;
        let float = self.floats.remove(index);
        if self.focused_float.as_ref() == Some(window) {
            let before = float.before.as_ref().filter(|w| self.float(w).is_some());
            // Without tiles, the top one is all there is to focus.
            let top = self.floats.last().filter(|_| self.tiles.is_empty());
            self.focused_float = before.or(top.map(|float| &float.window)).cloned();
            if let Some(index) = float.before.as_ref().and_then(|w| self.position(w)) {
                self.focus = index;
            }
            // Anything else would be hidden.
            if let Some((full, _)) = self.full.clone() {
                self.focus(&full);
            }
        }
        Some(float)
    }

    /// Returns whether the window was here. It may still fill the screen.
    pub(super) fn remove_float(&mut self, window: &W) -> bool {
        self.take_float(window).is_some()
    }

    pub fn take(&mut self, window: &W) -> Option<Taken<W>> {
        let full = match self.mode(window)? {
            Mode::Full(full) => Some(full),
            _ => None,
        };
        let float = self.float(window).cloned();
        self.remove(window);
        Some(Taken {
            window: window.clone(),
            float,
            full,
        })
    }

    pub fn put(&mut self, taken: Taken<W>, options: &Options) {
        let Taken {
            window,
            float,
            full,
        } = taken;
        match float {
            Some(float) => self.add_float(Float {
                over_full: true,
                before: self.focused().cloned(),
                index: None,
                ..float
            }),
            None => self.insert(window.clone(), options),
        }
        if full.is_some() {
            self.set_full(&window, full);
        }
    }

    /// Puts a floating window on top of the others.
    pub fn raise(&mut self, window: &W) {
        if let Some(index) = self.floats.iter().position(|f| f.window == *window) {
            let float = self.floats.remove(index);
            self.floats.push(float);
        }
    }

    /// Does nothing if the window does not float.
    pub(super) fn focus_float(&mut self, window: &W) -> bool {
        let Some(float) = self.float_mut(window) else {
            return false;
        };
        float.over_full = true;
        self.focused_float = Some(window.clone());
        true
    }

    /// From a floating window to the closest one, tiled or not, whose middle is
    /// in this direction.
    pub(super) fn focus_from_float(&mut self, direction: Direction, area: Rect, options: &Options) {
        let middle = |rect: Rect| (2 * rect.x + rect.w, 2 * rect.y + rect.h);
        let places = self.arrange(area, options);
        let from = places.iter().find(|p| Some(&p.window) == self.focused());
        let Some((x, y)) = from.map(|place| middle(place.rect)) else {
            return;
        };
        let candidates = places.iter().filter_map(|place| {
            let (other_x, other_y) = middle(place.rect);
            let (along, across) = match direction {
                Direction::Left => (x - other_x, y - other_y),
                Direction::Right => (other_x - x, y - other_y),
                Direction::Up => (y - other_y, x - other_x),
                Direction::Down => (other_y - y, x - other_x),
            };
            let ahead = along > 0 && along >= across.abs() && !place.hidden;
            ahead.then_some((along, &place.window))
        });
        let closest = candidates.min_by_key(|(distance, _)| *distance);
        if let Some(window) = closest.map(|(_, window)| window.clone()) {
            self.focus(&window);
            self.raise(&window);
        }
    }

    /// Returns whether the focused window floats, and so was moved.
    pub(super) fn step_float(&mut self, direction: Direction, area: Rect) -> bool {
        let Some(float) = self.focused_float_mut() else {
            return false;
        };
        let (x, y) = match direction {
            Direction::Left => (-STEP, 0),
            Direction::Right => (STEP, 0),
            Direction::Up => (0, -STEP),
            Direction::Down => (0, STEP),
        };
        float.rect.x += x;
        float.rect.y += y;
        float.rect = float.rect.reachable(area);
        true
    }

    /// Returns whether the focused window floats, and so was resized.
    pub(super) fn grow_float(&mut self, width: i32, height: i32) -> bool {
        let Some(float) = self.focused_float_mut() else {
            return false;
        };
        let (w, h) = float.wanted.unwrap_or((float.rect.w, float.rect.h));
        float.want(w.saturating_add(width), h.saturating_add(height));
        float.pulled = Edges::default();
        true
    }

    /// Moves a floating window to this position.
    pub fn move_float(&mut self, window: &W, x: i32, y: i32, area: Rect) {
        if let Some(float) = self.float_mut(window) {
            float.rect = Rect { x, y, ..float.rect }.reachable(area);
        }
    }

    /// Asks a floating window for the size it gets when these edges are pulled
    /// this far. `from` is where it was before.
    pub fn pull_float(&mut self, window: &W, from: Rect, edges: Edges, by: (i32, i32)) {
        if let Some(float) = self.float_mut(window) {
            let (x, y) = edges.outward(by);
            float.want(from.w.saturating_add(x), from.h.saturating_add(y));
            float.pulled = edges;
        }
    }

    /// A floating window shows something of this size. `settled` means that it
    /// knows what was asked, and this is its answer. Returns whether that
    /// changed anything.
    pub fn float_has_size(&mut self, window: &W, (w, h): (i32, i32), settled: bool) -> bool {
        let Some(float) = self.float_mut(window) else {
            return false;
        };
        let old = float.rect;
        if float.pulled.left {
            float.rect.x += old.w - w;
        }
        if float.pulled.top {
            float.rect.y += old.h - h;
        }
        (float.rect.w, float.rect.h) = (w, h);
        if settled {
            float.wanted = float.wanted.map(|_| (w, h));
            // From now on, changes come from the window itself.
            float.pulled = Edges::default();
        }
        float.rect != old
    }

    /// All windows and their places, from front to back.
    pub fn arrange(&self, area: Rect, options: &Options) -> Vec<Place<W>> {
        let full = self.full();
        let is_full = |window: &W| full.is_some_and(|(other, _)| other == window);
        let mut front = Vec::new();
        let mut back = Vec::new();
        if let Some((window, how)) = full {
            let rect = match how {
                Full::Fullscreen => area,
                Full::Maximized => area.shrink(options.outer_gap.0, options.outer_gap.1),
            };
            back.push(Place {
                window: window.clone(),
                rect,
                mode: Mode::Full(how),
                wanted: Some((rect.w, rect.h)),
                hidden: false,
            });
        }
        for float in self.floats.iter().rev().filter(|f| !is_full(&f.window)) {
            let hidden = full.is_some() && !float.over_full;
            let place = Place {
                window: float.window.clone(),
                rect: float.rect.reachable(area),
                mode: Mode::Floating,
                wanted: float.wanted,
                hidden,
            };
            if hidden { &mut back } else { &mut front }.push(place);
        }
        let tiles = self.tiles.iter().zip(self.rects(area, options));
        let tiles = tiles.filter(|(tile, _)| !is_full(&tile.window));
        back.extend(tiles.map(|(Tile { window, .. }, rect)| Place {
            window: window.clone(),
            rect,
            mode: Mode::Tiled,
            wanted: Some((rect.w, rect.h)),
            hidden: full.is_some(),
        }));
        front.append(&mut back);
        front
    }
}

impl<W> Float<W> {
    fn want(&mut self, w: i32, h: i32) {
        self.wanted = Some((w.max(MIN_SIZE), h.max(MIN_SIZE)));
    }
}

#[cfg(test)]
mod tests {
    use super::super::LayoutKind;
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 1000, 800);

    fn options() -> Options {
        Options {
            inner_gap: (10, 10),
            outer_gap: (10, 10),
            master_ratio: 0.5,
            new_is_master: false,
            column_width: 0.8,
            peek: 20,
        }
    }

    /// Has the tiled windows 1 to `count`. The last is focused.
    fn workspace(count: u32) -> Workspace<u32> {
        let mut workspace = Workspace::new(LayoutKind::Tile, &options());
        for window in 1..=count {
            workspace.insert(window, &options());
        }
        workspace
    }

    fn float(workspace: &mut Workspace<u32>, window: u32) {
        workspace.insert_floating(window, (200, 100), AREA, AREA);
    }

    /// The visible ones, from front to back.
    fn visible(workspace: &Workspace<u32>) -> Vec<u32> {
        let places = workspace.arrange(AREA, &options()).into_iter();
        places.filter(|p| !p.hidden).map(|p| p.window).collect()
    }

    fn place(workspace: &Workspace<u32>, window: u32) -> Place<u32> {
        let mut places = workspace.arrange(AREA, &options()).into_iter();
        places.find(|place| place.window == window).unwrap()
    }

    #[test]
    fn floating_windows_start_in_the_middle_and_on_the_screen() {
        let mut workspace = workspace(1);
        float(&mut workspace, 2);
        assert_eq!(place(&workspace, 2).rect, Rect::new(400, 350, 200, 100));
        assert_eq!(place(&workspace, 2).wanted, None);
        assert_eq!(workspace.focused(), Some(&2));

        // Around a parent in the corner.
        workspace.insert_floating(3, (200, 100), Rect::new(950, 0, 50, 20), AREA);
        assert_eq!(place(&workspace, 3).rect, Rect::new(800, 0, 200, 100));
        // Too large.
        workspace.insert_floating(4, (2000, 100), AREA, AREA);
        assert_eq!(place(&workspace, 4).rect, Rect::new(0, 350, 1000, 100));
        assert_eq!(place(&workspace, 4).wanted, Some((1000, 100)));
        assert_eq!(visible(&workspace), [4, 3, 2, 1]);
    }

    #[test]
    fn focus_returns_to_where_it_was() {
        let mut workspace = workspace(3);
        workspace.focus(&1);
        float(&mut workspace, 4);
        float(&mut workspace, 5);
        workspace.remove(&5);
        assert_eq!(workspace.focused(), Some(&4));
        workspace.remove(&4);
        assert_eq!(workspace.focused(), Some(&1));

        // Also if only floating windows are left.
        float(&mut workspace, 6);
        for window in 1..=3 {
            workspace.focus(&window);
            workspace.remove(&window);
        }
        assert_eq!(workspace.focused(), Some(&6));
        workspace.remove(&6);
        assert_eq!(workspace.focused(), None);
    }

    #[test]
    fn toggling_back_restores_the_order() {
        let mut workspace = workspace(3);
        workspace.focus(&2);
        workspace.toggle_floating(AREA, &options());
        assert_eq!(workspace.mode(&2), Some(Mode::Floating));
        assert_eq!(place(&workspace, 2).rect, Rect::new(257, 207, 485, 385));
        assert_eq!(place(&workspace, 2).wanted, Some((485, 385)));
        workspace.toggle_floating(AREA, &options());
        assert_eq!(workspace.mode(&2), Some(Mode::Tiled));
        assert_eq!(workspace.windows().collect::<Vec<_>>(), [&1, &2, &3]);
        assert_eq!(workspace.focused(), Some(&2));

        let mut empty = Workspace::<u32>::new(LayoutKind::Tile, &options());
        empty.toggle_floating(AREA, &options());
        empty.toggle_full(Full::Fullscreen);
        assert_eq!(empty.focused(), None);
    }

    #[test]
    fn full_windows_hide_the_others() {
        let mut workspace = workspace(2);
        float(&mut workspace, 3);
        workspace.focus(&2);
        workspace.toggle_full(Full::Fullscreen);
        assert_eq!(visible(&workspace), [2]);
        assert_eq!(place(&workspace, 2).rect, AREA);
        workspace.toggle_full(Full::Maximized);
        assert_eq!(place(&workspace, 2).rect, Rect::new(10, 10, 980, 780));

        // Windows cannot be moved or resized below it.
        workspace.move_toward(Direction::Left, AREA, &options());
        workspace.focus_toward(Direction::Left, AREA, &options());
        assert_eq!(workspace.windows().take(2).collect::<Vec<_>>(), [&1, &2]);
        assert_eq!(workspace.focused(), Some(&2));

        workspace.toggle_full(Full::Maximized);
        assert_eq!(visible(&workspace), [3, 1, 2]);
    }

    #[test]
    fn dialogs_show_over_a_full_window() {
        let mut workspace = workspace(2);
        workspace.toggle_full(Full::Fullscreen);
        float(&mut workspace, 3);
        assert_eq!(visible(&workspace), [3, 2]);
        workspace.focus(&2);
        assert_eq!(visible(&workspace), [3, 2]);
        workspace.focus(&3);
        workspace.remove(&3);
        assert_eq!(workspace.focused(), Some(&2));
        assert_eq!(workspace.mode(&2), Some(Mode::Full(Full::Fullscreen)));
    }

    #[test]
    fn focusing_a_tile_ends_full() {
        for change in [
            |w: &mut Workspace<u32>| w.focus_step(true),
            |w: &mut Workspace<u32>| w.insert(9, &options()),
            |w: &mut Workspace<u32>| assert!(w.remove(&2)),
            |w: &mut Workspace<u32>| w.set_full(&2, None),
            |w: &mut Workspace<u32>| w.toggle_floating(AREA, &options()),
        ] {
            let mut workspace = workspace(2);
            workspace.toggle_full(Full::Fullscreen);
            change(&mut workspace);
            assert!(workspace.full().is_none());
            assert!(
                workspace
                    .arrange(AREA, &options())
                    .iter()
                    .all(|p| !p.hidden)
            );
        }
        // Another window has no say in it.
        let mut workspace = workspace(2);
        workspace.toggle_full(Full::Fullscreen);
        workspace.set_full(&1, None);
        workspace.set_full(&7, Some(Full::Fullscreen));
        assert!(workspace.focused_is_full());
    }

    #[test]
    fn steps_go_through_floating_windows_too() {
        let mut workspace = workspace(2);
        float(&mut workspace, 3);
        workspace.focus_step(true);
        assert_eq!(workspace.focused(), Some(&1));
        workspace.focus_step(false);
        assert_eq!(workspace.focused(), Some(&3));
        workspace.focus_step(false);
        assert_eq!(workspace.focused(), Some(&2));
    }

    #[test]
    fn directions_lead_away_from_a_floating_window() {
        for (direction, expected) in [
            (Direction::Left, 1),
            (Direction::Right, 2),
            (Direction::Up, 3),
        ] {
            let mut workspace = workspace(2);
            float(&mut workspace, 3);
            workspace.focus_toward(direction, AREA, &options());
            assert_eq!(workspace.focused(), Some(&expected));
        }
    }

    #[test]
    fn pulling_an_edge_keeps_the_opposite_one() {
        let mut workspace = workspace(0);
        float(&mut workspace, 1);
        let from = place(&workspace, 1).rect;
        let edges = Edges {
            left: true,
            bottom: true,
            ..Edges::default()
        };
        workspace.pull_float(&1, from, edges, (-50, 30));
        // Nothing moves until the window has the new size.
        assert_eq!(place(&workspace, 1).rect, from);
        assert_eq!(place(&workspace, 1).wanted, Some((250, 130)));
        // It takes a bit less, to fit its text.
        assert!(workspace.float_has_size(&1, (246, 128), true));
        assert_eq!(place(&workspace, 1).rect, Rect::new(354, 350, 246, 128));
        assert_eq!(place(&workspace, 1).wanted, Some((246, 128)));
        assert!(!workspace.float_has_size(&1, (246, 128), true));

        workspace.pull_float(&1, from, edges, (5000, -5000));
        assert_eq!(place(&workspace, 1).wanted, Some((MIN_SIZE, MIN_SIZE)));
    }

    #[test]
    fn keyboard_moves_and_resizes_floating_windows() {
        let mut workspace = workspace(1);
        float(&mut workspace, 2);
        workspace.move_toward(Direction::Left, AREA, &options());
        assert_eq!(place(&workspace, 2).rect, Rect::new(350, 350, 200, 100));
        workspace.resize(10, -20, AREA, &options());
        workspace.resize(10, 0, AREA, &options());
        assert_eq!(place(&workspace, 2).wanted, Some((220, 80)));
    }

    #[test]
    fn floating_windows_stay_reachable() {
        let mut workspace = workspace(0);
        float(&mut workspace, 1);
        workspace.move_float(&1, 5000, -5000, AREA);
        assert_eq!(place(&workspace, 1).rect, Rect::new(960, -60, 200, 100));
        // The screen can shrink, even to nothing.
        for size in [0, 1, 50, 300] {
            let area = Rect::new(0, 0, size, size);
            for place in workspace.arrange(area, &options()) {
                assert!(size == 0 || area.overlaps(place.rect), "{size}");
            }
        }
    }

    #[test]
    fn windows_keep_their_mode_on_another_workspace() {
        let (mut from, mut to) = (workspace(2), workspace(0));
        float(&mut from, 3);
        from.move_float(&3, 20, 30, AREA);
        from.toggle_full(Full::Maximized);
        let taken = from.take(&3).unwrap();
        assert_eq!(from.focused(), Some(&2));
        assert_eq!(visible(&from), [1, 2]);
        to.put(taken, &options());
        assert_eq!(to.mode(&3), Some(Mode::Full(Full::Maximized)));
        to.toggle_full(Full::Maximized);
        assert_eq!(place(&to, 3).rect, Rect::new(20, 30, 200, 100));
        assert!(to.take(&9).is_none());
    }
}
