//! Message types and client for talking to chick-wm.
//!
//! ```no_run
//! use chick_ipc::{Client, EventKind};
//!
//! # fn main() -> Result<(), chick_ipc::ClientError> {
//! let mut client = Client::connect()?;
//! client.dispatch(&"workspace 3".parse().expect("a valid action"))?;
//! for window in client.windows()? {
//!     println!("{}: {}", window.app_id, window.title);
//! }
//!
//! let mut events = client.subscribe(&[EventKind::KeyboardLayout])?;
//! loop {
//!     println!("{:?}", events.wait()?);
//! }
//! # }
//! ```
//!
//! The protocol itself is described in this crate's README.md.

mod action;
mod client;
mod message;
mod wire;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use chick_common::paths::{self, PathError};

pub use action::{Action, ActionError, LayoutTarget, OutputTarget, Step, Toward, WorkspaceTarget};
pub use client::{Client, ClientError, Events};
pub use message::{
    DEFAULT_MODE, Event, EventKind, Hello, KeyboardLayout, Mode, Output, Rect, Reply, Request,
    Response, UnknownEvent, Window, Workspace,
};
pub use wire::{Lines, MAX_REQUEST, decode, encode};

/// Goes up when a change would break programs built with an older version.
/// See "Changing the protocol" in this crate's README.md.
pub const PROTOCOL: u32 = 1;

/// Where the window manager listens that has this `WAYLAND_DISPLAY`.
///
/// The window manager has to create the directory, with mode 0700.
pub fn socket_path(display: &OsStr) -> Result<PathBuf, PathError> {
    Ok(paths::runtime_dir()?.join(socket_name(display)))
}

fn socket_name(display: &OsStr) -> String {
    // It may also be a full path. Without a value, Wayland uses `wayland-0`.
    let name = Path::new(display).file_name();
    let name = name.unwrap_or(OsStr::new("wayland-0")).to_string_lossy();
    format!("{name}.sock")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_is_named_after_the_display() {
        let name = |display: &str| socket_name(OsStr::new(display));
        assert_eq!(name("wayland-1"), "wayland-1.sock");
        assert_eq!(name("/run/user/1000/wayland-1"), "wayland-1.sock");
        assert_eq!(name(""), "wayland-0.sock");
    }
}
