//! Printing what was copied.

use std::error::Error;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;

use crate::client::{Clipboard, Handler, Offer, Selection, State};
use crate::copy::NO_PRIMARY;
use crate::mime;

pub struct Options {
    pub selection: Selection,
    /// As given on the command line.
    pub mime: Option<String>,
    pub list_types: bool,
    /// How long the other program may send nothing.
    pub timeout: Duration,
}

/// The first is `None` if the compositor does not have this selection.
struct Contents {
    wanted: Selection,
    offer: Option<Option<Offer>>,
}

impl Handler for Contents {
    fn selection(&mut self, selection: Selection, offer: Option<Offer>) {
        if selection == self.wanted {
            self.offer = Some(offer);
        }
    }

    fn finished(&mut self) {}
}

pub fn run(options: &Options) -> Result<(), Box<dyn Error>> {
    let mut state = State(Contents {
        wanted: options.selection,
        offer: None,
    });
    let mut clipboard = Clipboard::connect(&mut state)?;
    let offer = match (state.0.offer.take(), options.selection) {
        (Some(offer), _) => offer,
        (None, Selection::Primary) => return Err(NO_PRIMARY.into()),
        (None, Selection::Clipboard) => None,
    };
    let offer = offer.ok_or("nothing is copied")?;
    let mimes = offer.mimes();
    let mut output = io::stdout().lock();
    if options.list_types {
        let list: String = mimes.iter().map(|mime| format!("{mime}\n")).collect();
        return Ok(output.write_all(list.as_bytes())?);
    }

    let chosen = match &options.mime {
        Some(wanted) => mime::select(&mimes, wanted),
        None => mime::best(&mimes),
    };
    let chosen = chosen.ok_or_else(|| {
        let wanted = options.mime.as_deref().unwrap_or("text or image");
        format!("no {wanted} is copied, only {}", mimes.join(", "))
    })?;

    let (input, their_end) = io::pipe()?;
    offer.receive(chosen, &their_end);
    // Otherwise the end of the contents would never come.
    drop(their_end);
    clipboard.roundtrip(&mut state)?;

    let last = transfer(
        File::from(OwnedFd::from(input)),
        &mut output,
        options.timeout,
    )?;
    // Keeps the prompt of the shell on a line of its own.
    if io::stdout().is_terminal() && mime::is_text(chosen) && last.is_some_and(|b| b != b'\n') {
        output.write_all(b"\n")?;
    }
    output.flush()?;
    Ok(())
}

/// Returns the last byte. The time that `output` takes does not count.
fn transfer(
    mut input: File,
    output: &mut impl Write,
    timeout: Duration,
) -> Result<Option<u8>, Box<dyn Error>> {
    let mut buffer = vec![0; 1 << 16];
    let mut last = None;
    loop {
        if !wait_for_input(&input, timeout)? {
            let seconds = timeout.as_secs();
            return Err(format!(
                "the program that holds the clipboard sent nothing for {seconds} s"
            )
            .into());
        }
        match input.read(&mut buffer) {
            Ok(0) => return Ok(last),
            Ok(count) => {
                last = Some(buffer[count - 1]);
                output.write_all(&buffer[..count])?;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// `false` if nothing came in time.
fn wait_for_input(input: &File, timeout: Duration) -> io::Result<bool> {
    let end = Instant::now() + timeout;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let left = Timespec::try_from(left).map_err(io::Error::other)?;
        let mut files = [PollFd::new(input, PollFlags::IN)];
        match poll(&mut files, Some(&left)) {
            Ok(count) => return Ok(count > 0),
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}
