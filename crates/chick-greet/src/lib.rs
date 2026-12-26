//! What the programs of the login screen share.

pub mod message;
pub mod sessions;
pub mod wait;

/// Where the login screen finds the socket of the daemon.
pub const SOCKET_VARIABLE: &str = "CHICK_GREET_SOCKET";
