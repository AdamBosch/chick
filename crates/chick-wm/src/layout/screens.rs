//! Where outputs are, and which mode they use.

use std::fmt;
use std::str::FromStr;

use serde::Deserialize;

use super::Rect;

/// Width and height, or x and y.
type Pair = (i32, i32);

/// Gives every output a place, from its size and the position in the config. The
/// ones without a position go to the right of the others.
pub fn arrange_screens(screens: &[(Pair, Option<Pair>)]) -> Vec<Rect> {
    let place =
        |((w, h), at): ((i32, i32), Option<(i32, i32)>)| at.map(|(x, y)| Rect::new(x, y, w, h));
    let mut right = screens
        .iter()
        .filter_map(|&screen| place(screen))
        .map(|rect| rect.x + rect.w)
        .max()
        .unwrap_or(0);
    let places = screens.iter().map(|&screen| {
        place(screen).unwrap_or_else(|| {
            let (w, h) = screen.0;
            let rect = Rect::new(right, 0, w, h);
            right += w;
            rect
        })
    });
    places.collect()
}

/// Keeps the pointer on an output. It slides along an edge without a neighbour.
pub fn confine(screens: &[Rect], from: (f64, f64), to: (f64, f64)) -> (f64, f64) {
    if screens.iter().any(|screen| screen.contains(to.0, to.1)) {
        return to;
    }
    let mut all = screens.iter();
    let current = all.find(|screen| screen.contains(from.0, from.1));
    let Some(screen) = current.or(screens.first()) else {
        return to;
    };
    // The far edges belong to the next output already.
    let clamp = |value: f64, start: i32, size: i32| {
        let start = f64::from(start);
        value.clamp(start, start + f64::from(size.max(1)) - 0.01)
    };
    (
        clamp(to.0, screen.x, screen.w),
        clamp(to.1, screen.y, screen.h),
    )
}

/// What to show on an output, such as `1920x1080@60`. Without the refresh rate,
/// the highest one is taken.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub struct ModeRequest {
    pub size: (u16, u16),
    /// In hertz.
    pub refresh: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("expected a mode such as \"1920x1080\" or \"1920x1080@60\", not {0:?}")]
pub struct BadMode(String);

impl FromStr for ModeRequest {
    type Err = BadMode;

    fn from_str(text: &str) -> Result<Self, BadMode> {
        let parse = || {
            let (size, refresh) = match text.split_once('@') {
                Some((size, refresh)) => (size, Some(refresh.trim().parse::<f64>().ok()?)),
                None => (text, None),
            };
            let (w, h) = size.split_once('x')?;
            let size = (w.trim().parse().ok()?, h.trim().parse().ok()?);
            let valid = refresh.is_none_or(|rate| rate.is_finite() && rate > 0.0);
            valid.then_some(Self { size, refresh })
        };
        parse().ok_or_else(|| BadMode(text.to_owned()))
    }
}

impl TryFrom<String> for ModeRequest {
    type Error = BadMode;

    fn try_from(text: String) -> Result<Self, BadMode> {
        text.parse()
    }
}

impl fmt::Display for ModeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", self.size.0, self.size.1)?;
        match self.refresh {
            Some(refresh) => write!(f, "@{refresh}"),
            None => Ok(()),
        }
    }
}

/// A mode that a monitor has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Available {
    pub size: (u16, u16),
    /// In thousandths of a hertz.
    pub refresh: i32,
    /// The monitor likes this one best.
    pub preferred: bool,
}

/// Returns the index of the mode to use, and whether it is what was asked for.
pub fn choose_mode(modes: &[Available], wanted: Option<ModeRequest>) -> Option<(usize, bool)> {
    let all = || modes.iter().enumerate();
    if let Some(wanted) = wanted {
        let same = all().filter(|(_, mode)| mode.size == wanted.size);
        let best = same.min_by_key(|(_, mode)| match wanted.refresh {
            Some(rate) => (mode.refresh - (rate * 1000.0) as i32).abs(),
            None => -mode.refresh,
        });
        if let Some((index, mode)) = best {
            // Screens have rates such as 59.94.
            let close = wanted
                .refresh
                .is_none_or(|rate| (f64::from(mode.refresh) / 1000.0 - rate).abs() < 1.0);
            return Some((index, close));
        }
    }
    let preferred = all().find(|(_, mode)| mode.preferred);
    let (index, _) = preferred.or(all().next())?;
    Some((index, wanted.is_none()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_without_a_position_go_to_the_right() {
        let (small, large) = ((100, 50), (200, 80));
        assert_eq!(
            arrange_screens(&[(small, None), (large, None)]),
            [Rect::new(0, 0, 100, 50), Rect::new(100, 0, 200, 80)]
        );
        assert_eq!(
            arrange_screens(&[(small, None), (large, Some((0, 0))), (small, None)]),
            [
                Rect::new(200, 0, 100, 50),
                Rect::new(0, 0, 200, 80),
                Rect::new(300, 0, 100, 50),
            ]
        );
    }

    #[test]
    fn the_pointer_stays_on_the_outputs() {
        let screens = [Rect::new(0, 0, 100, 100), Rect::new(100, 0, 100, 50)];
        assert_eq!(
            confine(&screens, (99.0, 10.0), (105.0, 12.0)),
            (105.0, 12.0)
        );
        // There is nothing to the right of the lower half, but it still moves down.
        let (x, y) = confine(&screens, (99.0, 80.0), (105.0, 85.0));
        assert!(x < 100.0 && x > 99.0 && y == 85.0);
        assert_eq!(confine(&screens, (5.0, 5.0), (-3.0, -9.0)), (0.0, 0.0));
        // The output it was on is gone.
        let (x, y) = confine(&screens, (900.0, 5.0), (901.0, 5.0));
        assert!(screens[0].contains(x, y));
        assert_eq!(confine(&[], (1.0, 1.0), (2.0, 2.0)), (2.0, 2.0));
    }

    #[test]
    fn modes_parse() {
        let mode = |text: &str| text.parse::<ModeRequest>();
        assert_eq!(
            mode("1920x1080@59.94").unwrap(),
            ModeRequest {
                size: (1920, 1080),
                refresh: Some(59.94)
            }
        );
        assert_eq!(mode("1920x1080").unwrap().to_string(), "1920x1080");
        for bad in [
            "", "1920", "1920x", "ax1080", "1x1@", "1x1@0", "1x1@nan", "99999x1",
        ] {
            assert!(mode(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn chooses_the_closest_mode() {
        let mode = |size, refresh, preferred| Available {
            size,
            refresh,
            preferred,
        };
        let (uhd, hd) = ((3840, 2160), (1920, 1080));
        let modes = [
            mode(uhd, 30_000, false),
            mode(uhd, 60_000, true),
            mode(hd, 59_940, false),
            mode(hd, 120_000, false),
        ];
        let choose = |text: &str| choose_mode(&modes, Some(text.parse().unwrap()));
        assert_eq!(choose_mode(&modes, None), Some((1, true)));
        assert_eq!(choose("1920x1080@60"), Some((2, true)));
        assert_eq!(choose("1920x1080"), Some((3, true)));
        assert_eq!(choose("1920x1080@144"), Some((3, false)));
        assert_eq!(choose("800x600"), Some((1, false)));
        assert_eq!(choose_mode(&[], None), None);
        assert_eq!(choose_mode(&modes[2..], None), Some((0, true)));
    }
}
