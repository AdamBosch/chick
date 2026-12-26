//! What was copied before, as one file per entry.
//!
//! A file is named after the number of its entry, and holds the MIME type, a
//! line break and the contents. New entries have higher numbers.

use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{self, Read, Write};
use std::num::{NonZeroU64, NonZeroUsize};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;

use chick_common::paths::{self, PathError};
use serde::Deserialize;

use crate::mime;

const LONGEST_MIME: usize = 255;
/// How much of an entry is read to describe it.
const START: u64 = 4096;
/// In characters. Longer than a menu shows, so that searching finds more.
const PREVIEW: usize = 200;

/// Sizes are in MiB.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub entries: NonZeroUsize,
    /// Anything larger is not kept.
    pub entry_size: NonZeroU64,
    pub total_size: NonZeroU64,
}

impl Default for Limits {
    fn default() -> Self {
        let size = |mib| NonZeroU64::new(mib).unwrap_or(NonZeroU64::MIN);
        Self {
            entries: NonZeroUsize::new(500).unwrap_or(NonZeroUsize::MIN),
            entry_size: size(10),
            total_size: size(100),
        }
    }
}

impl Limits {
    /// In bytes.
    pub fn entry_bytes(&self) -> u64 {
        mib(self.entry_size)
    }
}

fn mib(size: NonZeroU64) -> u64 {
    size.get().saturating_mul(1 << 20)
}

#[derive(Debug, PartialEq)]
pub struct Entry {
    pub mime: String,
    pub data: Vec<u8>,
}

pub struct History {
    directory: PathBuf,
}

/// While it exists, no other process changes the history.
struct Lock(File);

impl History {
    pub fn open() -> Result<Self, PathError> {
        let directory = paths::state_dir()?.join("chick-clip");
        Ok(Self { directory })
    }

    /// Adds an entry, or moves it to the front if it is already there. Then
    /// removes the oldest ones that are over the limits.
    pub fn add(&self, mime: &str, data: &[u8], limits: &Limits) -> io::Result<()> {
        if mime.len() > LONGEST_MIME || mime.contains('\n') {
            return Err(io::Error::other("it has a strange MIME type"));
        }
        // The other names of plain text mean nothing to people.
        let is_text = mime::is_plain_text(mime) && std::str::from_utf8(data).is_ok();
        let mime = if is_text { mime::PLAIN_TEXT[0] } else { mime };

        let mut lock = self.lock()?;
        let id = lock.next_id(self.numbers()?.last().map_or(0, |&(id, _)| id))?;
        let path = self.path(id);
        match self.find(data)? {
            Some(old) => fs::rename(self.path(old), path)?,
            None => {
                // Being stopped halfway leaves no broken entry.
                let new = self.directory.join("new");
                let mut file = private_file().truncate(true).open(&new)?;
                file.write_all(mime.as_bytes())?;
                file.write_all(b"\n")?;
                file.write_all(data)?;
                fs::rename(new, path)?;
            }
        }
        self.remove_oldest(limits)
    }

    /// Applies limits that may have changed.
    pub fn trim(&self, limits: &Limits) -> io::Result<()> {
        let _lock = self.lock()?;
        self.remove_oldest(limits)
    }

    /// The numbers and descriptions, the newest first.
    pub fn list(&self) -> io::Result<Vec<(u64, String)>> {
        let mut list = Vec::new();
        for (id, size) in self.numbers()?.into_iter().rev() {
            let mut start = Vec::new();
            match File::open(self.path(id)) {
                Ok(file) => file.take(START).read_to_end(&mut start)?,
                // Removed just now.
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if let Some(entry) = parse(start) {
                let size = size.saturating_sub(entry.mime.len() as u64 + 1);
                list.push((id, describe(&entry, size)));
            }
        }
        Ok(list)
    }

    /// `None` if there is no such entry.
    pub fn get(&self, id: u64) -> io::Result<Option<Entry>> {
        match fs::read(self.path(id)) {
            Ok(bytes) => Ok(parse(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `false` if there is no such entry.
    pub fn delete(&self, id: u64) -> io::Result<bool> {
        let _lock = self.lock()?;
        self.remove(id)
    }

    pub fn delete_all(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        for (id, _) in self.numbers()? {
            self.remove(id)?;
        }
        // Left behind if the program was stopped while writing.
        match fs::remove_file(self.directory.join("new")) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn remove(&self, id: u64) -> io::Result<bool> {
        match fs::remove_file(self.path(id)) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn remove_oldest(&self, limits: &Limits) -> io::Result<()> {
        let entries = self.numbers()?;
        for &(id, _) in &entries[..count_over(&entries, limits)] {
            self.remove(id)?;
        }
        Ok(())
    }

    fn path(&self, id: u64) -> PathBuf {
        self.directory.join(id.to_string())
    }

    fn lock(&self) -> io::Result<Lock> {
        let mut builder = DirBuilder::new();
        builder
            .recursive(true)
            .mode(0o700)
            .create(&self.directory)?;
        // Also if someone else created it.
        fs::set_permissions(&self.directory, Permissions::from_mode(0o700))?;
        let file = private_file().open(self.directory.join("last-id"))?;
        file.lock()?;
        Ok(Lock(file))
    }

    /// The numbers and file sizes, the oldest first.
    fn numbers(&self) -> io::Result<Vec<(u64, u64)>> {
        let files = match fs::read_dir(&self.directory) {
            Ok(files) => files,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut numbers = Vec::new();
        for file in files {
            let file = file?;
            let id = file.file_name().to_str().and_then(|name| name.parse().ok());
            if let (Some(id), Ok(metadata)) = (id, file.metadata()) {
                numbers.push((id, metadata.len()));
            }
        }
        numbers.sort_unstable();
        Ok(numbers)
    }

    /// Looks for an entry with the same contents, of any type.
    fn find(&self, data: &[u8]) -> io::Result<Option<u64>> {
        let size = data.len() as u64;
        for (id, file_size) in self.numbers()? {
            let may_fit = file_size > size && file_size <= size + 1 + LONGEST_MIME as u64;
            if may_fit && self.get(id)?.is_some_and(|entry| entry.data == data) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }
}

impl Lock {
    /// Never gives the same number twice, because a menu may still show the
    /// deleted entry that had it.
    fn next_id(&mut self, newest: u64) -> io::Result<u64> {
        let mut text = String::new();
        // If the file is damaged, the existing entries still count.
        let _ = self.0.read_to_string(&mut text);
        let id = text.trim().parse().unwrap_or(0).max(newest) + 1;
        self.0.set_len(0)?;
        io::Seek::rewind(&mut self.0)?;
        writeln!(self.0, "{id}")?;
        Ok(id)
    }
}

/// Only for this user.
fn private_file() -> fs::OpenOptions {
    let mut options = File::options();
    options.read(true).write(true).create(true).mode(0o600);
    options
}

fn parse(mut bytes: Vec<u8>) -> Option<Entry> {
    let end = bytes.iter().position(|&byte| byte == b'\n')?;
    let data = bytes.split_off(end + 1);
    bytes.pop();
    let mime = String::from_utf8(bytes).ok()?;
    Some(Entry { mime, data })
}

/// How many of the oldest entries are over the limits.
fn count_over(entries: &[(u64, u64)], limits: &Limits) -> usize {
    let largest = mib(limits.total_size);
    let mut total = 0u64;
    let fits = entries.iter().rev().take(limits.entries.get());
    let fits = fits.take_while(|&&(_, size)| {
        total = total.saturating_add(size);
        total <= largest
    });
    entries.len() - fits.count()
}

/// One line about an entry, of which only the start is known.
fn describe(entry: &Entry, size: u64) -> String {
    let mut text = String::new();
    if mime::is_text(&entry.mime) {
        text = one_line(&String::from_utf8_lossy(&entry.data));
    }
    if !text.is_empty() {
        return text;
    }
    let mime = entry.mime.split(';').next().unwrap_or_default();
    let mime = one_line(mime);
    let size = match size {
        0..1024 => format!("{size} B"),
        1024..1_048_576 => format!("{} KiB", size / 1024),
        _ => format!("{:.1} MiB", size as f64 / 1_048_576.0),
    };
    match png_size(&entry.data) {
        Some((width, height)) => format!("[{mime}, {width}x{height}, {size}]"),
        None => format!("[{mime}, {size}]"),
    }
}

/// Without control characters, which a terminal could act on.
fn one_line(text: &str) -> String {
    let mut line = String::new();
    let mut length = 0;
    for word in text.split(|c: char| c.is_whitespace() || c.is_control()) {
        if word.is_empty() {
            continue;
        }
        if length > 0 {
            line.push(' ');
            length += 1;
        }
        for character in word.chars() {
            if length >= PREVIEW {
                line.push('…');
                return line;
            }
            line.push(character);
            length += 1;
        }
    }
    line
}

fn png_size(data: &[u8]) -> Option<(u32, u32)> {
    let number = |at: usize| {
        let bytes = data.get(at..at + 4)?;
        Some(u32::from_be_bytes(bytes.try_into().ok()?))
    };
    if mime::guess(data) != "image/png" {
        return None;
    }
    Some((number(16)?, number(20)?))
}

/// Reads the number at the start of a line that `list` printed.
pub fn parse_id(line: &str) -> Result<u64, String> {
    let number = line.split_whitespace().next().unwrap_or_default();
    let id = number.parse();
    id.map_err(|_| format!("expected a line or number from `chick-clip list`, not {line:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Test(History);

    impl Test {
        fn new(name: &str) -> Self {
            let name = format!("chick-clip-history-{name}-{}", std::process::id());
            let directory = std::env::temp_dir().join(name);
            Self(History { directory })
        }

        fn add(&self, text: &str) {
            let limits = Limits::default();
            self.0.add("STRING", text.as_bytes(), &limits).unwrap();
        }

        fn list(&self) -> Vec<(u64, String)> {
            self.0.list().unwrap()
        }

        fn texts(&self) -> Vec<String> {
            self.list().into_iter().map(|(_, text)| text).collect()
        }
    }

    impl Drop for Test {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.directory);
        }
    }

    #[test]
    fn newest_first_without_duplicates() {
        let test = Test::new("order");
        assert!(test.list().is_empty());
        for text in ["one", "two", "three", "one"] {
            test.add(text);
        }
        assert_eq!(test.texts(), ["one", "three", "two"]);
        let (id, _) = test.list()[0];
        let entry = test.0.get(id).unwrap().unwrap();
        assert_eq!(entry.mime, "text/plain;charset=utf-8");
        assert_eq!(entry.data, b"one");
        // The same contents under another type.
        test.0.add("text/html", b"two", &Limits::default()).unwrap();
        assert_eq!(test.texts(), ["two", "one", "three"]);
    }

    #[test]
    fn numbers_are_not_used_again() {
        let test = Test::new("numbers");
        test.add("one");
        let (first, _) = test.list()[0];
        assert!(test.0.delete(first).unwrap());
        assert!(!test.0.delete(first).unwrap());
        test.add("two");
        assert!(test.list()[0].0 > first);
        assert_eq!(test.0.get(first).unwrap(), None);
        fs::write(test.0.directory.join("last-id"), "junk").unwrap();
        test.add("three");
        assert_eq!(test.texts(), ["three", "two"]);
        test.0.delete_all().unwrap();
        assert!(test.list().is_empty());
    }

    #[test]
    fn only_the_user_can_read_it() {
        let test = Test::new("private");
        fs::create_dir(&test.0.directory).unwrap();
        let lax = Permissions::from_mode(0o755);
        fs::set_permissions(&test.0.directory, lax).unwrap();
        test.add("one");
        let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(test.0.directory.clone()), 0o700);
        let files: Vec<_> = fs::read_dir(&test.0.directory).unwrap().collect();
        assert_eq!(files.len(), 2);
        for file in files {
            assert_eq!(mode(file.unwrap().path()), 0o600);
        }
    }

    #[test]
    fn forgets_the_oldest() {
        let limits = Limits {
            entries: NonZeroUsize::new(3).unwrap(),
            total_size: NonZeroU64::new(1).unwrap(),
            ..Limits::default()
        };
        let small = [(1, 5), (2, 5), (3, 5), (4, 5)];
        assert_eq!(count_over(&small, &limits), 1);
        assert_eq!(count_over(&small[1..], &limits), 0);
        let large = [(1, 5), (2, 600_000), (3, 600_000)];
        assert_eq!(count_over(&large, &limits), 2);
        assert_eq!(count_over(&[(1, 2_000_000)], &limits), 1);

        let test = Test::new("limits");
        for text in ["1", "2", "3", "4", "5"] {
            test.add(text);
        }
        test.0.trim(&limits).unwrap();
        assert_eq!(test.texts(), ["5", "4", "3"]);
    }

    #[test]
    fn describes_entries() {
        let describe = |mime: &str, data: &[u8]| {
            let mime = mime.into();
            let data = data.to_vec();
            super::describe(&Entry { mime, data }, 2048)
        };
        assert_eq!(describe("text/plain", b" a\n\tb \x1b[31mc"), "a b [31mc");
        assert_eq!(describe("text/plain", b"\n"), "[text/plain, 2 KiB]");
        let long = describe("text/plain", "é".repeat(300).as_bytes());
        assert_eq!(long, "é".repeat(200) + "…");
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x07\x80\0\0\x04\x38";
        assert_eq!(describe("image/png", png), "[image/png, 1920x1080, 2 KiB]");
        assert_eq!(describe("image/png", b""), "[image/png, 2 KiB]");
    }

    #[test]
    fn reads_lines_of_the_list() {
        assert_eq!(parse_id("12\tsome text"), Ok(12));
        assert_eq!(parse_id("12"), Ok(12));
        for bad in ["", "text", "-1", "../x"] {
            assert!(parse_id(bad).is_err(), "{bad}");
        }
    }
}
