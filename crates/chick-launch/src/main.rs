//! Application launcher and menu. Replaces: fuzzel, wofi, rofi.

mod activation;
mod config;
mod desktop;
mod history;
mod icons;
mod input;
mod instance;
mod launch;
mod lines;
mod matching;
mod menu;
mod view;

use std::collections::HashMap;
use std::error::Error;
use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

use chick_common::config::load_file;
use chick_common::theme::Theme;
use chick_common::{logging, paths};
use chick_ui::calloop::channel::{Event, channel};
use chick_ui::icon::Loader;
use chick_ui::{
    Anchor, App, BTN_LEFT, Canvas, Fonts, Key, KeyboardEvent, KeyboardInteractivity, Keysym, Layer,
    LayerOptions, PointerEvent, PointerKind, Scroll, SurfaceId, TextStyle, Ui,
};

use crate::activation::Activation;
use crate::config::Config;
use crate::desktop::Environment;
use crate::history::History;
use crate::icons::Icons;
use crate::lines::Line;
use crate::menu::{Item, Menu};
use crate::view::{Frame, View};

const USAGE: &str = "\
Finds and starts applications, or lets the user choose from a list.

Usage: chick-launch [OPTIONS]
       chick-launch --dmenu [OPTIONS]

If a launcher is already open, it is closed instead.

Options:
  -d, --dmenu        Choose from the lines of the standard input, and print one
  -p, --prompt TEXT  Show this before the input
  -l, --lines N      How many entries to show at once
  -w, --width N      In logical pixels
  -c, --config FILE  Use this instead of ~/.config/chick/chick-launch.toml
  -h, --help         Show this help
  -V, --version      Show the version

With --dmenu:
      --index        Print the position of the line, from 0, instead of the line
      --only-match   Do not accept text that is not in the list

With --dmenu it ends with 1 if nothing was chosen, and with 2 after an error.";

struct Launcher {
    surface: Option<SurfaceId>,
    fonts: Fonts,
    view: View,
    menu: Menu,
    /// `None` if the user does not want any.
    icons: Option<Icons>,
    source: Source,
    /// About something that went wrong.
    message: Option<String>,
    /// An application was chosen, and its activation token is on the way.
    starting: bool,
    /// Enter was pressed, but nothing fits yet and more lines may follow.
    /// Chooses at the end of the input, unless the user does something else.
    waiting: bool,
    pointer: Option<(f64, f64)>,
    /// Lines that were scrolled, but not a whole one yet.
    scrolled: f64,
    /// What was chosen in `--dmenu` mode.
    answer: Option<Answer>,
}

/// Where the entries come from.
enum Source {
    /// In the order of the menu.
    Apps(Apps),
    Lines(Lines),
}

struct Apps {
    apps: Vec<desktop::App>,
    environment: Environment,
    terminal: Vec<String>,
    /// `None` if there is no place for it.
    history: Option<History>,
    /// Without it, applications may not get the focus.
    activation: Option<Activation>,
}

#[derive(Default)]
struct Lines {
    /// By their position, those that are not valid text. Their titles are
    /// not quite what came in.
    raw: HashMap<usize, Vec<u8>>,
    only_match: bool,
    /// More may follow.
    loading: bool,
    /// At least one line has an icon.
    icons: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Answer {
    /// The position in the input, and the line.
    Line(usize, Vec<u8>),
    Typed(String),
}

/// What the user did to choose something.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cause {
    Key,
    Click,
}

impl Launcher {
    fn redraw(&self, ui: &mut Ui<Self>) {
        if let Some(surface) = self.surface {
            ui.redraw(surface);
        }
    }

    /// Ends the program without a choice.
    fn cancel(&mut self, ui: &mut Ui<Self>) {
        // The end of the input may still be handled after this.
        self.waiting = false;
        ui.exit();
    }

    /// The input was edited.
    fn edited(&mut self) {
        self.menu.update();
        self.message = None;
    }

    fn key(&mut self, ui: &mut Ui<Self>, key: &Key, repeated: bool) {
        let ctrl = key.modifiers.ctrl;
        let menu = &mut self.menu;
        let letter = key.keysym.key_char().map(|char| char.to_ascii_lowercase());
        match key.keysym {
            // These end the program, so holding them down must not count twice.
            Keysym::Escape | Keysym::Return | Keysym::KP_Enter if repeated => return,
            Keysym::Escape => return self.cancel(ui),
            Keysym::Return | Keysym::KP_Enter => {
                return self.choose(ui, Cause::Key, key.modifiers.shift);
            }
            Keysym::Up | Keysym::KP_Up | Keysym::ISO_Left_Tab => menu.previous(),
            Keysym::Tab if key.modifiers.shift => menu.previous(),
            Keysym::Down | Keysym::KP_Down | Keysym::Tab => menu.next(),
            Keysym::Page_Up | Keysym::KP_Page_Up => menu.page_up(),
            Keysym::Page_Down | Keysym::KP_Page_Down => menu.page_down(),
            Keysym::Home | Keysym::KP_Home if ctrl => menu.first(),
            Keysym::End | Keysym::KP_End if ctrl => menu.last(),
            Keysym::Home | Keysym::KP_Home => menu.input.home(),
            Keysym::End | Keysym::KP_End => menu.input.end(),
            Keysym::Left | Keysym::KP_Left => menu.input.left(),
            Keysym::Right | Keysym::KP_Right => menu.input.right(),
            Keysym::BackSpace => {
                if ctrl {
                    menu.input.delete_word();
                } else {
                    menu.input.backspace();
                }
                self.edited();
            }
            Keysym::Delete | Keysym::KP_Delete => {
                menu.input.delete();
                self.edited();
            }
            _ if ctrl => match letter {
                Some('c' | 'g') => return self.cancel(ui),
                Some('p' | 'k') => menu.previous(),
                Some('n' | 'j') => menu.next(),
                Some('a') => menu.input.home(),
                Some('e') => menu.input.end(),
                Some('w') => {
                    menu.input.delete_word();
                    self.edited();
                }
                Some('u') => {
                    menu.input.delete_to_start();
                    self.edited();
                }
                _ => return,
            },
            _ => {
                let special = key.modifiers.alt || key.modifiers.logo;
                let Some(text) = key.text.as_ref().filter(|_| !special) else {
                    return;
                };
                menu.input.insert(text);
                self.edited();
            }
        }
        self.waiting = false;
        self.redraw(ui);
    }

    /// Takes the selected entry, or what was typed if `typed` is set or if
    /// nothing fits.
    fn choose(&mut self, ui: &mut Ui<Self>, cause: Cause, typed: bool) {
        match &self.source {
            Source::Apps(apps) => {
                let Some(index) = self.menu.selected() else {
                    return;
                };
                let serial = match cause {
                    Cause::Key => ui.last_key_press(),
                    Cause::Click => ui.last_press(),
                };
                let activation = apps.activation.as_ref().zip(self.surface);
                self.starting = activation.is_some_and(|(activation, surface)| {
                    activation.request(ui, surface, serial, index)
                });
                if !self.starting {
                    self.start(ui, index, None);
                }
            }
            Source::Lines(lines) => {
                let selected = self.menu.selected().filter(|_| !typed);
                // What was typed may still come.
                self.waiting = lines.loading && !typed && selected.is_none();
                if self.waiting {
                    return;
                }
                self.answer = match selected {
                    Some(index) => {
                        let title = || self.menu.item(index).title.clone().into_bytes();
                        let raw = lines.raw.get(&index).cloned();
                        Some(Answer::Line(index, raw.unwrap_or_else(title)))
                    }
                    None if lines.only_match => return,
                    None => Some(Answer::Typed(self.menu.input.text().into())),
                };
                ui.exit();
            }
        }
    }

    /// Starts an application and ends this program, or says why it cannot.
    fn start(&mut self, ui: &mut Ui<Self>, index: usize, token: Option<&str>) {
        self.starting = false;
        let Source::Apps(apps) = &mut self.source else {
            return;
        };
        let app = &apps.apps[index];
        match launch::start(app, &apps.terminal, &apps.environment, token) {
            Ok(()) => {
                if let Some(history) = &mut apps.history {
                    history.add(&app.id, history::now());
                    if let Err(error) = history.save() {
                        tracing::warn!("cannot remember what was started: {error}");
                    }
                }
                ui.exit();
            }
            Err(error) => {
                tracing::error!("cannot start {}: {error}", app.id);
                self.message = Some(error);
                self.redraw(ui);
            }
        }
    }

    /// Selects what is below the pointer. Returns whether there is something.
    fn point_at(&mut self, position: (f64, f64)) -> bool {
        let visible = self.menu.visible();
        let place = self.view.frame.entry_at(position);
        let place = place.map(|index| visible.start + index);
        let place = place.filter(|place| visible.contains(place));
        if let Some(place) = place {
            self.waiting = false;
            self.menu.select(place);
        }
        place.is_some()
    }

    fn scroll(&mut self, scroll: Scroll) {
        self.scrolled += if scroll.clicks.1 != 0.0 {
            3.0 * scroll.clicks.1
        } else {
            scroll.pixels.1 / f64::from(self.view.frame.line_height())
        };
        let whole = self.scrolled.trunc();
        self.scrolled -= whole;
        self.waiting = false;
        self.menu.scroll(whole as isize);
    }

    /// `None` is the end of the input.
    fn add_lines(&mut self, ui: &mut Ui<Self>, new: Option<Vec<Line>>) {
        let Source::Lines(lines) = &mut self.source else {
            return;
        };
        let Some(new) = new else {
            lines.loading = false;
            if self.waiting {
                self.choose(ui, Cause::Key, false);
            }
            return;
        };
        let first = self.menu.len();
        let items = new.into_iter().enumerate().map(|(index, line)| {
            if let Some(raw) = line.raw {
                lines.raw.insert(first + index, raw);
            }
            lines.icons |= !line.item.icon.is_empty();
            line.item
        });
        self.menu.add(items);
    }
}

impl App for Launcher {
    fn draw(&mut self, _: SurfaceId, canvas: &mut Canvas) {
        let wanted = match &self.source {
            Source::Apps(_) => true,
            Source::Lines(lines) => lines.icons,
        };
        let icons = self.icons.as_mut().filter(|_| wanted);
        let message = self.message.as_deref();
        (self.view).draw(canvas, &mut self.fonts, &mut self.menu, icons, message);
    }

    fn closed(&mut self, ui: &mut Ui<Self>, _: SurfaceId) {
        self.cancel(ui);
    }

    fn pointer(&mut self, ui: &mut Ui<Self>, _: SurfaceId, event: PointerEvent) {
        // If the window opens below a pointer that rests, or if the entries
        // change there, that must not select anything.
        let moved = self.pointer.is_some_and(|old| old != event.position);
        self.pointer = Some(event.position);
        if self.starting {
            return;
        }
        match event.kind {
            PointerKind::Motion if moved => {
                self.point_at(event.position);
            }
            PointerKind::Press(BTN_LEFT) => {
                if self.point_at(event.position) {
                    self.choose(ui, Cause::Click, false);
                }
            }
            PointerKind::Scroll(scroll) => self.scroll(scroll),
            PointerKind::Leave => self.pointer = None,
            _ => return,
        }
        self.redraw(ui);
    }

    fn keyboard(&mut self, ui: &mut Ui<Self>, _: SurfaceId, event: KeyboardEvent) {
        if self.starting {
            return;
        }
        match event {
            KeyboardEvent::Press(key) => self.key(ui, &key, false),
            KeyboardEvent::Repeat(key) => self.key(ui, &key, true),
            // The user went elsewhere, or the session was locked.
            KeyboardEvent::Leave => self.cancel(ui),
            _ => {}
        }
    }
}

#[derive(Debug, Default, PartialEq)]
struct Options {
    dmenu: bool,
    index: bool,
    only_match: bool,
    prompt: Option<String>,
    lines: Option<u32>,
    width: Option<u32>,
    config: Option<PathBuf>,
}

#[derive(Debug, PartialEq)]
enum Command {
    Run(Options),
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            let value = args.next();
            value.ok_or_else(|| format!("{} needs a value", arg.display()))
        };
        let number = |value: OsString, range| {
            let number = value.to_str().and_then(|value| value.parse().ok());
            let number = number.ok_or_else(|| format!("{value:?} is not a number"))?;
            config::in_range(number, range).map_err(|error| format!("{} {error}", arg.display()))
        };
        match arg.to_str() {
            Some("-d" | "--dmenu") => options.dmenu = true,
            Some("--index") => options.index = true,
            Some("--only-match") => options.only_match = true,
            Some("-p" | "--prompt") => {
                options.prompt = Some(value()?.to_string_lossy().into_owned());
            }
            Some("-l" | "--lines") => options.lines = Some(number(value()?, config::LINES)?),
            Some("-w" | "--width") => options.width = Some(number(value()?, config::WIDTHS)?),
            Some("-c" | "--config") => options.config = Some(value()?.into()),
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-V" | "--version") => return Ok(Command::Version),
            _ => return Err(format!("unknown argument {arg:?}, see --help")),
        }
    }
    if !options.dmenu && (options.index || options.only_match) {
        return Err("--index and --only-match need --dmenu".into());
    }
    Ok(Command::Run(options))
}

/// Returns whether something was chosen, which only matters for scripts.
fn run(options: Options) -> Result<bool, Box<dyn Error>> {
    // Before anything slow.
    let _lock = match instance::claim_or_close() {
        Ok(Some(lock)) => Some(lock),
        Ok(None) => return Ok(false),
        Err(error) => {
            tracing::warn!("cannot tell if a launcher is already open: {error}");
            None
        }
    };

    let mut config: Config = load_file(&match options.config {
        Some(path) => path,
        None => paths::config_dir()?.join("chick-launch.toml"),
    })?;
    if let Some(lines) = options.lines {
        config.lines = lines as usize;
    }
    config.width = options.width.unwrap_or(config.width);
    config.prompt = options.prompt.unwrap_or(config.prompt);
    let theme = Theme::load()?;

    // Meanwhile, the rest gets ready.
    let font = theme.font.clone();
    let fonts = std::thread::Builder::new().spawn(move || Fonts::new(&font))?;

    let mut menu = Menu::new(config.lines);
    let source = if options.dmenu {
        Source::Lines(Lines {
            only_match: options.only_match || options.index,
            loading: true,
            ..Lines::default()
        })
    } else {
        let apps = find_apps(&config);
        menu.add(apps.items());
        Source::Apps(apps)
    };

    let launcher = chick_ui::run(move |ui: &mut Ui<Launcher>| {
        let mut fonts = fonts.join().map_err(|_| "cannot load the fonts")?;
        let text = fonts.layout("X", &TextStyle::default()).height();
        let frame = Frame::new(&config, text);

        let mut source = source;
        match &mut source {
            Source::Apps(apps) => apps.activation = Activation::new(ui),
            Source::Lines(_) => read_lines(ui)?,
        }
        let loader = Loader {
            size: config.icon_size,
            theme: config.icon_theme,
        };
        let icons = if loader.size > 0 {
            let (icons, loaded) = Icons::new(loader, !options.dmenu)?;
            ui.loop_handle()
                .insert_source(loaded, |event, (), state| {
                    if let Event::Msg(icon) = event
                        && let Some(icons) = &mut state.app.icons
                    {
                        icons.add(icon);
                        state.app.redraw(&mut state.ui);
                    }
                })
                .map_err(|error| error.error)?;
            Some(icons)
        } else {
            None
        };

        let surface = ui.layer_surface(LayerOptions {
            // The compositor puts it in the middle.
            anchor: Anchor::empty(),
            // Also above fullscreen windows.
            layer: Layer::Overlay,
            size: frame.size(),
            keyboard: KeyboardInteractivity::Exclusive,
            ..LayerOptions::new("chick-launch")
        });
        Ok::<_, Box<dyn Error>>(Launcher {
            surface,
            fonts,
            view: View::new(theme, config.prompt, frame),
            menu,
            icons,
            source,
            message: None,
            starting: false,
            waiting: false,
            pointer: None,
            scrolled: 0.0,
            answer: None,
        })
    })?;

    let Some(answer) = launcher.answer else {
        return Ok(false);
    };
    let mut line = match answer {
        Answer::Line(index, _) if options.index => index.to_string().into(),
        Answer::Line(_, line) => line,
        Answer::Typed(text) => text.into_bytes(),
    };
    line.push(b'\n');
    std::io::stdout().write_all(&line)?;
    Ok(true)
}

fn find_apps(config: &Config) -> Apps {
    let environment = Environment::current();
    let directories = paths::data_dirs().into_iter();
    let directories: Vec<_> = directories.map(|path| path.join("applications")).collect();
    let state = paths::state_dir()
        .inspect_err(|error| tracing::warn!("cannot remember what is started: {error}"));
    Apps {
        apps: desktop::find(&directories, &environment),
        environment,
        terminal: config.terminal.clone(),
        history: (state.ok()).map(|path| History::load(path.join("chick-launch-history"))),
        activation: None,
    }
}

impl Apps {
    fn items(&self) -> Vec<Item> {
        let now = history::now();
        let usage = |app: &desktop::App| match &self.history {
            Some(history) => history.usage(&app.id, now),
            None => 0.0,
        };
        let items = self.apps.iter().map(|app| {
            let mut extra = app.keywords.clone();
            extra.push(app.generic_name.clone());
            // Many know a program by its command.
            let command = app.command().unwrap_or_default();
            let program = command.first().and_then(|path| path.rsplit('/').next());
            extra.extend(program.map(Into::into));
            Item {
                title: app.name.clone(),
                extra,
                icon: icon_name(&app.icon).into(),
                usage: usage(app),
            }
        });
        items.collect()
    }
}

/// Names should not have an extension, but some do.
fn icon_name(icon: &str) -> &str {
    if icon.is_empty() {
        return icons::FALLBACK;
    }
    if icon.starts_with('/') {
        return icon;
    }
    let mut extensions = [".png", ".svg", ".xpm"].into_iter();
    let name = extensions.find_map(|extension| icon.strip_suffix(extension));
    name.unwrap_or(icon)
}

/// Reads the standard input in the background.
fn read_lines(ui: &Ui<Launcher>) -> Result<(), Box<dyn Error>> {
    let (sender, lines) = channel();
    let read = move || {
        lines::read(std::io::stdin(), |group| sender.send(group).is_ok());
    };
    std::thread::Builder::new()
        .name("input".into())
        .spawn(read)?;
    ui.loop_handle()
        .insert_source(lines, |event, (), state| {
            let group = match event {
                Event::Msg(group) => Some(group),
                Event::Closed => None,
            };
            state.app.add_lines(&mut state.ui, group);
            state.app.redraw(&mut state.ui);
        })
        .map_err(|error| error.error)?;
    Ok(())
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run(options)) => {
            logging::init();
            let dmenu = options.dmenu;
            run(options).map(|chosen| chosen || !dmenu)
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(true)
        }
        Ok(Command::Version) => {
            println!("chick-launch {}", env!("CARGO_PKG_VERSION"));
            Ok(true)
        }
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("chick-launch: {error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(Into::into))
    }

    #[test]
    fn reads_the_command_line() {
        assert_eq!(parse(&[]), Ok(Command::Run(Options::default())));
        let options = Options {
            dmenu: true,
            index: true,
            prompt: Some("Go: ".into()),
            lines: Some(4),
            width: Some(300),
            config: Some("a.toml".into()),
            ..Options::default()
        };
        let line = "-d --index -l 4 -w 300 -c a.toml -p";
        let mut args: Vec<&str> = line.split(' ').collect();
        args.push("Go: ");
        assert_eq!(parse(&args), Ok(Command::Run(options)));
        assert_eq!(parse(&["-d", "--help"]), Ok(Command::Help));
        for bad in [
            &["x"][..],
            &["--lines"],
            &["--lines", "0"],
            &["--lines", "x"],
            &["--width", "5"],
            &["--index"],
            &["--only-match"],
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn cleans_icon_names() {
        assert_eq!(icon_name(""), icons::FALLBACK);
        assert_eq!(icon_name("a.png"), "a");
        assert_eq!(icon_name("org.kde.dolphin"), "org.kde.dolphin");
        assert_eq!(icon_name("/a/b.png"), "/a/b.png");
    }
}
