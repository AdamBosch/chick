//! Keys and buttons that are down.

use std::collections::HashSet;

use smithay::input::keyboard::Keycode;
use smithay::reexports::calloop::RegistrationToken;

#[derive(Default)]
pub struct Pressed {
    /// Keys that were used for a binding, and which clients know nothing about.
    pub taken: HashSet<Keycode>,
    /// Mouse buttons that were used to move or resize a window, likewise.
    pub buttons: HashSet<u32>,
    /// The timer that repeats a binding.
    pub repeat: Option<RegistrationToken>,
}
