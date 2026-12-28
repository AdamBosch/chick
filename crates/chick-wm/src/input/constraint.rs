//! Lets games keep the pointer: locked in place, or inside their window.
//!
//! A program asks for it at any time, but only gets it while its window has both
//! the pointer and the keyboard. So whatever takes the focus away, such as a key
//! binding, also gives the pointer back.

use smithay::input::pointer::{PointerHandle, RelativeMotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{RegionAttributes, get_parent};
use smithay::wayland::pointer_constraints::{
    PointerConstraint, PointerConstraintsHandler, with_pointer_constraint,
};
use smithay::wayland::seat::WaylandFocus;

use crate::state::State;

/// What an active constraint does to the pointer.
enum Hold {
    Locked,
    /// Stays on this surface, and in this part of it if there is one.
    Confined(WlSurface, Option<RegionAttributes>),
}

/// How a device moved.
pub struct Movement {
    pub event: RelativeMotionEvent,
    /// Where the pointer goes if nothing holds it.
    pub target: Point<f64, Logical>,
    /// In milliseconds.
    pub time: u32,
}

impl State {
    /// Moves the pointer as far as programs let it.
    pub fn move_pointer(&mut self, movement: Movement) {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let hold = self.update_constraint();
        let from = pointer.current_location();
        if self.drag.is_none() {
            // Only remembered for the end of a grab. Unless the pointer stays, the
            // motion below replaces it right away.
            let under = match hold {
                Some(Hold::Locked) => self.surface_under(from),
                _ => None,
            };
            pointer.relative_motion(self, under, &movement.event);
        }
        let target = match hold {
            Some(Hold::Locked) => {
                pointer.frame(self);
                return;
            }
            Some(Hold::Confined(surface, region)) => {
                let inside = |x, y| self.is_inside(&surface, region.as_ref(), (x, y).into());
                hold_inside(from.into(), movement.target.into(), inside).into()
            }
            None => movement.target,
        };
        self.on_motion(&pointer, target, movement.time);
    }

    /// Starts or ends what the program below the pointer asked for. To be called
    /// after anything that can change the focus.
    pub fn follow_constraint(&mut self) {
        self.update_constraint();
    }

    fn update_constraint(&self) -> Option<Hold> {
        let pointer = self.seat.get_pointer()?;
        let surface = pointer.current_focus()?;
        // Nothing below may look at surfaces while this one is borrowed.
        let (region, was_active) = with_pointer_constraint(&surface, &pointer, |constraint| {
            constraint.map(|constraint| (constraint.region().cloned(), constraint.is_active()))
        })?;
        let allowed = self.drag.is_none() && !self.is_locked() && self.has_keyboard(&surface);
        let inside = self.is_inside(&surface, region.as_ref(), pointer.current_location());
        with_pointer_constraint(&surface, &pointer, |constraint| {
            let constraint = constraint?;
            let locked = matches!(&*constraint, PointerConstraint::Locked(_));
            // The region of a lock only says where it can start.
            let fits = inside || (locked && was_active);
            if !allowed || !fits {
                if was_active {
                    constraint.deactivate();
                }
                return None;
            }
            if !was_active {
                constraint.activate();
            }
            Some(match locked {
                true => Hold::Locked,
                false => Hold::Confined(surface.clone(), region),
            })
        })
    }

    /// Whether this surface belongs to what has the keyboard.
    fn has_keyboard(&self, surface: &WlSurface) -> bool {
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        let focused = focus.as_ref().and_then(|focus| focus.wl_surface());
        focused.is_some_and(|focused| root(&focused) == root(surface))
    }

    fn is_inside(
        &self,
        surface: &WlSurface,
        region: Option<&RegionAttributes>,
        position: Point<f64, Logical>,
    ) -> bool {
        self.surface_under(position).is_some_and(|(under, origin)| {
            let place = (position - origin).to_i32_floor::<i32>();
            under == *surface && region.is_none_or(|region| region.contains(place))
        })
    }
}

fn root(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    root
}

/// The way from a place inside to another one, up to the edge. It slides along
/// edges.
fn hold_inside(from: (f64, f64), to: (f64, f64), inside: impl Fn(f64, f64) -> bool) -> (f64, f64) {
    if inside(to.0, to.1) {
        return to;
    }
    let x = reach(from.0, to.0, |x| inside(x, from.1));
    let y = reach(from.1, to.1, |y| inside(x, y));
    (x, y)
}

/// Goes from `from` toward `to` while `inside` holds, but not quite to the edge:
/// clients get rounded numbers, which would be on the other side.
fn reach(from: f64, to: f64, inside: impl Fn(f64) -> bool) -> f64 {
    const GAP: f64 = 0.01;
    let fits = |value: f64| inside(value) && inside(value + GAP * (to - from).signum());
    if from == to || fits(to) {
        return to;
    }
    let (mut good, mut bad) = (from, to);
    while (bad - good).abs() > GAP {
        let middle = (good + bad) / 2.0;
        if fits(middle) {
            good = middle;
        } else {
            bad = middle;
        }
    }
    good
}

impl PointerConstraintsHandler for State {
    fn new_constraint(&mut self, _surface: &WlSurface, _pointer: &PointerHandle<Self>) {
        // It starts in `follow_constraint`, after all requests were handled.
    }

    /// A program with a lock says where the pointer should be when the lock ends.
    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        hint: Point<f64, Logical>,
    ) {
        let active = with_pointer_constraint(surface, pointer, |constraint| {
            constraint.is_some_and(|constraint| constraint.is_active())
        });
        let Some((under, origin)) = self.surface_under(pointer.current_location()) else {
            return;
        };
        // It has no say over places outside its window.
        if active && under == *surface && self.is_inside(surface, None, origin + hint) {
            pointer.set_location(origin + hint);
        }
    }
}

smithay::delegate_pointer_constraints!(State);
smithay::delegate_relative_pointer!(State);

#[cfg(test)]
mod tests {
    use super::*;

    /// Like an output with another one on its right.
    fn screen(x: f64, y: f64) -> bool {
        (0.0..1920.0).contains(&x) && (0.0..1080.0).contains(&y)
    }

    #[test]
    fn moves_freely_inside() {
        let to = hold_inside((5.0, 5.0), (1900.0, 1000.0), screen);
        assert_eq!(to, (1900.0, 1000.0));
    }

    #[test]
    fn stops_at_the_edge_and_slides() {
        // Strategy games scroll when the pointer is on the last pixel.
        let (x, y) = hold_inside((1000.0, 500.0), (5000.0, 600.0), screen);
        assert!((1919.9..1920.0).contains(&x), "{x}");
        assert_eq!(y, 600.0);
        let (x, y) = hold_inside((x, y), (x + 50.0, 700.0), screen);
        assert!((1919.9..1920.0).contains(&x), "{x}");
        assert_eq!(y, 700.0);
        // What clients get is rounded to 1/256.
        assert!((x * 256.0).round() / 256.0 < 1920.0);

        let (x, y) = hold_inside((10.0, 10.0), (-300.0, -300.0), screen);
        assert!(
            (0.0..0.1).contains(&x) && (0.0..0.1).contains(&y),
            "{x} {y}"
        );
    }

    #[test]
    fn does_not_drift_at_the_edge() {
        let mut place = hold_inside((1000.0, 500.0), (5000.0, 500.0), screen);
        let start = place.0;
        for _ in 0..1000 {
            place = hold_inside(place, (place.0 + 3.0, place.1), screen);
        }
        assert!(place.0 >= start, "{} {start}", place.0);
    }
}
