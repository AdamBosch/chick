//! Offering contents to other programs, until something else is copied.

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use rustix::fs::{MemfdFlags, memfd_create};
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{
    EventLoop, Interest, LoopHandle, Mode, PostAction,
};

use crate::client::{Clipboard, Handler, Offer, Selection, State};
use crate::mime;

/// The hidden command that [`in_background`] starts.
pub const SERVE: &str = "__serve";
const READY: &str = "ready";

/// After being replaced, a program that is still pasting may pause this long.
const PATIENCE: Duration = Duration::from_secs(10);

/// Contents to copy. They stay in memory, never on a disk.
pub struct Contents {
    pub data: File,
    pub mimes: Vec<String>,
    pub selection: Selection,
}

/// Creates a file in memory with everything from `input`.
pub fn in_memory(mut input: impl Read) -> io::Result<File> {
    let mut file = File::from(memfd_create("chick-clip", MemfdFlags::CLOEXEC)?);
    io::copy(&mut input, &mut file)?;
    Ok(file)
}

/// Reads as much as fits in the buffer, from the position `offset`.
pub fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut length = 0;
    while length < buffer.len() {
        match file.read_at(&mut buffer[length..], offset + length as u64) {
            Ok(0) => break,
            Ok(count) => length += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(length)
}

/// Serves the contents from another process. Returns once they can be pasted.
///
/// Starting the program again needs no `unsafe`, which a `fork` would.
/// `false` if that process failed, and has said why.
#[allow(clippy::zombie_processes, reason = "it outlives this process")]
pub fn in_background(contents: Contents) -> Result<bool, Box<dyn Error>> {
    let mut arguments: Vec<OsString> = vec![SERVE.into()];
    if contents.selection == Selection::Primary {
        arguments.push("--primary".into());
    }
    arguments.push("--".into());
    arguments.extend(contents.mimes.into_iter().map(OsString::from));

    let mut child = Command::new(std::env::current_exe()?)
        .args(arguments)
        .stdin(contents.data)
        .stdout(Stdio::piped())
        .spawn()?;
    let mut answer = String::new();
    if let Some(mut output) = child.stdout.take() {
        output.read_to_string(&mut answer)?;
    }
    if answer == READY {
        return Ok(true);
    }
    child.wait()?;
    Ok(false)
}

/// The other end of [`in_background`].
pub fn serve_for_parent(mimes: Vec<String>, selection: Selection) -> Result<(), Box<dyn Error>> {
    let data = rustix::stdio::stdin().try_clone_to_owned()?.into();
    // Closing the terminal must not end this process. It fails if there is
    // nothing to leave.
    let _ = rustix::process::setsid();
    let contents = Contents {
        data,
        mimes,
        selection,
    };
    serve(contents, || {
        io::stdout().write_all(READY.as_bytes())?;
        io::stdout().flush()?;
        // Whoever reads the output of the first process must see its end.
        let null = File::options().read(true).write(true).open("/dev/null")?;
        rustix::stdio::dup2_stdout(&null)?;
        rustix::stdio::dup2_stderr(&null)?;
        // Do not keep a disk from being unmounted.
        std::env::set_current_dir("/")
    })
}

/// Serves the contents until they are replaced. `ready` is called when they can
/// be pasted.
pub fn serve(
    contents: Contents,
    ready: impl FnOnce() -> io::Result<()>,
) -> Result<(), Box<dyn Error>> {
    let mut events = EventLoop::<State<Server>>::try_new()?;
    let mut state = State(Server {
        handle: events.handle(),
        length: contents.data.metadata()?.len(),
        data: contents.data,
        has_primary: false,
        replaced: false,
        given_up: false,
        transfers: 0,
        written: 0,
    });
    let mut clipboard = Clipboard::connect(&mut state)?;
    if contents.selection == Selection::Primary && !state.0.has_primary {
        return Err(NO_PRIMARY.into());
    }
    clipboard.offer(contents.selection, &contents.mimes);
    clipboard.roundtrip(&mut state)?;
    ready()?;

    clipboard.insert(events.handle())?;
    while !state.0.is_done() {
        events.dispatch(None, &mut state)?;
    }
    Ok(())
}

pub const NO_PRIMARY: &str = "the compositor has no primary selection";

pub fn clear(selection: Selection) -> Result<(), Box<dyn Error>> {
    struct Nothing;
    impl Handler for Nothing {
        fn selection(&mut self, _: Selection, _: Option<Offer>) {}
        fn finished(&mut self) {}
    }
    let mut state = State(Nothing);
    let mut clipboard = Clipboard::connect(&mut state)?;
    clipboard.clear(selection);
    clipboard.roundtrip(&mut state)
}

struct Server {
    handle: LoopHandle<'static, State<Server>>,
    data: File,
    length: u64,
    has_primary: bool,
    replaced: bool,
    /// Whether the programs that are still pasting have stopped reading.
    given_up: bool,
    /// How many programs are pasting.
    transfers: usize,
    /// Bytes written to all of them.
    written: u64,
}

impl Server {
    fn is_done(&self) -> bool {
        self.replaced && (self.transfers == 0 || self.given_up)
    }

    /// Writes the next part. `false` when finished.
    fn write_part(&mut self, to: &OwnedFd, offset: &mut u64) -> io::Result<bool> {
        let mut buffer = [0; 1 << 16];
        let count = read_at(&self.data, &mut buffer, *offset)?;
        if count > 0 {
            match rustix::io::write(to, &buffer[..count]) {
                Ok(count) => {
                    *offset += count as u64;
                    self.written += count as u64;
                }
                Err(error) if is_temporary(error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(*offset < self.length)
    }

    /// Writes when the other program is ready to read, so that a slow one holds
    /// up nobody.
    fn start_transfer(&mut self, to: OwnedFd) -> Result<(), Box<dyn Error>> {
        rustix::io::ioctl_fionbio(&to, true)?;
        let file = to.try_clone()?;
        let mut offset = 0;
        let source = Generic::new(to, Interest::WRITE, Mode::Level);
        let inserted = self.handle.insert_source(source, move |_, to, state| {
            let server = &mut state.0;
            match server.write_part(to, &mut offset) {
                Ok(true) => return Ok(PostAction::Continue),
                Ok(false) => {}
                // Also when the other program has seen enough.
                Err(error) => tracing::debug!("a transfer stopped: {error}"),
            }
            server.transfers -= 1;
            Ok(PostAction::Remove)
        });
        if inserted.is_ok() {
            self.transfers += 1;
            return Ok(());
        }
        // A plain file cannot be waited for, but it does not block either.
        let mut offset = 0;
        while self.write_part(&file, &mut offset)? {}
        Ok(())
    }
}

fn is_temporary(error: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    matches!(error, Errno::AGAIN | Errno::INTR)
}

impl Handler for Server {
    fn selection(&mut self, selection: Selection, _: Option<Offer>) {
        self.has_primary |= selection == Selection::Primary;
    }

    fn send(&mut self, mime: String, to: OwnedFd) {
        if mime == mime::SECRET_HINT {
            // Fits in any pipe.
            let _ = rustix::io::write(&to, b"secret");
        } else if let Err(error) = self.start_transfer(to) {
            tracing::debug!("cannot send the contents: {error}");
        }
    }

    fn cancelled(&mut self) {
        self.replaced = true;
        if self.transfers == 0 {
            return;
        }
        let mut before = self.written;
        let timer = Timer::from_duration(PATIENCE);
        let inserted = self.handle.insert_source(timer, move |_, _, state| {
            state.0.given_up = state.0.written == before;
            before = state.0.written;
            TimeoutAction::ToDuration(PATIENCE)
        });
        self.given_up = inserted.is_err();
    }

    fn finished(&mut self) {
        self.cancelled();
    }
}

/// Joins words from the command line, as `echo` does.
pub fn join(words: &[OsString]) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let words: Vec<&[u8]> = words
        .iter()
        .map(OsString::as_os_str)
        .map(OsStr::as_bytes)
        .collect();
    words.join(&b' ')
}
