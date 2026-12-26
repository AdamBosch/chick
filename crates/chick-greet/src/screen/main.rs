//! The login screen. Replaces: SDDM.
//!
//! It has no rights of its own. It sends what was typed to `chick-greetd`, which starts
//! it and ends it.

mod form;
mod view;

use std::error::Error;
use std::os::fd::AsFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use chick_common::theme::Theme;
use chick_common::timer::WallTimer;
use chick_common::{desktop, logging};
use chick_greet::SOCKET_VARIABLE;
use chick_greet::message::{Channel, ToDaemon, ToScreen};
use chick_greet::sessions;
use chick_greet::wait::wait_for;
use chick_ui::calloop::generic::Generic;
use chick_ui::calloop::timer::{TimeoutAction, Timer};
use chick_ui::calloop::{Interest, Mode, PostAction};
use chick_ui::{
    Anchor, App, BTN_LEFT, Canvas, Fonts, KeyboardEvent, KeyboardInteractivity, Layer,
    LayerOptions, Output, PointerEvent, PointerKind, SurfaceId, Ui,
};
use jiff::{Timestamp, ZonedDateTime};
use rustix::process::{DumpableBehavior, set_dumpable_behavior};
use zeroize::Zeroize;

use crate::form::{Form, Request, Status, only_person};
use crate::view::{Hit, Places, View};

const USAGE: &str = "\
The login screen. Only chick-greetd can start it.

Its look comes from /etc/chick/theme.toml. To try it without logging in, see
crates/chick-greet/README.md.";

/// After this long without a key, a half-typed password is forgotten.
const ABANDON_AFTER: Duration = Duration::from_secs(30);
/// Larger text does not fit.
const MAX_FONT_SIZE: f32 = 32.0;
const ANSWER_WITHIN: Duration = Duration::from_secs(10);

struct Greeter {
    theme: Theme,
    fonts: Fonts,
    form: Form,
    daemon: Rc<Channel>,
    clock: Rc<WallTimer>,
    time: String,
    date: String,
}

impl Greeter {
    /// Shows the current time, and sets the timer for the next minute.
    fn update_clock(&mut self) {
        // Again if the clock is changed in between, but not forever.
        for _ in 0..3 {
            let now = ZonedDateTime::now();
            self.time = now.strftime("%H:%M").to_string();
            self.date = now.strftime("%A, %-d %B").to_string();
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

    fn request(&mut self, ui: &mut Ui<Self>, request: Request) {
        let message = match request {
            Request::Login(login) => ToDaemon::Login(login),
            Request::PowerOff => ToDaemon::PowerOff,
            Request::Reboot => ToDaemon::Reboot,
        };
        if let Err(error) = self.daemon.send(&message) {
            tracing::error!("lost the daemon: {error}");
            // It starts a new one.
            ui.exit();
        }
    }

    fn hear(&mut self, ui: &mut Ui<Self>) {
        match self.daemon.receive() {
            Ok(None | Some(ToScreen::Welcome { .. })) => return,
            Ok(Some(ToScreen::Refused(reason))) => self.form.refused(reason),
            Ok(Some(ToScreen::Accepted)) => self.form.status = Status::Busy("Welcome"),
            Err(error) => {
                tracing::error!("lost the daemon: {error}");
                ui.exit();
            }
        }
        ui.redraw_all();
    }

    /// Forgets the password if no other key follows for a while.
    fn abandon_later(&self, ui: &Ui<Self>) {
        let strokes = self.form.strokes;
        let timer = Timer::from_duration(ABANDON_AFTER);
        let added = ui.loop_handle().insert_source(timer, move |_, _, state| {
            if state.app.form.strokes == strokes {
                state.app.form.abandon();
                state.ui.redraw_all();
            }
            TimeoutAction::Drop
        });
        if let Err(error) = added {
            tracing::error!("cannot set a timer: {error}");
        }
    }
}

impl App for Greeter {
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        ui.layer_surface(LayerOptions {
            output: Some(output.id),
            layer: Layer::Overlay,
            anchor: Anchor::all(),
            size: (0, 0),
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::Exclusive,
            ..LayerOptions::new("chick-greet")
        });
    }

    // Keys count on every output, so it does not matter which has the focus.
    fn keyboard(&mut self, ui: &mut Ui<Self>, _surface: SurfaceId, event: KeyboardEvent) {
        let repeated = matches!(event, KeyboardEvent::Repeat(_));
        match event {
            KeyboardEvent::Press(mut key) | KeyboardEvent::Repeat(mut key) => {
                let request = self.form.key(&key, repeated);
                key.text.zeroize();
                if self.form.password_length() > 0 {
                    self.abandon_later(ui);
                }
                if let Some(request) = request {
                    self.request(ui, request);
                }
            }
            KeyboardEvent::Release(mut key) => return key.text.zeroize(),
            KeyboardEvent::Modifiers { modifiers, layout } => {
                let form = &mut self.form;
                if (form.caps_lock, form.layout) == (modifiers.caps_lock, layout) {
                    return;
                }
                (form.caps_lock, form.layout) = (modifiers.caps_lock, layout);
            }
            KeyboardEvent::Enter | KeyboardEvent::Leave => return,
        }
        ui.redraw_all();
    }

    fn pointer(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: PointerEvent) {
        if event.kind != PointerKind::Press(BTN_LEFT) {
            return;
        }
        let Some((width, height)) = ui.surface_size(surface) else {
            return;
        };
        let places = Places::new((width as f32, height as f32), self.theme.font.size);
        let request = match places.hit(event.position) {
            Some(Hit::Field(field)) => self.form.click(field),
            Some(Hit::PreviousSession) => {
                self.form.choose(false);
                None
            }
            Some(Hit::NextSession) => {
                self.form.choose(true);
                None
            }
            None => return,
        };
        if let Some(request) = request {
            self.request(ui, request);
        }
        ui.redraw_all();
    }

    fn draw(&mut self, _surface: SurfaceId, canvas: &mut Canvas) {
        let mut view = View {
            canvas,
            fonts: &mut self.fonts,
            theme: &self.theme,
            form: &self.form,
        };
        // Typing works without seeing it, so a mistake there is no reason to end.
        if catch_unwind(AssertUnwindSafe(|| view.draw(&self.time, &self.date))).is_err() {
            tracing::error!("cannot draw the login screen");
        }
    }
}

/// Connects to the daemon and asks what is known from the last login.
fn connect() -> Result<(Channel, ToScreen), Box<dyn Error>> {
    let socket = std::env::var_os(SOCKET_VARIABLE)
        .ok_or("only chick-greetd can start the login screen, see --help")?;
    let daemon = Channel::connect(&PathBuf::from(socket))
        .map_err(|error| format!("cannot connect to chick-greetd: {error}"))?;
    daemon.send(&ToDaemon::Hello)?;
    if !wait_for(daemon.as_fd(), Some(ANSWER_WITHIN))? {
        return Err("chick-greetd does not answer".into());
    }
    let welcome = daemon.receive()?.ok_or("chick-greetd does not answer")?;
    Ok((daemon, welcome))
}

fn find_sessions() -> Vec<sessions::Session> {
    let text = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(text);
    let programs = std::env::var_os("PATH").unwrap_or_default();
    let programs: Vec<PathBuf> = std::env::split_paths(&programs).collect();
    let directories = sessions::DIRECTORIES.map(PathBuf::from);
    let locales = desktop::locales(&locale.unwrap_or_default());
    sessions::find(&directories, &programs, &locales)
}

fn run() -> Result<(), Box<dyn Error>> {
    // No core dumps, and no reading of the memory by other programs.
    set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    let (daemon, welcome) = connect()?;
    let mut form = Form::new(find_sessions());
    if let ToScreen::Welcome {
        user,
        session,
        notice,
    } = welcome
    {
        let user = match user.is_empty() {
            // The first time, there is no last login.
            true => std::fs::read_to_string("/etc/passwd")
                .ok()
                .and_then(|accounts| only_person(&accounts))
                .unwrap_or_default(),
            false => user,
        };
        form.welcome(user, &session, notice);
    }
    // A mistake in the file must not keep people from logging in.
    let mut theme = Theme::load().unwrap_or_else(|error| {
        tracing::error!("using the built-in theme: {error}");
        Theme::default()
    });
    theme.font.size = theme.font.size.min(MAX_FONT_SIZE);
    // Nothing is behind it that could shine through.
    theme.colors.background.a = 255;
    let fonts = Fonts::new(&theme.font);

    let daemon = Rc::new(daemon);
    chick_ui::run(|ui: &mut Ui<Greeter>| {
        let source = Generic::new(daemon.clone(), Interest::READ, Mode::Level);
        ui.loop_handle()
            .insert_source(source, |_, _, state| {
                state.app.hear(&mut state.ui);
                Ok(PostAction::Continue)
            })
            .map_err(|error| error.error)?;

        let clock = Rc::new(WallTimer::new()?);
        let source = Generic::new(clock.clone(), Interest::READ, Mode::Level);
        ui.loop_handle()
            .insert_source(source, |_, clock, state| {
                if let Err(error) = clock.clear() {
                    tracing::error!("the clock stands still: {error}");
                    return Ok(PostAction::Remove);
                }
                state.app.update_clock();
                state.ui.redraw_all();
                Ok(PostAction::Continue)
            })
            .map_err(|error| error.error)?;

        let mut greeter = Greeter {
            theme,
            fonts,
            form,
            daemon,
            clock,
            time: String::new(),
            date: String::new(),
        };
        greeter.update_clock();
        Ok::<_, Box<dyn Error>>(greeter)
    })?;
    Ok(())
}

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let result = match arguments.first().and_then(|argument| argument.to_str()) {
        None if arguments.is_empty() => {
            logging::init();
            run()
        }
        Some("-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("chick-greet {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => Err("it takes no arguments, see --help".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chick-greet: {error}");
            ExitCode::FAILURE
        }
    }
}
