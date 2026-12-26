//! Pointer and keyboard events, as programs see them.

use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};
use smithay_client_toolkit::seat::pointer::{AxisScroll, PointerEventKind};

/// Something the pointer did over a surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerEvent {
    /// In logical pixels from the surface's top-left corner.
    pub position: (f64, f64),
    pub kind: PointerKind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerKind {
    Enter,
    Leave,
    Motion,
    /// A button code, such as [`BTN_LEFT`](crate::BTN_LEFT).
    Press(u32),
    Release(u32),
    Scroll(Scroll),
}

/// Positive values scroll down and right.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Scroll {
    /// Distance in logical pixels, for smooth scrolling.
    pub pixels: (f64, f64),
    /// Wheel clicks, for moving item by item. Wheels with fine resolution send
    /// parts of a click. Always zero for touchpads.
    pub clicks: (f64, f64),
}

impl PointerKind {
    pub(crate) fn from_wayland(kind: &PointerEventKind) -> Self {
        match *kind {
            PointerEventKind::Enter { .. } => Self::Enter,
            PointerEventKind::Leave { .. } => Self::Leave,
            PointerEventKind::Motion { .. } => Self::Motion,
            PointerEventKind::Press { button, .. } => Self::Press(button),
            PointerEventKind::Release { button, .. } => Self::Release(button),
            PointerEventKind::Axis {
                horizontal,
                vertical,
                ..
            } => Self::Scroll(Scroll {
                pixels: (horizontal.absolute, vertical.absolute),
                clicks: (clicks(&horizontal), clicks(&vertical)),
            }),
        }
    }
}

/// Compositors send either 120ths of a click or, if older, whole clicks.
fn clicks(axis: &AxisScroll) -> f64 {
    if axis.value120 != 0 {
        f64::from(axis.value120) / 120.0
    } else {
        f64::from(axis.discrete)
    }
}

/// Something that happened to the keyboard while a surface had its focus.
///
/// Has no `Debug`, so that passwords do not end up in logs by accident.
#[derive(Clone)]
pub enum KeyboardEvent {
    /// The surface got the keyboard focus.
    Enter,
    /// The surface lost the keyboard focus. Not sent if the surface closes.
    Leave,
    Press(Key),
    /// The key is being held down.
    Repeat(Key),
    Release(Key),
    /// Modifiers or the active layout changed.
    Modifiers {
        modifiers: Modifiers,
        /// Position in the user's list of layouts, from 0.
        layout: u32,
    },
}

#[derive(Clone)]
pub struct Key {
    /// The key's meaning in the active layout. Use it for keys such as Escape.
    pub keysym: Keysym,
    /// What the key types, after dead keys and compose. `None` for releases
    /// and for keys that do not type anything, such as Enter and Ctrl+C.
    pub text: Option<String>,
    /// The modifiers held down.
    pub modifiers: Modifiers,
}

impl Key {
    pub(crate) fn from_wayland(event: KeyEvent, modifiers: Modifiers) -> Self {
        Self {
            keysym: event.keysym,
            text: event.utf8.filter(|text| is_typed(text)),
            modifiers,
        }
    }
}

/// Keys such as Enter and Backspace come with control characters.
fn is_typed(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_not_text() {
        assert!(is_typed("a"));
        assert!(is_typed("å"));
        assert!(is_typed(" "));
        for control in ["", "\r", "\u{8}", "\u{1b}", "\u{3}", "\u{7f}"] {
            assert!(!is_typed(control), "{control:?}");
        }
    }

    #[test]
    fn scroll_clicks_from_new_and_old_compositors() {
        let axis = |discrete, value120| AxisScroll {
            discrete,
            value120,
            ..Default::default()
        };
        assert_eq!(clicks(&axis(0, -240)), -2.0);
        assert_eq!(clicks(&axis(0, 30)), 0.25);
        assert_eq!(clicks(&axis(1, 0)), 1.0);
        assert_eq!(clicks(&axis(0, 0)), 0.0);
    }
}
