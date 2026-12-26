//! Takes screenshots, and keeps them where the program that asked can read them.

use std::ffi::OsStr;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use chick_common::paths;
use chick_ui::capture::{Capturer, Output, Picture, Region, Shot, Source, compose};
use rustix::process::{Pid, Signal, kill_process};

/// Programs copy the picture, or delete it. What they leave behind is removed.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// Draws regions. It is another program, so it may be missing.
const SELECTOR: &str = "chick-shot";

type Error = Box<dyn std::error::Error>;

/// Takes a picture of each output.
pub fn shots(capturer: &mut Capturer) -> Result<Vec<Shot>, Error> {
    let outputs = capturer.outputs();
    let sources: Vec<Source> = outputs.iter().map(Source::Output).collect();
    let pictures = capturer.capture(&sources, false)?;
    let areas = outputs.iter().map(|output| output.area);
    let shots = areas.zip(pictures);
    Ok(shots
        .map(|(area, picture)| Shot { area, picture })
        .collect())
}

/// All outputs in one picture.
pub fn everything(capturer: &mut Capturer) -> Result<Picture, Error> {
    let shots = shots(capturer)?;
    let all = Region::around(shots.iter().map(|shot| shot.area)).ok_or("there is no output")?;
    compose(&shots, all).ok_or_else(|| "the picture would be too large".into())
}

pub fn one(capturer: &mut Capturer, source: Source) -> Result<Picture, Error> {
    let mut pictures = capturer.capture(&[source], false)?;
    pictures.pop().ok_or_else(|| "there is no picture".into())
}

/// How an output is called in a list.
pub fn output_name(output: &Output) -> String {
    output.name.clone().unwrap_or_else(|| "Unnamed".into())
}

/// Writes a picture to a new file that only this user can read.
pub fn save(picture: &Picture) -> Result<PathBuf, Error> {
    let png = picture.png()?;
    let path = new_path()?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(&png)?;
    Ok(path)
}

/// A name that is not used yet, in a directory of our own.
fn new_path() -> Result<PathBuf, Error> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let directory = paths::runtime_dir()?.join("screenshots");
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700).create(&directory)?;
    if let Err(error) = remove_old(&directory, SystemTime::now()) {
        tracing::debug!("cannot remove old screenshots: {error}");
    }
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let name = format!("Screenshot-{}-{count}.png", now.as_millis());
    Ok(directory.join(name))
}

fn remove_old(directory: &Path, now: SystemTime) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let modified = entry.metadata()?.modified()?;
        if now.duration_since(modified).is_ok_and(|age| age > KEEP) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Whether regions can be chosen.
pub fn has_selector() -> bool {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&paths).any(|path| path.join(SELECTOR).is_file())
}

/// Lets the user draw a region, and takes a picture of it. `None` if they do not
/// want to. `started` gets the process, to stop it.
pub fn area(started: impl FnOnce(Selecting)) -> Result<Option<PathBuf>, Error> {
    let path = new_path()?;
    let mut child = Command::new(SELECTOR)
        .args([OsStr::new("--select"), OsStr::new("--"), path.as_os_str()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start {SELECTOR}: {error}"))?;
    started(Selecting(Pid::from_child(&child)));
    match child.wait()?.code() {
        Some(0) => Ok(Some(path)),
        // Without a code it was stopped by a signal, most likely ours.
        Some(1) | None => Ok(None),
        Some(code) => Err(format!("{SELECTOR} ended with {code}").into()),
    }
}

/// A region is being drawn.
pub struct Selecting(Pid);

impl Selecting {
    pub fn stop(&self) {
        // Fails if it just ended.
        let _ = kill_process(self.0, Signal::TERM);
    }
}

/// As the portal wants it.
pub fn uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b'/' | b'-' | b'_' | b'.' | b'~' => uri.push(byte.into()),
            _ if byte.is_ascii_alphanumeric() => uri.push(byte.into()),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_addresses() {
        let path = Path::new("/run/a b/ü%.png");
        assert_eq!(uri(path), "file:///run/a%20b/%C3%BC%25.png");
    }

    #[test]
    fn removes_only_old_files() {
        let name = format!("chick-portal-old-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("a.png"), "").unwrap();
        let left = || fs::read_dir(&directory).unwrap().count();
        let now = SystemTime::now();
        remove_old(&directory, now).unwrap();
        assert_eq!(left(), 1);
        remove_old(&directory, now + KEEP + Duration::from_secs(60)).unwrap();
        assert_eq!(left(), 0);
        fs::remove_dir(&directory).unwrap();
    }
}
