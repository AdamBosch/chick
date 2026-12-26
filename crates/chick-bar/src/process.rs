//! Runs the commands of the user.

use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

/// In bytes. More is cut off.
const LONGEST_OUTPUT: u64 = 64 * 1024;

fn shell(command: &str) -> Command {
    let mut shell = Command::new("sh");
    shell
        .args(["-c", command])
        .stdin(Stdio::null())
        // Ctrl+C in the terminal of this program does not reach it.
        .process_group(0);
    shell
}

/// Runs a command in the background, for a click. An empty one does nothing.
pub fn run(command: &str) {
    run_then(command, || {});
}

/// Like [`run`]. `then` is called on another thread when it has ended.
pub fn run_then(command: &str, then: impl FnOnce() + Send + 'static) {
    if command.is_empty() {
        return;
    }
    let started = shell(command).stdout(Stdio::null()).spawn();
    let result = started.and_then(|mut child| {
        let wait = move || {
            let _ = child.wait();
            then();
        };
        std::thread::Builder::new().spawn(wait)
    });
    if let Err(error) = result {
        tracing::error!("cannot run {command:?}: {error}");
    }
}

/// How the output of a [`Script`] is split up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// Every line as soon as it is there.
    Lines,
    /// Everything once it ends.
    Whole,
}

pub enum Event {
    Output(String),
    /// It is gone. Tells whether it succeeded.
    Ended(bool),
}

/// A running command, with all it has started. Dropping it ends them.
pub struct Script(Arc<Mutex<Child>>);

impl Script {
    /// `report` is called on another thread, and says whether to go on.
    pub fn start(
        command: &str,
        split: Split,
        report: impl Fn(Event) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        let mut child = shell(command).stdout(Stdio::piped()).spawn()?;
        let output = child.stdout.take();
        let id = Pid::from_child(&child);
        let script = Self(Arc::new(Mutex::new(child)));
        let child = script.0.clone();
        let read = move || {
            if let Some(output) = output {
                read(output, split, &report);
            }
            // Waits without reaping it, so that its ID stays taken until the
            // lock is held. Otherwise `drop` could hit another process.
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            while let Err(Errno::INTR) = waitid(WaitId::Pid(id), options) {}
            let status = lock(&child).wait();
            report(Event::Ended(status.is_ok_and(|status| status.success())));
        };
        std::thread::Builder::new()
            .name("script".into())
            .spawn(read)?;
        Ok(script)
    }
}

fn lock(child: &Mutex<Child>) -> MutexGuard<'_, Child> {
    child.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Script {
    fn drop(&mut self) {
        let mut child = lock(&self.0);
        if let Ok(None) = child.try_wait() {
            let _ = kill_process_group(Pid::from_child(&child), Signal::TERM);
        }
    }
}

/// Until the end of the output, or until `report` has enough.
fn read(output: ChildStdout, split: Split, report: &impl Fn(Event) -> bool) {
    let mut output = BufReader::new(output);
    loop {
        let mut bytes = Vec::new();
        let mut part = output.by_ref().take(LONGEST_OUTPUT);
        let read = match split {
            Split::Lines => part.read_until(b'\n', &mut bytes),
            Split::Whole => part.read_to_end(&mut bytes),
        };
        if !matches!(read, Ok(1..)) {
            return;
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        // Closing the pipe tells the command to stop.
        if !report(Event::Output(text)) || split == Split::Whole {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    fn start(command: &str, split: Split) -> (Script, Receiver<Event>) {
        let (sender, events) = channel();
        let report = move |event| sender.send(event).is_ok();
        (Script::start(command, split, report).unwrap(), events)
    }

    fn next(events: &Receiver<Event>) -> Result<String, bool> {
        match events.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Output(text) => Ok(text),
            Event::Ended(success) => Err(success),
        }
    }

    #[test]
    fn reads_lines_and_everything() {
        let (_script, events) = start("printf 'a\\nb'; exit 3", Split::Lines);
        assert_eq!(next(&events), Ok("a\n".into()));
        assert_eq!(next(&events), Ok("b".into()));
        assert_eq!(next(&events), Err(false));
        let (_script, events) = start("printf 'a\\nb'", Split::Whole);
        assert_eq!(next(&events), Ok("a\nb".into()));
        assert_eq!(next(&events), Err(true));
    }

    #[test]
    fn dropping_it_ends_all_of_it() {
        let (script, events) = start("sleep 60 | sleep 60; echo done", Split::Lines);
        drop(script);
        assert_eq!(next(&events), Err(false));
    }
}
