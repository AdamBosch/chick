//! The daemon's side of a worker.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use chick_greet::message::{Channel, ChannelError, FromWorker, ToWorker};
use chick_greet::wait::wait_for;
use rustix::process::{Pid, PidfdFlags, pidfd_open};

/// Longer than a worker needs to end its session with force.
const STOP_WITHIN: Duration = Duration::from_secs(15);

/// A process for one login. Dropping it ends the session.
pub struct Worker {
    child: Child,
    channel: Channel,
}

impl AsFd for Worker {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.channel.as_fd()
    }
}

impl Worker {
    pub fn start(directory: &Path, terminal: u8) -> io::Result<Self> {
        let (channel, other) = Channel::pair()?;
        // The same program, also if the file was replaced by an update.
        let child = Command::new("/proc/self/exe")
            .arg("--worker")
            .arg(directory)
            .args(["--terminal", &terminal.to_string()])
            .stdin(Stdio::from(OwnedFd::from(other)))
            .spawn()?;
        Ok(Self { child, channel })
    }

    pub fn send(&self, message: &ToWorker) -> Result<(), ChannelError> {
        self.channel.send(message)
    }

    pub fn receive(&self) -> Result<Option<FromWorker>, ChannelError> {
        self.channel.receive()
    }

    /// Whether it ended by itself, after it was told to.
    fn ends(&self) -> io::Result<bool> {
        // It can be gone already, and then this fails.
        let _ = self.channel.send(&ToWorker::Stop);
        let process = pidfd_open(Pid::from_child(&self.child), PidfdFlags::empty())?;
        wait_for(process.as_fd(), Some(STOP_WITHIN))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        match self.ends() {
            Ok(true) => {}
            Ok(false) => tracing::error!("a worker does not end, using force"),
            Err(error) => tracing::error!("cannot wait for a worker: {error}"),
        }
        // Does nothing if it ended.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
