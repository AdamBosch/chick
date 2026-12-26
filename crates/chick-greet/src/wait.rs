//! Waiting for file descriptors.

use std::io;
use std::os::fd::BorrowedFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

/// Waits until at least one can be read, or was closed at the other end. Tells which, in
/// the same order. After the timeout, none is. `None` in the list is never ready.
pub fn wait(fds: &[Option<BorrowedFd>], timeout: Option<Duration>) -> io::Result<Vec<bool>> {
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    loop {
        let there = fds.iter().flatten();
        let mut polled: Vec<PollFd> = there
            .map(|fd| PollFd::from_borrowed_fd(*fd, PollFlags::IN))
            .collect();
        let left = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
        let left = left.and_then(|left| Timespec::try_from(left).ok());
        match poll(&mut polled, left.as_ref()) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(error) => return Err(error.into()),
        }
        let mut ready = polled.iter().map(|fd| !fd.revents().is_empty());
        let is_ready = |fd: &Option<_>| fd.is_some() && ready.next() == Some(true);
        return Ok(fds.iter().map(is_ready).collect());
    }
}

/// Whether this one is ready before the timeout.
pub fn wait_for(fd: BorrowedFd, timeout: Option<Duration>) -> io::Result<bool> {
    Ok(wait(&[Some(fd)], timeout)?.contains(&true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::AsFd;

    #[test]
    fn tells_which_is_ready() {
        let (quiet, _other) = io::pipe().unwrap();
        let (written, mut writer) = io::pipe().unwrap();
        let (closed, end) = io::pipe().unwrap();
        writer.write_all(b"x").unwrap();
        drop(end);
        let fds = [
            Some(quiet.as_fd()),
            None,
            Some(written.as_fd()),
            Some(closed.as_fd()),
        ];
        assert_eq!(wait(&fds, None).unwrap(), [false, false, true, true]);
        let short = Some(Duration::from_millis(5));
        assert!(!wait_for(quiet.as_fd(), short).unwrap());
    }
}
