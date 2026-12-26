//! Makes sure that only one selection is open. A second one would show and
//! capture the first.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::DirBuilderExt;

use chick_common::paths;
use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

/// Keep the file open for as long as the selection is. The system removes the
/// lock when the program ends, also after a crash.
///
/// `None` if there is another selection.
pub fn claim() -> io::Result<Option<File>> {
    let directory = paths::runtime_dir().map_err(io::Error::other)?;
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700).create(&directory)?;
    // One for each session, so that a nested one is separate. It may be a path.
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
    let display = display.to_string_lossy().replace('/', "-");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join(format!("chick-shot-{display}.lock")))?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(error) => Err(error.into()),
    }
}
