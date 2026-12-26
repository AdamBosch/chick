//! Makes sure that only one launcher is open, so that the same key binding can
//! open and close it.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

use chick_common::paths;
use rustix::fs::{FlockOperation, fcntl_lock};
use rustix::io::Errno;
use rustix::process::{Flock, FlockType, Signal, fcntl_getlk, getpid, kill_process};

/// Keep the file open for as long as the program runs. The system removes the
/// lock when the program ends, also after a crash.
///
/// `None` if there was another launcher, which is told to end.
pub fn claim_or_close() -> io::Result<Option<File>> {
    let path = path()?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(path)?;
    // More than once, because the other one may end in the meantime.
    for _ in 0..10 {
        match fcntl_lock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(Some(file)),
            Err(Errno::AGAIN | Errno::ACCESS) => {}
            Err(error) => return Err(error.into()),
        }
        let holder = fcntl_getlk(&file, &Flock::from(FlockType::WriteLock))?;
        if let Some(pid) = holder.and_then(|lock| lock.pid)
            && pid != getpid()
        {
            return match kill_process(pid, Signal::TERM) {
                Ok(()) | Err(Errno::SRCH) => Ok(None),
                Err(error) => Err(error.into()),
            };
        }
    }
    Err(io::Error::other("the lock file keeps changing"))
}

/// One for each session, so that a nested one is separate.
fn path() -> io::Result<PathBuf> {
    let directory = paths::runtime_dir().map_err(io::Error::other)?;
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700).create(&directory)?;
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
    // It may be a path.
    let display = display.to_string_lossy().replace('/', "-");
    Ok(directory.join(format!("chick-launch-{display}.lock")))
}
