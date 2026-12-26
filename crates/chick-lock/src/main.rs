//! Screen locker. Replaces: hyprlock, swaylock.
//!
//! Once the session is locked, ending this program for any reason leaves it
//! locked. The only way out is [`pam::Verdict::Accepted`]. So after locking,
//! errors are logged and shown, but never end the program.

mod config;
mod entry;
mod pam;

use std::error::Error;
use std::ffi::{CString, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use chick_common::logging;
use chick_common::password::Password;
use chick_common::theme::{Color, Theme};
use chick_common::timer::WallTimer;
use chick_ui::calloop::channel::{self, Sender};
use chick_ui::calloop::generic::Generic;
use chick_ui::calloop::timer::{TimeoutAction, Timer};
use chick_ui::calloop::{Interest, Mode, PostAction};
use chick_ui::{App, Canvas, Fonts, KeyboardEvent, Output, Rect, SurfaceId, Text, TextStyle, Ui};
use jiff::{Timestamp, ZonedDateTime};
use rustix::process::{DumpableBehavior, set_dumpable_behavior};
use zeroize::Zeroize;

use crate::config::Config;
use crate::entry::{Entry, Status};
use crate::pam::Verdict;

const USAGE: &str = "\
Locks the screen until the user's password is typed.

Usage: chick-lock [--config FILE] [--ready-fd N]

Options:
  -c, --config FILE  Use this instead of ~/.config/chick/chick-lock.toml
      --ready-fd N   Write a newline to this file descriptor once locked
  -h, --help         Show this help
  -V, --version      Show the version

It needs the file /etc/pam.d/chick-lock.";

/// After this long without a key, a half-typed password is forgotten.
const ABANDON_AFTER: Duration = Duration::from_secs(30);

const RADIUS: f32 = 100.0;
const RING_WIDTH: f32 = 6.0;
/// Larger text does not fit in the ring.
const MAX_FONT_SIZE: f32 = 40.0;

struct Locker {
    config: Config,
    theme: Theme,
    fonts: Fonts,
    entry: Entry,
    user: CString,
    verdicts: Sender<Verdict>,
    /// Kept open: `chick-idle` takes its closing as the end of the locker.
    ready: Option<File>,
    clock: Rc<WallTimer>,
    time: String,
    date: String,
    locked: bool,
    /// The password was right, but maybe before the session was locked.
    accepted: bool,
    /// The compositor refused or ended the lock.
    ended: bool,
}

impl Locker {
    /// Shows the current time, and sets the timer for the next minute.
    fn update_clock(&mut self) {
        // Again if the clock is changed in between, but not forever.
        for _ in 0..3 {
            let now = ZonedDateTime::now();
            self.time = config::show(&self.config.time, &now);
            self.date = config::show(&self.config.date, &now);
            let minute = now.timestamp().as_second().div_euclid(60) + 1;
            let set = Timestamp::from_second(minute * 60)
                .map_err(|error| error.to_string())
                .and_then(|next| self.clock.set(next).map_err(|error| error.to_string()));
            match set {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => return tracing::error!("the clock stands still: {error}"),
            }
        }
    }

    /// Checks a password on another thread, so that the screen does not freeze.
    fn check(&mut self, password: Password) {
        let user = self.user.clone();
        let verdicts = self.verdicts.clone();
        let check = move || {
            // There must always be an answer, or no other attempt is possible.
            let verdict = catch_unwind(AssertUnwindSafe(|| pam::check(&user, password)));
            let failed = |_| Verdict::Rejected("The password check failed".into());
            // This only fails if the program is ending.
            let _ = verdicts.send(verdict.unwrap_or_else(failed));
        };
        if let Err(error) = std::thread::Builder::new().spawn(check) {
            tracing::error!("cannot start a thread: {error}");
            self.entry.rejected("The password check failed".into());
        }
    }

    fn verdict(&mut self, ui: &mut Ui<Self>, verdict: Verdict) {
        match verdict {
            Verdict::Accepted => {
                self.accepted = true;
                ui.unlock_session();
            }
            Verdict::Rejected(reason) => {
                tracing::warn!("password rejected: {reason}");
                self.entry.rejected(reason);
                ui.redraw_all();
            }
        }
    }

    /// Forgets the password, or that it was cleared, if no other key follows for a while.
    fn abandon_later(&self, ui: &Ui<Self>) {
        let strokes = self.entry.strokes;
        let timer = Timer::from_duration(ABANDON_AFTER);
        let added = ui.loop_handle().insert_source(timer, move |_, _, state| {
            if state.app.entry.strokes == strokes {
                state.app.entry.abandon();
                state.ui.redraw_all();
            }
            TimeoutAction::Drop
        });
        if let Err(error) = added {
            tracing::error!("cannot set a timer: {error}");
        }
    }

    fn status_look(&self) -> (Color, Option<String>) {
        let colors = &self.theme.colors;
        match self.entry.status() {
            Status::Idle | Status::Typing => (colors.border, None),
            Status::Cleared => (colors.accent, Some("Cleared".into())),
            Status::Checking => (colors.accent, Some("Checking…".into())),
            Status::Rejected(reason) => (colors.urgent, Some(reason.clone())),
        }
    }
}

impl App for Locker {
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        ui.lock_surface(output.id);
    }

    fn locked(&mut self, ui: &mut Ui<Self>) {
        tracing::debug!("locked");
        self.locked = true;
        if let Some(ready) = &mut self.ready
            && let Err(error) = ready.write_all(b"\n")
        {
            tracing::error!("cannot tell that the screen is locked: {error}");
        }
        if self.accepted {
            ui.unlock_session();
        }
    }

    fn lock_ended(&mut self, ui: &mut Ui<Self>) {
        self.ended = true;
        ui.exit();
    }

    // Keys count on every output, so it does not matter which has the focus.
    fn keyboard(&mut self, ui: &mut Ui<Self>, _surface: SurfaceId, event: KeyboardEvent) {
        let repeated = matches!(event, KeyboardEvent::Repeat(_));
        match event {
            KeyboardEvent::Press(mut key) | KeyboardEvent::Repeat(mut key) => {
                let strokes = self.entry.strokes;
                let password = self.entry.key(&key, repeated);
                key.text.zeroize();
                if self.entry.strokes != strokes {
                    self.abandon_later(ui);
                }
                if let Some(password) = password {
                    self.check(password);
                }
            }
            KeyboardEvent::Release(mut key) => return key.text.zeroize(),
            KeyboardEvent::Modifiers { modifiers, .. } => {
                if self.entry.caps_lock == modifiers.caps_lock {
                    return;
                }
                self.entry.caps_lock = modifiers.caps_lock;
            }
            KeyboardEvent::Enter | KeyboardEvent::Leave => return,
        }
        ui.redraw_all();
    }

    fn draw(&mut self, _surface: SurfaceId, canvas: &mut Canvas) {
        let (width, height) = canvas.size();
        // Opaque, whatever the config says: the session must not shine through.
        let background = Color {
            a: 255,
            ..self.config.color.unwrap_or(self.theme.colors.background)
        };
        canvas.rect(Rect::new(0.0, 0.0, width, height), background);

        // Typing the password works without seeing it. If a panic here ended the
        // program, nothing could unlock any more.
        if catch_unwind(AssertUnwindSafe(|| self.draw_entry(canvas))).is_err() {
            tracing::error!("cannot draw the password entry");
        }
    }
}

impl Locker {
    fn draw_entry(&mut self, canvas: &mut Canvas) {
        let colors = &self.theme.colors;
        let (width, height) = canvas.size();
        let (x, y) = (width / 2.0, height / 2.0);

        let (ring_color, message) = self.status_look();
        let circle = centred(x, y, RADIUS);
        canvas.rounded_rect(circle, RADIUS, colors.surface);
        canvas.border(circle, RADIUS, RING_WIDTH, ring_color);
        if *self.entry.status() == Status::Typing {
            // The golden angle, so that no two keys in a row look the same.
            let angle = (self.entry.strokes % 1000) as f32 * 2.399_963;
            let distance = RADIUS - RING_WIDTH / 2.0;
            let mark = centred(
                x + distance * angle.cos(),
                y + distance * angle.sin(),
                RING_WIDTH * 1.5,
            );
            let color = if self.entry.last_was_deletion {
                colors.urgent
            } else {
                colors.accent
            };
            canvas.rounded_rect(mark, mark.width / 2.0, color);
        }

        let size = self.theme.font.size;
        let inside = Some(1.7 * RADIUS);
        let time = self.fonts.layout(
            &self.time,
            &TextStyle {
                size: Some(size * 3.0),
                max_width: inside,
                ..TextStyle::default()
            },
        );
        let date = self.fonts.layout(
            &self.date,
            &TextStyle {
                max_width: inside,
                ..TextStyle::default()
            },
        );
        let top = y - (time.height() + date.height()) / 2.0;
        let mut centre = |text: &Text, y, color| {
            canvas.text(&mut self.fonts, text, x - text.width() / 2.0, y, color);
        };
        centre(&time, top, colors.text);
        centre(&date, top + time.height(), colors.muted);

        let below = TextStyle {
            max_width: Some((width - 40.0).min(600.0)),
            max_lines: 3,
            ..TextStyle::default()
        };
        let caps_lock = self.entry.caps_lock.then(|| "Caps Lock is on".to_owned());
        let mut line = y + RADIUS + 2.0 * size;
        for (text, color) in [(message, ring_color), (caps_lock, colors.text)] {
            if let Some(text) = text {
                let text = self.fonts.layout(&text, &below);
                let left = x - text.width() / 2.0;
                canvas.text(&mut self.fonts, &text, left, line, color);
                line += text.height() + size / 2.0;
            }
        }
    }
}

/// The square around a circle.
fn centred(x: f32, y: f32, radius: f32) -> Rect {
    Rect::new(x - radius, y - radius, 2.0 * radius, 2.0 * radius)
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Run {
        config: Option<PathBuf>,
        ready_fd: Option<u32>,
    },
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut config = None;
    let mut ready_fd = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-c" | "--config") => {
                config = Some(args.next().ok_or("--config needs a file")?.into());
            }
            Some("--ready-fd") => {
                let number = args.next().and_then(|n| n.to_str()?.parse().ok());
                ready_fd = Some(number.ok_or("--ready-fd needs a number")?);
            }
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-V" | "--version") => return Ok(Command::Version),
            _ => return Err(format!("unknown argument {arg:?}, see --help")),
        }
    }
    Ok(Command::Run { config, ready_fd })
}

/// Opens a file descriptor inherited from the program that started this one.
fn open_ready(fd: u32) -> io::Result<File> {
    // Through `/proc`, because taking over a number would need `unsafe`.
    File::options()
        .write(true)
        // Opening a named pipe that nobody reads would wait forever.
        .custom_flags(libc::O_NONBLOCK)
        .open(format!("/proc/self/fd/{fd}"))
}

fn or_default<T: Default, E: std::fmt::Display>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|error| {
        tracing::error!("using the defaults: {error}");
        T::default()
    })
}

fn run(config: Option<PathBuf>, ready_fd: Option<u32>) -> Result<(), Box<dyn Error>> {
    // Everything that can fail comes before locking.
    // A mistake in a config file is no reason to leave the screen open.
    let config: Config = or_default(match config {
        Some(path) => chick_common::config::load_file(&path),
        None => chick_common::config::load("chick-lock"),
    });
    let mut theme: Theme = or_default(Theme::load());
    theme.font.size = theme.font.size.min(MAX_FONT_SIZE);
    // Not a reason to stay unlocked either: nobody hears of it, but it locks.
    let ready = ready_fd.and_then(|fd| {
        open_ready(fd)
            .inspect_err(|error| tracing::error!("cannot use file descriptor {fd}: {error}"))
            .ok()
    });
    // No core dumps, and no reading of the memory by the user's other programs.
    // After this, `/proc/self/fd` cannot be used any more.
    set_dumpable_behavior(DumpableBehavior::NotDumpable)?;

    if !pam::is_configured() {
        let service = pam::SERVICE;
        return Err(format!(
            "not locking, because no password would unlock: /etc/pam.d/{service} is missing. \
             Install it from crates/chick-lock/pam.d/{service}"
        )
        .into());
    }
    let user = pam::user_name().map_err(|error| format!("cannot find your user name: {error}"))?;
    let fonts = Fonts::new(&theme.font);

    let locker = chick_ui::run(|ui: &mut Ui<Locker>| {
        let (verdicts, receiver) = channel::channel();
        ui.loop_handle()
            .insert_source(receiver, |event, _, state| {
                if let channel::Event::Msg(verdict) = event {
                    state.app.verdict(&mut state.ui, verdict);
                }
            })
            .map_err(|error| error.error)?;

        let clock = Rc::new(WallTimer::new()?);
        let source = Generic::new(clock.clone(), Interest::READ, Mode::Level);
        ui.loop_handle()
            .insert_source(source, |_, clock, state| {
                if let Err(error) = clock.clear() {
                    // Not returned, because that would end the program.
                    tracing::error!("the clock stands still: {error}");
                    return Ok(PostAction::Remove);
                }
                state.app.update_clock();
                state.ui.redraw_all();
                Ok(PostAction::Continue)
            })
            .map_err(|error| error.error)?;

        let mut locker = Locker {
            entry: Entry::new(config.allow_empty_password),
            config,
            theme,
            fonts,
            user,
            verdicts,
            ready,
            clock,
            time: String::new(),
            date: String::new(),
            locked: false,
            accepted: false,
            ended: false,
        };
        locker.update_clock();
        ui.lock_session();
        Ok::<_, Box<dyn Error>>(locker)
    })?;

    match (locker.ended, locker.locked) {
        (false, _) => Ok(()),
        (true, false) => Err("the compositor refused. Is the screen locked already?".into()),
        (true, true) => Err("the compositor ended the lock".into()),
    }
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run { config, ready_fd }) => {
            logging::init();
            run(config, ready_fd)
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Command::Version) => {
            println!("chick-lock {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chick-lock: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(Into::into))
    }

    #[test]
    fn reads_the_command_line() {
        let run = |config: Option<&str>, ready_fd| Command::Run {
            config: config.map(Into::into),
            ready_fd,
        };
        assert_eq!(parse(&[]), Ok(run(None, None)));
        assert_eq!(parse(&["--ready-fd", "5"]), Ok(run(None, Some(5))));
        assert_eq!(parse(&["-c", "a"]), Ok(run(Some("a"), None)));
        assert_eq!(parse(&["-h"]), Ok(Command::Help));
        // What `--ready-fd $READY_FD` becomes without the variable.
        for bad in [&["--ready-fd"][..], &["--ready-fd", "-1"], &["-f"]] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_missing_reader_does_not_block() {
        let (reader, writer) = io::pipe().unwrap();
        let fd = writer.as_raw_fd() as u32;
        open_ready(fd).unwrap().write_all(b"\n").unwrap();
        drop(reader);
        // Whether this opens differs between kinds of pipes. Writing fails.
        assert!(
            open_ready(fd)
                .and_then(|mut file| file.write_all(b"\n"))
                .is_err()
        );
        assert!(open_ready(u32::MAX).is_err());
    }
}
