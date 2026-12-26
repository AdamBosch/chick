//! Areas in the compositor's space, in logical pixels.

use std::fmt;
use std::str::FromStr;

/// Written as `X,Y WIDTHxHEIGHT`, like `slurp` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Region {
    /// The part that is in both. `None` if they only touch, or not even that.
    pub fn intersection(&self, other: &Self) -> Option<Self> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        Self::from_edges(left.into(), top.into(), right, bottom)
    }

    /// The smallest region around all of these.
    pub fn around(regions: impl IntoIterator<Item = Self>) -> Option<Self> {
        regions.into_iter().reduce(|a, b| {
            let left = a.x.min(b.x).into();
            let top = a.y.min(b.y).into();
            let (right, bottom) = (a.right().max(b.right()), a.bottom().max(b.bottom()));
            Self::from_edges(left, top, right, bottom).unwrap_or(a)
        })
    }

    /// All logical pixels between two points, including those of the points.
    pub fn between(a: (f64, f64), b: (f64, f64)) -> Self {
        let first = |a: f64, b: f64| a.min(b).floor() as i32;
        let length = |a: f64, b: f64| (a.max(b).floor() - a.min(b).floor()) as i32;
        Self {
            x: first(a.0, b.0),
            y: first(a.1, b.1),
            width: length(a.0, b.0).saturating_add(1),
            height: length(a.1, b.1).saturating_add(1),
        }
    }

    pub fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= self.x.into()
            && y >= self.y.into()
            && x < self.right() as f64
            && y < self.bottom() as f64
    }

    // Wider, because a sum may not fit.
    pub fn right(&self) -> i64 {
        i64::from(self.x) + i64::from(self.width)
    }

    pub fn bottom(&self) -> i64 {
        i64::from(self.y) + i64::from(self.height)
    }

    fn from_edges(left: i64, top: i64, right: i64, bottom: i64) -> Option<Self> {
        Some(Self {
            x: left.try_into().ok()?,
            y: top.try_into().ok()?,
            width: (right - left).try_into().ok().filter(|&width| width > 0)?,
            height: (bottom - top)
                .try_into()
                .ok()
                .filter(|&height| height > 0)?,
        })
    }
}

impl fmt::Display for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            x,
            y,
            width,
            height,
        } = self;
        write!(f, "{x},{y} {width}x{height}")
    }
}

impl FromStr for Region {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let parse = || {
            let (position, size) = text.trim().split_once(' ')?;
            let (x, y) = position.split_once(',')?;
            let (width, height) = size.trim().split_once('x')?;
            let positive = |length: &str| length.parse().ok().filter(|&length: &i32| length > 0);
            Some(Self {
                x: x.parse().ok()?,
                y: y.parse().ok()?,
                width: positive(width)?,
                height: positive(height)?,
            })
        };
        parse().ok_or_else(|| format!("{text:?} is not a region such as \"10,20 300x400\""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(text: &str) -> Region {
        text.parse().unwrap()
    }

    #[test]
    fn reads_what_it_writes() {
        for text in ["0,0 1x1", "-1920,-20 300x400"] {
            assert_eq!(region(text).to_string(), text);
        }
        assert_eq!(region("1,2 3x4\n"), region("1,2 3x4"));
        for bad in [
            "",
            "1,2",
            "1,2 0x4",
            "1,2 3x-4",
            "1 2 3x4",
            "a,b cxd",
            "1,2 3x4x5",
        ] {
            assert!(bad.parse::<Region>().is_err(), "{bad}");
        }
    }

    #[test]
    fn finds_common_parts() {
        let screen = region("0,0 100x50");
        let common = |text| region(text).intersection(&screen);
        assert_eq!(common("-10,10 20x100"), Some(region("0,10 10x40")));
        assert_eq!(common("100,0 5x5"), None);
        assert_eq!(common("2147483647,0 2147483647x5"), None);
    }

    #[test]
    fn surrounds_outputs() {
        let all = [region("0,0 100x50"), region("-30,40 30x100")];
        assert_eq!(Region::around(all), Some(region("-30,0 130x140")));
        assert_eq!(Region::around([]), None);
    }

    #[test]
    fn includes_both_ends_of_a_drag() {
        let expected = region("10,20 11x6");
        assert_eq!(Region::between((10.2, 20.9), (20.7, 25.0)), expected);
        assert_eq!(Region::between((20.7, 20.9), (10.2, 25.0)), expected);
        // The last position on an output that is 1920 wide, and off its left.
        let line = Region::between((1919.996, 0.0), (-0.5, 0.0));
        assert_eq!(line, region("-1,0 1921x1"));
    }
}
