//! The windows of one workspace.

use super::floating::{Float, Full};
use super::{Direction, Edges, LayoutKind, Options, Rect, neighbour};

/// No window or master gets smaller than this part of the space when resized.
const MIN_SHARE: f64 = 0.05;

#[derive(Debug, Clone)]
pub(super) struct Tile<W> {
    pub(super) window: W,
    /// Size compared to the others in the stack.
    weight: f64,
    /// Part of the screen in the scroller.
    width: f64,
}

#[derive(Debug, Clone)]
pub struct Workspace<W> {
    /// The first one is the master.
    pub(super) tiles: Vec<Tile<W>>,
    /// The focused tile, or the one that is next when no floating window has the
    /// focus. Always a valid index, unless there are no tiles.
    pub(super) focus: usize,
    /// The last one is on top.
    pub(super) floats: Vec<Float<W>>,
    /// Always set if there are floating windows but no tiles.
    pub(super) focused_float: Option<W>,
    /// The window that fills the screen, tiled or floating.
    pub(super) full: Option<(W, Full)>,
    kind: LayoutKind,
    master_ratio: f64,
    /// How far the scroller is moved to the right.
    scroll: i32,
}

impl<W: Clone + PartialEq> Workspace<W> {
    pub fn new(kind: LayoutKind, options: &Options) -> Self {
        Self {
            tiles: Vec::new(),
            focus: 0,
            floats: Vec::new(),
            focused_float: None,
            full: None,
            kind,
            master_ratio: options.master_ratio,
            scroll: 0,
        }
    }

    pub fn kind(&self) -> LayoutKind {
        self.kind
    }

    pub fn set_kind(&mut self, kind: LayoutKind) {
        self.kind = kind;
    }

    pub fn set_master_ratio(&mut self, ratio: f64) {
        self.master_ratio = ratio;
    }

    /// Whether this window floats, or did before it filled the screen.
    pub fn floats(&self, window: &W) -> bool {
        self.floats.iter().any(|float| float.window == *window)
    }

    /// Tiles first, then floating ones.
    pub fn windows(&self) -> impl Iterator<Item = &W> {
        let tiles = self.tiles.iter().map(|tile| &tile.window);
        tiles.chain(self.floats.iter().map(|float| &float.window))
    }

    pub fn focused(&self) -> Option<&W> {
        let tile = self.tiles.get(self.focus).map(|tile| &tile.window);
        self.focused_float.as_ref().or(tile)
    }

    /// Adds a tiled window and focuses it, which ends fullscreen.
    pub fn insert(&mut self, window: W, options: &Options) {
        let index = match self.kind {
            LayoutKind::Tile | LayoutKind::VerticalTile if options.new_is_master => 0,
            _ => (self.focus + 1).min(self.tiles.len()),
        };
        let tile = Tile {
            window,
            weight: 1.0,
            width: options.column_width,
        };
        self.tiles.insert(index, tile);
        self.focus_tile(index);
        self.full = None;
    }

    fn focus_tile(&mut self, index: usize) {
        self.focus = index;
        self.focused_float = None;
    }

    /// Returns whether the window was here.
    pub fn remove(&mut self, window: &W) -> bool {
        if self.full.as_ref().is_some_and(|(full, _)| full == window) {
            self.full = None;
        }
        let Some(index) = self.position(window) else {
            return self.remove_float(window);
        };
        self.tiles.remove(index);
        // Focus the window that took its place, or the last one.
        if index < self.focus || self.focus == self.tiles.len() {
            self.focus = self.focus.saturating_sub(1);
        }
        if self.tiles.is_empty() && self.focused_float.is_none() {
            self.focused_float = self.floats.last().map(|float| float.window.clone());
        }
        true
    }

    /// Returns whether the window is here. A window that fills the screen stops
    /// doing that if a tile gets the focus, which it would hide.
    pub fn focus(&mut self, window: &W) -> bool {
        let Some(index) = self.position(window) else {
            return self.focus_float(window);
        };
        self.focus_tile(index);
        self.full = self.full.take().filter(|(full, _)| full == window);
        true
    }

    pub(super) fn position(&self, window: &W) -> Option<usize> {
        self.tiles.iter().position(|tile| tile.window == *window)
    }

    pub fn focus_toward(&mut self, direction: Direction, area: Rect, options: &Options) {
        if self.focused_is_full() {
            return;
        }
        if self.focused_float.is_some() {
            self.focus_from_float(direction, area, options);
        } else if let Some(index) = neighbour(&self.rects(area, options), self.focus, direction) {
            self.focus_tile(index);
        }
    }

    /// Focuses the next or previous window in the list, around the ends.
    pub fn focus_step(&mut self, forward: bool) {
        let windows: Vec<&W> = self.windows().collect();
        let focused = windows.iter().position(|w| Some(*w) == self.focused());
        let Some(index) = focused else {
            return;
        };
        let window = windows[step(index, windows.len(), forward)].clone();
        self.focus(&window);
    }

    pub fn move_toward(&mut self, direction: Direction, area: Rect, options: &Options) {
        if self.focused_is_full() || self.step_float(direction, area) {
            return;
        }
        if let Some(index) = neighbour(&self.rects(area, options), self.focus, direction) {
            self.swap_focused(index);
        }
    }

    /// Swaps the focused window with the next or previous one in the list. Does
    /// nothing to a floating one.
    pub fn move_step(&mut self, forward: bool) {
        if !self.focused_is_full() && self.focused_float.is_none() && !self.tiles.is_empty() {
            self.swap_focused(step(self.focus, self.tiles.len(), forward));
        }
    }

    /// Swaps two tiles, and focuses the first one.
    pub fn swap(&mut self, window: &W, other: &W) {
        if let (Some(index), Some(other)) = (self.position(window), self.position(other)) {
            self.focus_tile(index);
            self.swap_focused(other);
        }
    }

    fn swap_focused(&mut self, other: usize) {
        if self.focus == other || other >= self.tiles.len() {
            return;
        }
        self.tiles.swap(self.focus, other);
        // The width belongs to a window, the weight to a place in the stack.
        let weight = self.tiles[self.focus].weight;
        self.tiles[self.focus].weight = self.tiles[other].weight;
        self.tiles[other].weight = weight;
        self.focus = other;
    }

    /// Makes the focused window this much larger, where the layout allows it.
    pub fn resize(&mut self, width: i32, height: i32, area: Rect, options: &Options) {
        if self.focused_is_full() || self.grow_float(width, height) {
            return;
        }
        let area = area.shrink(options.outer_gap.0, options.outer_gap.1);
        match self.kind {
            LayoutKind::Tile => self.resize_tiled(width, height, area),
            LayoutKind::VerticalTile => self.resize_tiled(height, width, area.transpose()),
            LayoutKind::Scroller => {
                if let Some(tile) = self.tiles.get_mut(self.focus) {
                    let change = f64::from(width) / f64::from(area.w);
                    tile.width = (tile.width + change).clamp(MIN_SHARE, 1.0);
                }
            }
        }
    }

    /// `main` is along the axis between the master and the stack.
    fn resize_tiled(&mut self, main: i32, cross: i32, area: Rect) {
        if self.tiles.len() < 2 {
            return;
        }
        let main = f64::from(main) / f64::from(area.w);
        let main = if self.focus == 0 { main } else { -main };
        self.master_ratio = (self.master_ratio + main).clamp(MIN_SHARE, 1.0 - MIN_SHARE);

        if self.focus == 0 || self.tiles.len() < 3 {
            return;
        }
        let total: f64 = self.tiles[1..].iter().map(|tile| tile.weight).sum();
        let tile = &mut self.tiles[self.focus];
        let others = total - tile.weight;
        let share = tile.weight / total + f64::from(cross) / f64::from(area.h);
        let share = share.clamp(MIN_SHARE, 1.0 - MIN_SHARE);
        tile.weight = share / (1.0 - share) * others;
    }

    /// Moves the borders next to a tile. `before` is the workspace when that
    /// began, and `by` is how far the pointer went since. Returns whether it is
    /// still possible, since windows may have come or gone.
    pub fn pull_tile(
        &mut self,
        before: &Self,
        window: &W,
        edges: Edges,
        by: (i32, i32),
        area: Rect,
        options: &Options,
    ) -> bool {
        let same = self.kind == before.kind
            && self.tiles.len() == before.tiles.len()
            && self
                .tiles
                .iter()
                .zip(&before.tiles)
                .all(|(a, b)| a.window == b.window);
        let Some(index) = self.position(window).filter(|_| same) else {
            return false;
        };
        self.tiles.clone_from(&before.tiles);
        self.master_ratio = before.master_ratio;
        let area = area.shrink(options.outer_gap.0, options.outer_gap.1);
        // What is left for the windows.
        let (gap_x, gap_y) = options.inner_gap;
        let gaps = self.tiles.len().saturating_sub(2) as i32;
        let space = |main: i32, cross: i32, gap_main: i32, gap_cross: i32| {
            (
                f64::from((main - gap_main).max(1)),
                f64::from((cross - gaps * gap_cross).max(1)),
            )
        };
        match self.kind {
            LayoutKind::Tile => {
                self.pull_tiled(index, edges, by, space(area.w, area.h, gap_x, gap_y));
            }
            LayoutKind::VerticalTile => {
                let by = (by.1, by.0);
                let space = space(area.h, area.w, gap_y, gap_x);
                self.pull_tiled(index, edges.transpose(), by, space);
            }
            LayoutKind::Scroller => {
                let tile = &mut self.tiles[index];
                let change = f64::from(edges.outward(by).0) / f64::from(area.w);
                tile.width = (tile.width + change).clamp(MIN_SHARE, 1.0);
            }
        }
        true
    }

    /// The border between the master and the stack follows the pointer, and so
    /// does the closest one in the stack.
    fn pull_tiled(
        &mut self,
        index: usize,
        edges: Edges,
        (main, cross): (i32, i32),
        (width, height): (f64, f64),
    ) {
        if self.tiles.len() < 2 {
            return;
        }
        if edges.left || edges.right {
            let ratio = self.master_ratio + f64::from(main) / width;
            self.master_ratio = ratio.clamp(MIN_SHARE, 1.0 - MIN_SHARE);
        }
        let stack = &mut self.tiles[1..];
        let Some(index) = index.checked_sub(1).filter(|_| stack.len() > 1) else {
            return;
        };
        if !edges.top && !edges.bottom {
            return;
        }
        // The outer ones cannot move, so take the other side there.
        let last = stack.len() - 1;
        let upper = if (edges.top && index > 0) || index == last {
            index - 1
        } else {
            index
        };
        let total: f64 = stack.iter().map(|tile| tile.weight).sum();
        let both = stack[upper].weight + stack[upper + 1].weight;
        // Others can have made them smaller than that already.
        let min = (total * MIN_SHARE).min(both / 2.0);
        let weight = stack[upper].weight + f64::from(cross) / height * total;
        stack[upper].weight = weight.clamp(min, both - min);
        stack[upper + 1].weight = both - stack[upper].weight;
    }

    /// Scrolls as little as possible to show the focused window. To be called
    /// after every change.
    pub fn scroll_to_focus(&mut self, area: Rect, options: &Options) {
        let area = area.shrink(options.outer_gap.0, options.outer_gap.1);
        let columns = self.columns(area, options);
        let (Some(&(x, w)), Some(&(last_x, last_w))) = (columns.get(self.focus), columns.last())
        else {
            self.scroll = 0;
            return;
        };
        // Leave room for a bit of the windows on both sides.
        let peek = options.peek.min((area.w - w) / 2).max(0);
        let (min, max) = (x + w + peek - area.w, x - peek);
        let end = (last_x + last_w - area.w).max(0);
        self.scroll = self.scroll.clamp(min, max.max(min)).clamp(0, end);
    }

    /// Where the tiles go, in order. Some can be outside of `area`.
    pub(super) fn rects(&self, area: Rect, options: &Options) -> Vec<Rect> {
        let area = area.shrink(options.outer_gap.0, options.outer_gap.1);
        let (gap_x, gap_y) = options.inner_gap;
        match self.kind {
            LayoutKind::Tile => self.tiled(area, gap_x, gap_y),
            LayoutKind::VerticalTile => {
                let rects = self.tiled(area.transpose(), gap_y, gap_x);
                rects.into_iter().map(Rect::transpose).collect()
            }
            LayoutKind::Scroller => {
                let columns = self.columns(area, options).into_iter();
                columns
                    .map(|(x, w)| Rect::new(area.x + x - self.scroll, area.y, w, area.h))
                    .collect()
            }
        }
    }

    fn tiled(&self, area: Rect, gap_x: i32, gap_y: i32) -> Vec<Rect> {
        let stack = match self.tiles.as_slice() {
            [] => return Vec::new(),
            [_] => return vec![area],
            [_, stack @ ..] => stack,
        };
        let space = f64::from(area.w - gap_x);
        let master = ((space * self.master_ratio).round() as i32).max(1);
        let x = area.x + master + gap_x;
        let w = (area.w - master - gap_x).max(1);

        let mut rects = vec![Rect::new(area.x, area.y, master, area.h)];
        let gaps = gap_y * (stack.len() as i32 - 1);
        let space = f64::from((area.h - gaps).max(0));
        let total: f64 = stack.iter().map(|tile| tile.weight).sum();
        // Round the edges rather than the sizes, so that they add up.
        let mut before = 0.0;
        for (index, tile) in stack.iter().enumerate() {
            let start = (space * before / total).round() as i32;
            before += tile.weight;
            let end = (space * before / total).round() as i32;
            let y = area.y + start + gap_y * index as i32;
            rects.push(Rect::new(x, y, w, (end - start).max(1)));
        }
        rects
    }

    /// Start and width of each window in the scroller, before scrolling.
    fn columns(&self, area: Rect, options: &Options) -> Vec<(i32, i32)> {
        let alone = self.tiles.len() == 1;
        let mut x = 0;
        let columns = self.tiles.iter().map(|tile| {
            let width = if alone { 1.0 } else { tile.width };
            let width = ((f64::from(area.w) * width).round() as i32).max(1);
            let start = x;
            x += width + options.inner_gap.0;
            (start, width)
        });
        columns.collect()
    }
}

/// The index after or before this one, around the ends.
fn step(index: usize, count: usize, forward: bool) -> usize {
    let by = if forward { 1 } else { count - 1 };
    (index + by) % count
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0, 0, 1010, 1006);

    fn options() -> Options {
        Options {
            inner_gap: (10, 8),
            outer_gap: (5, 3),
            master_ratio: 0.6,
            new_is_master: false,
            column_width: 0.8,
            peek: 20,
        }
    }

    /// Has the windows 1 to `count`, in order. The last is focused.
    fn workspace(kind: LayoutKind, count: u32) -> Workspace<u32> {
        let mut workspace = Workspace::new(kind, &options());
        for window in 1..=count {
            workspace.insert(window, &options());
        }
        workspace
    }

    fn order(workspace: &Workspace<u32>) -> Vec<u32> {
        workspace.windows().copied().collect()
    }

    fn scrolled(workspace: &mut Workspace<u32>) -> Vec<Rect> {
        workspace.scroll_to_focus(AREA, &options());
        workspace.rects(AREA, &options())
    }

    #[test]
    fn one_window_fills_the_area() {
        for kind in [
            LayoutKind::Tile,
            LayoutKind::VerticalTile,
            LayoutKind::Scroller,
        ] {
            let rects = scrolled(&mut workspace(kind, 1));
            assert_eq!(rects, [Rect::new(5, 3, 1000, 1000)], "{kind}");
            assert_eq!(scrolled(&mut workspace(kind, 0)), [], "{kind}");
        }
    }

    #[test]
    fn tile_has_a_master_and_a_stack() {
        let rects = workspace(LayoutKind::Tile, 3).rects(AREA, &options());
        assert_eq!(
            rects,
            [
                Rect::new(5, 3, 594, 1000),
                Rect::new(609, 3, 396, 496),
                Rect::new(609, 507, 396, 496),
            ]
        );
    }

    #[test]
    fn vertical_tile_has_the_master_on_top() {
        let rects = workspace(LayoutKind::VerticalTile, 3).rects(AREA, &options());
        assert_eq!(
            rects,
            [
                Rect::new(5, 3, 1000, 595),
                Rect::new(5, 606, 495, 397),
                Rect::new(510, 606, 495, 397),
            ]
        );
    }

    #[test]
    fn stack_fills_the_area_despite_rounding() {
        for count in 2..40 {
            let rects = workspace(LayoutKind::Tile, count).rects(AREA, &options());
            let last = rects.last().unwrap();
            assert_eq!(last.y + last.h, 1003, "{count}");
            for pair in rects[1..].windows(2) {
                assert_eq!(pair[1].y - (pair[0].y + pair[0].h), 8, "{count}");
            }
        }
    }

    #[test]
    fn tiny_areas_do_not_break_anything() {
        for kind in LayoutKind::ALL {
            let mut workspace = workspace(kind, 30);
            for size in 0..40 {
                let area = Rect::new(0, 0, size, size);
                workspace.resize(9, -9, area, &options());
                workspace.scroll_to_focus(area, &options());
                for rect in workspace.rects(area, &options()) {
                    assert!(rect.w > 0 && rect.h > 0, "{kind} {size} {rect:?}");
                }
            }
        }
    }

    #[test]
    fn new_windows_go_where_the_options_say() {
        let mut masters = Options {
            new_is_master: true,
            ..options()
        };
        let mut workspace = Workspace::new(LayoutKind::Tile, &masters);
        workspace.insert(1, &masters);
        workspace.insert(2, &masters);
        assert_eq!(order(&workspace), [2, 1]);
        // In a row there is no master, so they go after the focused one.
        workspace.set_kind(LayoutKind::Scroller);
        workspace.insert(3, &masters);
        assert_eq!(order(&workspace), [2, 3, 1]);
        workspace.set_kind(LayoutKind::Tile);
        masters.new_is_master = false;
        workspace.insert(4, &masters);
        assert_eq!(order(&workspace), [2, 3, 4, 1]);
        assert_eq!(workspace.focused(), Some(&4));
    }

    #[test]
    fn removing_keeps_a_sensible_focus() {
        let mut workspace = workspace(LayoutKind::Tile, 4);
        workspace.focus(&2);
        assert!(workspace.remove(&1));
        assert_eq!(workspace.focused(), Some(&2));
        assert!(workspace.remove(&2));
        assert_eq!(workspace.focused(), Some(&3));
        workspace.focus(&4);
        assert!(workspace.remove(&4));
        assert_eq!(workspace.focused(), Some(&3));
        assert!(!workspace.remove(&4));
        assert!(workspace.remove(&3));
        assert_eq!(workspace.focused(), None);
    }

    #[test]
    fn focus_and_move_follow_directions() {
        let mut workspace = workspace(LayoutKind::Tile, 3);
        workspace.focus_toward(Direction::Up, AREA, &options());
        assert_eq!(workspace.focused(), Some(&2));
        workspace.move_toward(Direction::Left, AREA, &options());
        assert_eq!(order(&workspace), [2, 1, 3]);
        assert_eq!(workspace.focused(), Some(&2));
        workspace.move_toward(Direction::Left, AREA, &options());
        assert_eq!(order(&workspace), [2, 1, 3]);
    }

    #[test]
    fn steps_go_around_the_ends() {
        let mut workspace = workspace(LayoutKind::Tile, 3);
        workspace.focus_step(true);
        assert_eq!(workspace.focused(), Some(&1));
        workspace.focus_step(false);
        assert_eq!(workspace.focused(), Some(&3));
        workspace.move_step(true);
        assert_eq!(order(&workspace), [3, 2, 1]);

        let mut empty = Workspace::<u32>::new(LayoutKind::Tile, &options());
        empty.focus_step(false);
        empty.move_step(true);
        empty.resize(5, 5, AREA, &options());
        assert_eq!(empty.focused(), None);
    }

    #[test]
    fn resizing_grows_the_focused_window() {
        let mut workspace = workspace(LayoutKind::Tile, 3);
        let before = workspace.rects(AREA, &options());
        workspace.resize(100, 100, AREA, &options());
        let after = workspace.rects(AREA, &options());
        assert!((after[2].w - before[2].w - 100).abs() <= 1, "{after:?}");
        assert!((after[2].h - before[2].h - 100).abs() <= 1, "{after:?}");
        assert!(after[1].h < before[1].h);

        // The size of a place stays when windows swap.
        workspace.move_toward(Direction::Up, AREA, &options());
        assert_eq!(workspace.rects(AREA, &options()), after);
    }

    #[test]
    fn pulled_borders_follow_the_pointer() {
        let down = Edges {
            right: true,
            bottom: true,
            ..Edges::default()
        };
        let up = Edges {
            left: true,
            top: true,
            ..Edges::default()
        };
        // The window, its edges, and the one above the border that moves.
        for (window, edges, upper) in [(2, down, 1), (3, up, 1), (3, down, 2), (4, down, 2)] {
            let before = workspace(LayoutKind::Tile, 4);
            let old = before.rects(AREA, &options());
            let mut workspace = before.clone();
            // Only the last one counts.
            for by in [(9000, 9000), (-9000, -9000), (100, 60)] {
                assert!(workspace.pull_tile(&before, &window, edges, by, AREA, &options()));
            }
            let new = workspace.rects(AREA, &options());
            assert!((new[0].w - old[0].w - 100).abs() <= 1, "{window}");
            for index in 1..4 {
                let expected = if index == upper { 60 } else { 0 };
                let bottom = |rect: Rect| rect.y + rect.h;
                let moved = bottom(new[index]) - bottom(old[index]);
                assert!((moved - expected).abs() <= 1, "{window} {index}: {moved}");
            }
        }
    }

    #[test]
    fn pulling_ends_when_windows_change() {
        let before = workspace(LayoutKind::Scroller, 2);
        let mut workspace = before.clone();
        let edges = Edges {
            left: true,
            ..Edges::default()
        };
        assert!(workspace.pull_tile(&before, &2, edges, (100, 5), AREA, &options()));
        assert_eq!(workspace.rects(AREA, &options())[1].w, 700);
        workspace.remove(&1);
        assert!(!workspace.pull_tile(&before, &2, edges, (0, 0), AREA, &options()));
    }

    #[test]
    fn resizing_stops_before_windows_vanish() {
        for kind in LayoutKind::ALL {
            let mut workspace = workspace(kind, 3);
            for _ in 0..100 {
                workspace.resize(-500, -500, AREA, &options());
            }
            for rect in workspace.rects(AREA, &options()) {
                assert!(rect.w >= 40 && rect.h >= 40, "{kind} {rect:?}");
            }
        }
    }

    #[test]
    fn scroller_shows_the_focused_window_and_a_bit_of_the_next() {
        let mut workspace = workspace(LayoutKind::Scroller, 3);
        // The last one is against the right edge.
        assert_eq!(scrolled(&mut workspace)[2], Rect::new(205, 3, 800, 1000));

        workspace.focus_step(false);
        let rects = scrolled(&mut workspace);
        assert_eq!(rects[1].x, 5 + 20);
        assert_eq!(rects[2].x, 5 + 20 + 800 + 10);

        // Nothing moves if the focused window is visible already.
        workspace.focus_step(false);
        assert_eq!(scrolled(&mut workspace)[0].x, 5);
        workspace.focus_step(true);
        assert_eq!(scrolled(&mut workspace)[1].x, 5 + 1000 - 800 - 20);
    }

    #[test]
    fn scroller_goes_back_when_there_is_room() {
        let mut workspace = workspace(LayoutKind::Scroller, 3);
        scrolled(&mut workspace);
        workspace.remove(&2);
        workspace.remove(&3);
        assert_eq!(scrolled(&mut workspace), [Rect::new(5, 3, 1000, 1000)]);
    }

    #[test]
    fn scroller_keeps_widths_with_their_windows() {
        let mut workspace = workspace(LayoutKind::Scroller, 2);
        workspace.resize(-300, 0, AREA, &options());
        workspace.move_toward(Direction::Left, AREA, &options());
        assert_eq!(order(&workspace), [2, 1]);
        let rects = scrolled(&mut workspace);
        assert_eq!((rects[0].w, rects[1].w), (500, 800));
    }
}
