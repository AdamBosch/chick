//! Starts commands.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

use rustix::io::{FdFlags, fcntl_setfd};
use rustix::pipe::{PipeFlags, pipe_with};
use rustix::process::{Pid, PidfdFlags, pidfd_open};

/// Runs a command with `sh`, in the background. The file descriptor becomes
/// readable when it ends.
pub fn spawn(command: &str) -> io::Result<(Child, OwnedFd)> {
    start(&mut shell(command))
}

/// Like [`spawn`]. Also returns the reading end of a pipe, of which `$READY_FD`
/// is the other end.
pub fn spawn_locker(command: &str) -> io::Result<(Child, OwnedFd, OwnedFd)> {
    let (reader, writer) = pipe_with(PipeFlags::CLOEXEC)?;
    // Lets the child inherit it. No other can, because all are started by this
    // thread, and it is closed when this function returns.
    fcntl_setfd(&writer, FdFlags::empty())?;
    let mut shell = shell(command);
    shell.env("READY_FD", writer.as_raw_fd().to_string());
    let (child, ended) = start(&mut shell)?;
    Ok((child, ended, reader))
}

fn shell(command: &str) -> Command {
    let mut shell = Command::new("sh");
    // In a group of its own, Ctrl+C in the terminal of this program does not
    // end a locker.
    shell
        .args(["-c", command])
        .stdin(Stdio::null())
        .process_group(0);
    shell
}

fn start(command: &mut Command) -> io::Result<(Child, OwnedFd)> {
    let child = command.spawn()?;
    let ended = pidfd_open(Pid::from_child(&child), PidfdFlags::empty())?;
    Ok((child, ended))
}
