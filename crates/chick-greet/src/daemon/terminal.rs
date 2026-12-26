//! The virtual terminal that everything is shown on.

use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::termios::{
    LocalModes, OptionalActions, QueueSelector, Termios, tcflush, tcgetattr, tcsetattr,
};

/// Tells which terminal is shown, and wakes up those who wait when that changes.
const SHOWN: &str = "/sys/class/tty/tty0/active";
/// From `linux/vt.h`.
const VT_ACTIVATE: libc::Ioctl = 0x5606;

pub struct Terminal {
    number: u8,
    /// With its settings from before. It can work without, just not as nicely.
    device: Option<(File, Termios)>,
}

impl Terminal {
    /// Takes the terminal. What is typed there is not shown any more: before the login
    /// screen is there, that could be a password.
    pub fn open(number: u8) -> Self {
        let open = || -> io::Result<(File, Termios)> {
            let device = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NOCTTY)
                .open(format!("/dev/tty{number}"))?;
            let before = tcgetattr(&device)?;
            let mut quiet = before.clone();
            quiet.local_modes.remove(LocalModes::ECHO);
            tcsetattr(&device, OptionalActions::Now, &quiet)?;
            Ok((device, before))
        };
        let device = open()
            .inspect_err(|error| tracing::warn!("cannot prepare tty{number}: {error}"))
            .ok();
        Self { number, device }
    }

    pub fn number(&self) -> u8 {
        self.number
    }

    /// Switches to it.
    #[allow(unsafe_code)]
    pub fn show(&self) {
        let Some((device, _)) = &self.device else {
            return;
        };
        // SAFETY: the file is open, and this call takes a number, not a pointer.
        let result = unsafe {
            libc::ioctl(
                device.as_raw_fd(),
                VT_ACTIVATE,
                libc::c_ulong::from(self.number),
            )
        };
        if result != 0 {
            let error = io::Error::last_os_error();
            tracing::warn!("cannot switch to tty{}: {error}", self.number);
        }
    }

    /// Forgets what was typed, so that nothing else reads it.
    pub fn flush(&self) {
        if let Some((device, _)) = &self.device
            && let Err(error) = tcflush(device, QueueSelector::IFlush)
        {
            tracing::debug!("cannot flush the terminal: {error}");
        }
    }

    /// Waits until it is shown: somebody can be working on another one, and a compositor
    /// cannot start in the background. Returns `false` if `stop` can be read.
    pub fn wait_until_shown(&self, stop: BorrowedFd) -> bool {
        let wait = || -> io::Result<bool> {
            let mut shown = File::open(SHOWN)?;
            let name = format!("tty{}", self.number);
            loop {
                let mut text = String::new();
                shown.rewind()?;
                shown.read_to_string(&mut text)?;
                if text.trim() == name {
                    return Ok(true);
                }
                let mut fds = [
                    PollFd::from_borrowed_fd(stop, PollFlags::IN),
                    PollFd::from_borrowed_fd(shown.as_fd(), PollFlags::PRI),
                ];
                match poll(&mut fds, None) {
                    Ok(_) if !fds[0].revents().is_empty() => return Ok(false),
                    Ok(_) | Err(Errno::INTR) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        };
        wait().unwrap_or_else(|error| {
            tracing::warn!("cannot tell which terminal is shown: {error}");
            true
        })
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some((device, before)) = &self.device {
            // It is only for the next one to use it, who usually does the same.
            let _ = tcsetattr(device, OptionalActions::Now, before);
        }
    }
}

/// The name that PAM uses.
pub fn name(number: u8) -> CString {
    CString::new(format!("tty{number}")).unwrap_or_default()
}
