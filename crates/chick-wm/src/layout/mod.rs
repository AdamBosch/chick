//! Where windows go. Knows nothing about Wayland, so that it can be tested.
//!
//! `W` is whatever stands for a window: the real thing, or a number in the tests.

mod floating;
mod layers;
mod overview;
mod screens;
mod workspace;
mod workspaces;

use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

pub use floating::{Full, Mode, Place, Taken};
pub use layers::{Request, Zone, arrange_layers};
pub use overview::{arrange_overview, letter};
pub use screens::{Available, ModeRequest, arrange_screens, choose_mode, confine};
pub use workspace::Workspace;
pub use workspaces::{Status, Workspaces};

/// In logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// Smaller by this much on each side, but never empty.
    pub fn shrink(self, x: i32, y: i32) -> Self {
        Self {
            x: self.x + x,
            y: self.y + y,
            w: (self.w - 2 * x).max(1),
            h: (self.h - 2 * y).max(1),
        }
    }

    /// Seen from `origin`.
    pub fn relative_to(self, origin: Self) -> Self {
        Self::new(self.x - origin.x, self.y - origin.y, self.w, self.h)
    }

    /// The opposite of [`Self::relative_to`].
    pub fn moved_by(self, origin: Self) -> Self {
        Self::new(self.x + origin.x, self.y + origin.y, self.w, self.h)
    }

    /// Swaps the axes.
    fn transpose(self) -> Self {
        Self::new(self.y, self.x, self.h, self.w)
    }

    pub fn contains(self, x: f64, y: f64) -> bool {
        x >= f64::from(self.x)
            && y >= f64::from(self.y)
            && x < f64::from(self.x + self.w)
            && y < f64::from(self.y + self.h)
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    pub fn center(self) -> (f64, f64) {
        let middle = |start: i32, size: i32| f64::from(start) + f64::from(size) / 2.0;
        (middle(self.x, self.w), middle(self.y, self.h))
    }

    /// Whether `other` is completely inside.
    pub fn covers(self, other: Self) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && self.x + self.w >= other.x + other.w
            && self.y + self.h >= other.y + other.h
    }
}

/// How a workspace places its windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum LayoutKind {
    /// One master on the left, the others on top of each other on the right.
    #[default]
    Tile,
    /// One master at the top, the others next to each other below.
    VerticalTile,
    /// A row of windows that can be wider than the screen.
    Scroller,
}

impl LayoutKind {
    const ALL: [Self; 3] = [Self::Tile, Self::VerticalTile, Self::Scroller];

    pub fn next(self) -> Self {
        self.step(1)
    }

    pub fn previous(self) -> Self {
        self.step(Self::ALL.len() - 1)
    }

    fn step(self, by: usize) -> Self {
        let index = Self::ALL.iter().position(|&kind| kind == self);
        Self::ALL[(index.unwrap_or(0) + by) % Self::ALL.len()]
    }
}

impl fmt::Display for LayoutKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Tile => "tile",
            Self::VerticalTile => "vertical-tile",
            Self::Scroller => "scroller",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown layout {0:?}, expected \"tile\", \"vertical-tile\" or \"scroller\"")]
pub struct UnknownLayout(String);

impl FromStr for LayoutKind {
    type Err = UnknownLayout;

    fn from_str(text: &str) -> Result<Self, UnknownLayout> {
        let mut all = Self::ALL.into_iter();
        all.find(|kind| kind.to_string() == text)
            .ok_or_else(|| UnknownLayout(text.to_owned()))
    }
}

impl TryFrom<String> for LayoutKind {
    type Error = UnknownLayout;

    fn try_from(text: String) -> Result<Self, UnknownLayout> {
        text.parse()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// The sides of a window that are pulled to resize it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Edges {
    /// The ones at the corner closest to this position.
    pub fn closest(rect: Rect, x: f64, y: f64) -> Self {
        let left = x < f64::from(rect.x) + f64::from(rect.w) / 2.0;
        let top = y < f64::from(rect.y) + f64::from(rect.h) / 2.0;
        Self {
            left,
            right: !left,
            top,
            bottom: !top,
        }
    }

    /// How much larger a window gets when these are moved this far.
    fn outward(self, (x, y): (i32, i32)) -> (i32, i32) {
        let along = |before: bool, after: bool, by: i32| match (before, after) {
            (true, _) => by.saturating_neg(),
            (_, true) => by,
            _ => 0,
        };
        (
            along(self.left, self.right, x),
            along(self.top, self.bottom, y),
        )
    }

    fn transpose(self) -> Self {
        Self {
            left: self.top,
            right: self.bottom,
            top: self.left,
            bottom: self.right,
        }
    }
}

/// What all workspaces have in common.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// Between windows: horizontally, vertically.
    pub inner_gap: (i32, i32),
    /// Around all windows: left and right, top and bottom.
    pub outer_gap: (i32, i32),
    /// The part of the screen the master gets at first.
    pub master_ratio: f64,
    /// Whether a new window becomes the master, or goes after the focused one.
    pub new_is_master: bool,
    /// The part of the screen a window in the scroller gets at first.
    pub column_width: f64,
    /// How much of the next window stays visible in the scroller.
    pub peek: i32,
}

/// The window to go to from `from`, given where all windows are.
///
/// Only looks at windows next to `from`. The closest wins, then the one that
/// shares the longest edge.
pub fn neighbour(rects: &[Rect], from: usize, direction: Direction) -> Option<usize> {
    // Turn everything so that only "right" is left to solve.
    let turn = |rect: Rect| match direction {
        Direction::Right => rect,
        Direction::Left => Rect::new(-rect.x - rect.w, rect.y, rect.w, rect.h),
        Direction::Down => rect.transpose(),
        Direction::Up => Rect::new(-rect.y - rect.h, rect.x, rect.h, rect.w),
    };
    let start = turn(*rects.get(from)?);
    let candidates = rects.iter().enumerate().filter_map(|(index, &rect)| {
        let rect = turn(rect);
        let distance = rect.x - (start.x + start.w);
        let shared = (start.y + start.h).min(rect.y + rect.h) - start.y.max(rect.y);
        (index != from && distance >= 0 && shared > 0).then_some((distance, -shared, index))
    });
    candidates.min().map(|(_, _, index)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_names_round_trip() {
        for kind in LayoutKind::ALL {
            assert_eq!(kind.to_string().parse(), Ok(kind));
            assert_eq!(kind.next().previous(), kind);
        }
        assert!("spiral".parse::<LayoutKind>().is_err());
    }

    #[test]
    fn neighbours_are_found_by_position() {
        // A master, and two windows on the right of which the lower is taller.
        let rects = [
            Rect::new(0, 0, 50, 100),
            Rect::new(55, 0, 45, 30),
            Rect::new(55, 35, 45, 65),
        ];
        assert_eq!(neighbour(&rects, 0, Direction::Right), Some(2));
        assert_eq!(neighbour(&rects, 1, Direction::Left), Some(0));
        assert_eq!(neighbour(&rects, 1, Direction::Down), Some(2));
        assert_eq!(neighbour(&rects, 2, Direction::Up), Some(1));
        assert_eq!(neighbour(&rects, 0, Direction::Left), None);
        assert_eq!(neighbour(&rects, 0, Direction::Down), None);
        assert_eq!(neighbour(&[], 0, Direction::Down), None);
    }

    #[test]
    fn edges_of_the_closest_corner() {
        let edges = Edges::closest(Rect::new(10, 10, 100, 100), 20.0, 90.0);
        assert!(edges.left && edges.bottom && !edges.right && !edges.top);
        assert_eq!(edges.outward((-5, 7)), (5, 7));
        assert_eq!(edges.transpose().outward((7, -5)), (7, 5));
        assert_eq!(Edges::default().outward((3, 3)), (0, 0));
    }

    #[test]
    fn rects_compare() {
        let screen = Rect::new(0, 0, 100, 100);
        assert!(screen.covers(screen));
        assert!(!screen.covers(Rect::new(50, 0, 51, 10)));
        assert!(screen.overlaps(Rect::new(99, 99, 10, 10)));
        assert!(!screen.overlaps(Rect::new(100, 0, 10, 10)));
        assert!(screen.contains(99.9, 0.0));
        assert!(!screen.contains(100.0, 0.0));
        assert_eq!(Rect::new(0, 0, 4, 40).shrink(3, 3), Rect::new(3, 3, 1, 34));
    }
}
