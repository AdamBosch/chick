//! Three fingers that move over the touchpad together.

use chick_ipc::Step;

/// Two fingers scroll, and libinput has no swipes with fewer than three.
const FINGERS: u32 = 3;

/// A swipe that has not done anything yet.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Swipe {
    x: f64,
    y: f64,
}

impl Swipe {
    /// `None` if it has another number of fingers.
    pub fn begin(fingers: u32) -> Option<Self> {
        (fingers == FINGERS).then(Self::default)
    }

    /// Tells which workspace to go to, once the fingers are `distance` away from
    /// where they started. The workspaces go along with the fingers, so the next
    /// one comes with a swipe to the left.
    pub fn moved(&mut self, (x, y): (f64, f64), distance: f64) -> Option<Step> {
        self.x += x;
        self.y += y;
        // Mostly up or down means something else.
        if self.x.abs() < distance || self.x.abs() <= self.y.abs() {
            return None;
        }
        Some(match self.x < 0.0 {
            true => Step::Next,
            false => Step::Previous,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swipe(steps: &[(f64, f64)]) -> Option<Step> {
        let mut swipe = Swipe::begin(3).unwrap();
        steps.iter().find_map(|&step| swipe.moved(step, 100.0))
    }

    #[test]
    fn only_three_fingers_count() {
        assert!(Swipe::begin(2).is_none());
        assert!(Swipe::begin(3).is_some());
        assert!(Swipe::begin(4).is_none());
    }

    #[test]
    fn workspaces_follow_the_fingers() {
        assert_eq!(swipe(&[(-60.0, 5.0), (-60.0, 5.0)]), Some(Step::Next));
        assert_eq!(swipe(&[(60.0, -5.0), (60.0, -5.0)]), Some(Step::Previous));
    }

    #[test]
    fn short_or_undone_swipes_do_nothing() {
        assert_eq!(swipe(&[(-60.0, 0.0)]), None);
        assert_eq!(swipe(&[(-60.0, 0.0), (60.0, 0.0), (-60.0, 0.0)]), None);
    }

    #[test]
    fn up_and_down_do_nothing() {
        assert_eq!(swipe(&[(0.0, 300.0)]), None);
        assert_eq!(swipe(&[(-120.0, 200.0)]), None);
    }
}
