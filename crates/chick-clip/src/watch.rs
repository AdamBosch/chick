//! Records what is copied.

use std::collections::HashMap;
use std::error::Error;
use std::fs::{DirBuilder, File, TryLockError};
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::time::Duration;

use chick_common::paths;
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{
    EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken,
};

use crate::client::{Clipboard, Handler, Offer, Selection, State};
use crate::history::{History, Limits};
use crate::mime;

/// How long a program may send nothing before its contents are ignored.
const PATIENCE: Duration = Duration::from_secs(10);

pub fn run(limits: Limits) -> Result<(), Box<dyn Error>> {
    let _lock = claim()?;
    let history = History::open()?;
    history.trim(&limits)?;

    let mut events = EventLoop::<State<Watcher>>::try_new()?;
    let mut state = State(Watcher {
        handle: events.handle(),
        history,
        limits,
        transfers: HashMap::new(),
        started: 0,
        finished: false,
    });
    Clipboard::connect(&mut state)?.insert(events.handle())?;
    while !state.0.finished {
        let result = events.dispatch(None, &mut state);
        result.map_err(|error| format!("lost the connection to the compositor: {error}"))?;
    }
    Err("the compositor does not share the clipboard any more".into())
}

/// Makes sure that one session is recorded once. The system removes the lock
/// when the program ends, also after a crash.
fn claim() -> Result<File, Box<dyn Error>> {
    let directory = paths::runtime_dir()?;
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700).create(&directory)?;
    let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
    // It may be a path.
    let display = display.to_string_lossy().replace('/', "-");
    let path = directory.join(format!("chick-clip-{display}.lock"));
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err("already watching in this session".into()),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

struct Watcher {
    handle: LoopHandle<'static, State<Watcher>>,
    history: History,
    limits: Limits,
    /// More than one if something is copied while a slow program still sends.
    transfers: HashMap<u64, Transfer>,
    started: u64,
    finished: bool,
}

struct Transfer {
    mime: String,
    data: Vec<u8>,
    /// Whether something came since the last look.
    active: bool,
    input: RegistrationToken,
    timer: RegistrationToken,
}

impl Watcher {
    fn receive(&mut self, offer: &Offer, mime: &str) -> Result<(), Box<dyn Error>> {
        let (input, their_end) = io::pipe()?;
        let input = File::from(OwnedFd::from(input));
        rustix::io::ioctl_fionbio(&input, true)?;
        self.started += 1;
        let id = self.started;

        let source = Generic::new(input, Interest::READ, Mode::Level);
        let input = self.handle.insert_source(source, move |_, input, state| {
            // Reading through a reference needs no `unsafe`.
            let mut input: &File = input;
            Ok(match state.0.read(id, &mut input) {
                true => PostAction::Continue,
                // `end` has removed it.
                false => PostAction::Remove,
            })
        });
        let input = input.map_err(|error| error.error)?;
        let timer = Timer::from_duration(PATIENCE);
        let timer = self.handle.insert_source(timer, move |_, _, state| {
            match state.0.transfers.get_mut(&id) {
                Some(transfer) if transfer.active => transfer.active = false,
                Some(_) => {
                    tracing::warn!("ignoring what was copied: the program does not send it");
                    if let Some(transfer) = state.0.transfers.remove(&id) {
                        state.0.handle.remove(transfer.input);
                    }
                    return TimeoutAction::Drop;
                }
                None => return TimeoutAction::Drop,
            }
            TimeoutAction::ToDuration(PATIENCE)
        });
        let timer = match timer {
            Ok(timer) => timer,
            Err(error) => {
                self.handle.remove(input);
                return Err(error.error.into());
            }
        };
        let transfer = Transfer {
            mime: mime.into(),
            data: Vec::new(),
            active: false,
            input,
            timer,
        };
        self.transfers.insert(id, transfer);
        offer.receive(mime, their_end);
        Ok(())
    }

    /// Reads what has arrived. `false` when finished.
    fn read(&mut self, id: u64, input: &mut impl Read) -> bool {
        let Some(transfer) = self.transfers.get_mut(&id) else {
            return false;
        };
        let mut buffer = [0; 1 << 16];
        let complete = match input.read(&mut buffer) {
            Ok(0) => true,
            Ok(count) => {
                transfer.active = true;
                transfer.data.extend_from_slice(&buffer[..count]);
                if transfer.data.len() as u64 <= self.limits.entry_bytes() {
                    return true;
                }
                tracing::info!("not keeping what was copied: it is too large");
                false
            }
            Err(error) => {
                use io::ErrorKind::{Interrupted, WouldBlock};
                if matches!(error.kind(), Interrupted | WouldBlock) {
                    return true;
                }
                tracing::warn!("cannot read what was copied: {error}");
                false
            }
        };
        if let Some(transfer) = self.transfers.remove(&id) {
            self.handle.remove(transfer.timer);
            if complete {
                self.keep(&transfer);
            }
        }
        false
    }

    fn keep(&self, transfer: &Transfer) {
        let Transfer { mime, data, .. } = transfer;
        // Programs that end while sending also look like this.
        if data.is_empty() {
            return;
        }
        match self.history.add(mime, data, &self.limits) {
            Ok(()) => tracing::debug!("kept {} bytes of {mime}", data.len()),
            Err(error) => tracing::error!("cannot keep what was copied: {error}"),
        }
    }
}

impl Handler for Watcher {
    fn selection(&mut self, selection: Selection, offer: Option<Offer>) {
        let (Selection::Clipboard, Some(offer)) = (selection, offer) else {
            return;
        };
        let mimes = offer.mimes();
        if let Some(mime) = to_keep(&mimes)
            && let Err(error) = self.receive(&offer, mime)
        {
            tracing::error!("cannot receive what was copied: {error}");
        }
    }

    fn finished(&mut self) {
        self.finished = true;
    }
}

/// Which type goes into the history. `None` if the contents do not belong there.
fn to_keep(mimes: &[String]) -> Option<&str> {
    // Whatever its value is. Asking for that could fail, and then it is better
    // to miss an entry than to keep a password.
    let is_hint = |mime: &String| mime.eq_ignore_ascii_case(mime::SECRET_HINT);
    if mimes.iter().any(is_hint) {
        return None;
    }
    mime::best(mimes).filter(|mime| mime::is_text(mime) || mime::is_image(mime))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_text_and_images_but_no_secrets() {
        let keep = |mimes: &[&str]| {
            let mimes: Vec<String> = mimes.iter().map(|&mime| mime.into()).collect();
            to_keep(&mimes).map(String::from)
        };
        assert_eq!(keep(&["TEXT", "text/plain"]).unwrap(), "text/plain");
        assert_eq!(keep(&["text/html", "image/png"]).unwrap(), "image/png");
        assert_eq!(keep(&["application/zip"]), None);
        assert_eq!(keep(&["text/plain", mime::SECRET_HINT]), None);
        assert_eq!(keep(&["X-KDE-PASSWORDMANAGERHINT", "TEXT"]), None);
    }
}
