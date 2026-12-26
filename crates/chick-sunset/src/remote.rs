//! The manual override, and how to send it to the running program.

use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chick_common::paths::{self, PathError};

use crate::color::Look;
use crate::schedule::check_temperature;

/// Who decides how the screen looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// The schedule.
    Auto,
    /// Normal colours.
    Off,
    /// This temperature in kelvin, with the gamma of the schedule.
    Temperature(u32),
}

impl Control {
    pub fn apply(self, scheduled: Look) -> Look {
        match self {
            Self::Auto => scheduled,
            Self::Off => Look::NEUTRAL,
            Self::Temperature(kelvin) => Look {
                temperature: kelvin.into(),
                ..scheduled
            },
        }
    }
}

/// The same text is used on the command line and in messages.
impl FromStr for Control {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "auto" => Ok(Self::Auto),
            "off" => Ok(Self::Off),
            _ => {
                let kelvin = text.parse().map_err(|_| {
                    format!("expected auto, off or a temperature in kelvin, not {text:?}")
                })?;
                check_temperature(kelvin).map(Self::Temperature)
            }
        }
    }
}

impl fmt::Display for Control {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::Off => f.write_str("off"),
            Self::Temperature(kelvin) => write!(f, "{kelvin}"),
        }
    }
}

/// Where the program for this Wayland session listens.
pub fn socket_path() -> Result<PathBuf, PathError> {
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
    Ok(paths::runtime_dir()?.join(socket_name(&display)))
}

fn socket_name(display: &OsStr) -> String {
    // It may also be a full path.
    let name = Path::new(display).file_name();
    let name = name.unwrap_or(OsStr::new("wayland-0")).to_string_lossy();
    format!("chick-sunset-{name}.sock")
}

pub fn send(path: &Path, control: Control) -> Result<(), String> {
    let send = || UnixDatagram::unbound()?.send_to(control.to_string().as_bytes(), path);
    match send() {
        Ok(_) => Ok(()),
        Err(error) if is_absent(&error) => Err("it is not running in this session".into()),
        Err(error) => Err(format!("cannot reach the running program: {error}")),
    }
}

/// Nobody listens. After a crash the socket file is still there.
fn is_absent(error: &io::Error) -> bool {
    use io::ErrorKind::{ConnectionRefused, NotFound};
    matches!(error.kind(), NotFound | ConnectionRefused)
}

/// Receives what [`send`] sends. The socket file is removed when dropped.
pub struct Listener {
    socket: UnixDatagram,
    path: PathBuf,
}

impl Listener {
    pub fn new(path: PathBuf) -> io::Result<Self> {
        if let Some(directory) = path.parent() {
            let mut builder = DirBuilder::new();
            builder.recursive(true).mode(0o700).create(directory)?;
        }
        match UnixDatagram::unbound()?.connect(&path) {
            Ok(()) => return Err(io::ErrorKind::AddrInUse.into()),
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                fs::remove_file(&path)?;
            }
            Err(error) if is_absent(&error) => {}
            Err(error) => return Err(error),
        }
        let socket = UnixDatagram::bind(&path)?;
        let listener = Self { socket, path };
        listener.socket.set_nonblocking(true)?;
        Ok(listener)
    }

    /// The next message, or `None` if there are no more for now.
    pub fn receive(&self) -> io::Result<Option<Result<Control, String>>> {
        let mut buffer = [0; 64];
        match self.socket.recv(&mut buffer) {
            Ok(length) => {
                let text = String::from_utf8_lossy(&buffer[..length]);
                Ok(Some(text.parse()))
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl AsFd for Listener {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In a directory of its own, which the test should remove.
    fn test_path(name: &str) -> PathBuf {
        let directory = format!("chick-sunset-test-{name}-{}", std::process::id());
        std::env::temp_dir().join(directory).join("socket")
    }

    #[test]
    fn text_round_trips() {
        for control in [Control::Auto, Control::Off, Control::Temperature(3500)] {
            assert_eq!(control.to_string().parse(), Ok(control));
        }
        for bad in ["", "on", "-1", "100", "3500K"] {
            assert!(bad.parse::<Control>().is_err(), "{bad}");
        }
    }

    #[test]
    fn overrides_the_schedule() {
        let scheduled = Look {
            temperature: 4000.0,
            gamma: 0.75,
        };
        assert_eq!(Control::Auto.apply(scheduled), scheduled);
        assert_eq!(Control::Off.apply(scheduled), Look::NEUTRAL);
        let manual = Control::Temperature(3000).apply(scheduled);
        assert_eq!((manual.temperature, manual.gamma), (3000.0, 0.75));
    }

    #[test]
    fn socket_is_named_after_the_display() {
        let expected = "chick-sunset-wayland-1.sock";
        assert_eq!(socket_name(OsStr::new("wayland-1")), expected);
        assert_eq!(socket_name(OsStr::new("/run/wayland-1")), expected);
        assert_eq!(socket_name(OsStr::new("")), "chick-sunset-wayland-0.sock");
    }

    #[test]
    fn messages_arrive() {
        let path = test_path("messages");
        assert!(send(&path, Control::Off).is_err());
        let listener = Listener::new(path.clone()).unwrap();
        assert!(listener.receive().unwrap().is_none());
        send(&path, Control::Off).unwrap();
        assert_eq!(listener.receive().unwrap(), Some(Ok(Control::Off)));

        let second = Listener::new(path.clone()).err().unwrap();
        assert_eq!(second.kind(), io::ErrorKind::AddrInUse);
        drop(listener);
        assert!(!path.exists());
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn replaces_the_socket_left_by_a_crash() {
        let path = test_path("crash");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        drop(UnixDatagram::bind(&path).unwrap());
        assert!(path.exists());
        assert!(
            send(&path, Control::Off)
                .unwrap_err()
                .contains("not running")
        );
        drop(Listener::new(path.clone()).unwrap());
        fs::remove_dir(path.parent().unwrap()).unwrap();
    }
}
