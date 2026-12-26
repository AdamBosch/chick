//! Where bars, wallpapers and launchers go, and what they leave for windows.

use super::{Edges, Rect};

/// What a layer surface wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// The edges it is attached to.
    pub anchor: Edges,
    /// 0 is as large as possible, between two edges it is attached to.
    pub size: (i32, i32),
    /// Left, right, top, bottom. Only matters for edges it is attached to.
    pub margin: [i32; 4],
    pub zone: Zone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    /// Keeps this much at its edge free from others.
    Reserve(i32),
    /// Stays out of what others reserved.
    Avoid,
    /// Uses the whole screen.
    Ignore,
}

/// Returns the place of each surface, and what is left for windows.
pub fn arrange_layers(screen: Rect, requests: &[Request]) -> (Vec<Rect>, Rect) {
    let mut left = screen;
    let mut places = vec![Rect::default(); requests.len()];
    // The ones that reserve space go first, or the result would depend on which
    // program started first.
    for (place, request) in places.iter_mut().zip(requests) {
        if let Some((edge, amount)) = request.reserves() {
            *place = request.place(left);
            left = left.without(edge, amount);
        }
    }
    for (place, request) in places.iter_mut().zip(requests) {
        if request.reserves().is_none() {
            *place = request.place(match request.zone {
                Zone::Ignore => screen,
                _ => left,
            });
        }
    }
    (places, left)
}

#[derive(Debug, Clone, Copy)]
enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Request {
    /// The edge where it keeps others out, and how much with its margin. It is
    /// not clear which one that is in a corner or in the middle.
    fn reserves(&self) -> Option<(Edge, i32)> {
        let Zone::Reserve(amount) = self.zone else {
            return None;
        };
        let Edges {
            left,
            right,
            top,
            bottom,
        } = self.anchor;
        let [margin_left, margin_right, margin_top, margin_bottom] = self.margin;
        let (edge, margin) = match (left == right, top == bottom) {
            (true, false) if top => (Edge::Top, margin_top),
            (true, false) => (Edge::Bottom, margin_bottom),
            (false, true) if left => (Edge::Left, margin_left),
            (false, true) => (Edge::Right, margin_right),
            _ => return None,
        };
        Some((edge, (amount + margin).max(0)))
    }

    fn place(&self, space: Rect) -> Rect {
        let [left, right, top, bottom] = self.margin;
        let anchor = self.anchor;
        let side = |on: bool, margin: i32| on.then_some(margin);
        let (x, w) = along(
            (space.x, space.w),
            self.size.0,
            side(anchor.left, left),
            side(anchor.right, right),
        );
        let (y, h) = along(
            (space.y, space.h),
            self.size.1,
            side(anchor.top, top),
            side(anchor.bottom, bottom),
        );
        Rect::new(x, y, w, h)
    }
}

/// Position and size on one axis, given the margins of the edges it is attached to.
fn along(
    (start, space): (i32, i32),
    size: i32,
    before: Option<i32>,
    after: Option<i32>,
) -> (i32, i32) {
    let (start, space) = (
        start + before.unwrap_or(0),
        space - before.unwrap_or(0) - after.unwrap_or(0),
    );
    let size = if size == 0 { space } else { size }.max(1);
    match (before, after) {
        (Some(_), None) => (start, size),
        (None, Some(_)) => (start + space - size, size),
        _ => (start + (space - size) / 2, size),
    }
}

impl Rect {
    fn without(self, edge: Edge, amount: i32) -> Self {
        let across = amount.min(self.w);
        let down = amount.min(self.h);
        match edge {
            Edge::Left => Self::new(self.x + across, self.y, self.w - across, self.h),
            Edge::Right => Self::new(self.x, self.y, self.w - across, self.h),
            Edge::Top => Self::new(self.x, self.y + down, self.w, self.h - down),
            Edge::Bottom => Self::new(self.x, self.y, self.w, self.h - down),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect::new(0, 0, 1000, 800);
    const ALL: Edges = Edges {
        left: true,
        right: true,
        top: true,
        bottom: true,
    };

    fn bar(height: i32) -> Request {
        Request {
            anchor: Edges {
                bottom: false,
                ..ALL
            },
            size: (0, height),
            margin: [0; 4],
            zone: Zone::Reserve(height),
        }
    }

    #[test]
    fn a_bar_leaves_the_rest_for_windows() {
        let (places, left) = arrange_layers(SCREEN, &[bar(30)]);
        assert_eq!(places, [Rect::new(0, 0, 1000, 30)]);
        assert_eq!(left, Rect::new(0, 30, 1000, 770));

        let floating = Request {
            margin: [10, 20, 5, 99],
            ..bar(30)
        };
        let (places, left) = arrange_layers(SCREEN, &[floating]);
        assert_eq!(places, [Rect::new(10, 5, 970, 30)]);
        assert_eq!(left, Rect::new(0, 35, 1000, 765));
    }

    #[test]
    fn the_order_only_matters_between_bars() {
        let wallpaper = Request {
            anchor: ALL,
            size: (0, 0),
            margin: [0; 4],
            zone: Zone::Ignore,
        };
        let notification = Request {
            anchor: Edges {
                right: true,
                top: true,
                ..Edges::default()
            },
            size: (200, 100),
            margin: [7, 10, 10, 7],
            zone: Zone::Avoid,
        };
        let (places, left) = arrange_layers(SCREEN, &[wallpaper, notification, bar(30), bar(20)]);
        assert_eq!(
            places,
            [
                SCREEN,
                Rect::new(790, 60, 200, 100),
                Rect::new(0, 0, 1000, 30),
                Rect::new(0, 30, 1000, 20),
            ]
        );
        assert_eq!(left, Rect::new(0, 50, 1000, 750));
    }

    #[test]
    fn every_edge_can_be_reserved() {
        for (anchor, expected) in [
            (
                Edges {
                    right: false,
                    ..ALL
                },
                Rect::new(40, 0, 960, 800),
            ),
            (Edges { left: false, ..ALL }, Rect::new(0, 0, 960, 800)),
            (
                Edges {
                    bottom: false,
                    ..ALL
                },
                Rect::new(0, 40, 1000, 760),
            ),
            (Edges { top: false, ..ALL }, Rect::new(0, 0, 1000, 760)),
            // Only that edge.
            (
                Edges {
                    left: true,
                    ..Edges::default()
                },
                Rect::new(40, 0, 960, 800),
            ),
            // None in particular.
            (ALL, SCREEN),
            (Edges::default(), SCREEN),
            (
                Edges {
                    left: true,
                    top: true,
                    ..Edges::default()
                },
                SCREEN,
            ),
        ] {
            let request = Request {
                anchor,
                size: (40, 40),
                ..bar(40)
            };
            assert_eq!(arrange_layers(SCREEN, &[request]).1, expected, "{anchor:?}");
        }
    }

    #[test]
    fn surfaces_without_edges_are_in_the_middle() {
        let launcher = Request {
            anchor: Edges::default(),
            size: (600, 400),
            margin: [50; 4],
            zone: Zone::Avoid,
        };
        let (places, _) = arrange_layers(SCREEN, &[bar(100), launcher]);
        assert_eq!(places[1], Rect::new(200, 250, 600, 400));
    }

    #[test]
    fn greedy_surfaces_leave_nothing_but_break_nothing() {
        let (places, left) = arrange_layers(SCREEN, &[bar(5000), bar(30), bar(-50)]);
        assert_eq!(left, Rect::new(0, 800, 1000, 0));
        assert!(places.iter().all(|place| place.w > 0 && place.h > 0));
        let (places, _) = arrange_layers(Rect::default(), &[bar(0)]);
        assert_eq!((places[0].w, places[0].h), (1, 1));
    }
}
