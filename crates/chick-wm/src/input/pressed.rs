//! Keys that are down.

use std::collections::HashSet;

use smithay::input::keyboard::Keycode;
use smithay::reexports::calloop::RegistrationToken;

#[derive(Default)]
pub struct Pressed {
    /// Keys that were used for a binding, and which clients know nothing about.
    pub taken: HashSet<Keycode>,
    /// The timer that repeats a binding.
    pub repeat: Option<RegistrationToken>,
}
