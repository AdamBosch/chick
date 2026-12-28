//! Status bar. Replaces: waybar.

mod bus;
mod config;
mod dbusmenu;
mod layout;
mod menu;
mod modules;
mod panel;
mod process;
mod tooltip;
mod watcher;

use std::any::Any;
use std::collections::HashMap;
use std::error::Error;
use std::ffi::OsString;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use chick_common::config::load_file;
use chick_common::theme::Theme;
use chick_common::{logging, paths};
use chick_ui::calloop::generic::Generic;
use chick_ui::calloop::timer::{TimeoutAction, Timer};
use chick_ui::calloop::{Interest, Mode, PostAction, RegistrationToken};
use chick_ui::{
    Anchor, App, Canvas, CursorIcon, Fonts, KeyboardEvent, LayerOptions, Output, PointerEvent,
    PointerKind, Scroll, State, SurfaceId, Ui,
};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use crate::config::{Config, Entry};
use crate::menu::Menu;
use crate::modules::Module;
use crate::panel::{Cell, Group, Panel};
use crate::tooltip::Tooltip;

const USAGE: &str = "\
Shows a status bar on every screen.

Usage: chick-bar [--config FILE]

Options:
  -c, --config FILE  Use this instead of ~/.config/chick/chick-bar.toml
  -h, --help         Show this help
  -V, --version      Show the version

Send SIGHUP to load the config again.";

/// How long the pointer has to rest before a tooltip opens.
const TOOLTIP_DELAY: Duration = Duration::from_millis(400);

/// How far a touchpad has to scroll for one step, in logical pixels.
const SCROLL_STEP: f64 = 15.0;

struct Bar {
    config_path: PathBuf,
    settings: Settings,
    fonts: Fonts,
    modules: Vec<Box<dyn Module>>,
    /// Which modules share a box, for the left, centre and right.
    places: [Vec<Vec<usize>>; 3],
    panels: Vec<Panel>,
    pointer: Option<Pointer>,
    tooltip: Option<Tooltip>,
    menu: Option<Menu>,
    /// The bar and the item of the last click, which is where a menu opens.
    clicked: Option<(SurfaceId, Cell)>,
    /// Opens the next tooltip.
    timer: Option<RegistrationToken>,
    /// Set when the program should start over with other settings.
    next: Option<Settings>,
}

/// The pointer, while it is over a bar.
struct Pointer {
    surface: SurfaceId,
    x: f64,
    /// Steps that were scrolled, but not a whole one yet.
    scrolled: f64,
}

struct Settings {
    config: Config,
    theme: Theme,
}

impl Settings {
    fn load(path: &Path) -> Result<Self, Box<dyn Error>> {
        let config: Config = load_file(path)?;
        let check = config.check();
        check.map_err(|error| format!("{}: {error}", path.display()))?;
        let theme = Theme::load()?;
        Ok(Self { config, theme })
    }
}

impl Bar {
    fn new(ui: &Ui<Self>, config_path: PathBuf, settings: Settings) -> Self {
        let bus = Rc::default();
        let mut modules = Vec::new();
        // Modules may be in several places. `None` stands for broken ones.
        let mut started: HashMap<String, Option<usize>> = HashMap::new();
        let config = &settings.config;
        let mut start = |name: &String| {
            let place = started.entry(name.clone()).or_insert_with(|| {
                let index = modules.len();
                match modules::start(name, index, config, ui, &bus) {
                    Ok(module) => {
                        modules.push(module);
                        Some(index)
                    }
                    Err(error) => {
                        tracing::error!("cannot show the module `{name}`: {error}");
                        None
                    }
                }
            });
            *place
        };
        let mut place = |entries: &[Entry]| -> Vec<Vec<usize>> {
            let group = |entry: &Entry| entry.names().iter().filter_map(&mut start).collect();
            entries.iter().map(group).collect()
        };
        let places = [
            place(&config.left),
            place(&config.center),
            place(&config.right),
        ];
        Self {
            fonts: Fonts::new(&settings.theme.font),
            config_path,
            modules,
            places,
            panels: Vec::new(),
            pointer: None,
            tooltip: None,
            menu: None,
            clicked: None,
            timer: None,
            next: None,
            settings,
        }
    }

    /// Changes a module, and shows the result.
    fn update<M: Module>(&mut self, ui: &mut Ui<Self>, index: usize, change: impl FnOnce(&mut M)) {
        let module = self.modules.get_mut(index);
        let module = module.and_then(|module| {
            let module: &mut dyn Any = module.as_mut();
            module.downcast_mut()
        });
        if let Some(module) = module {
            change(module);
            self.refresh(ui);
        }
    }

    /// The first module of a type.
    fn find<M: Module>(&mut self) -> Option<&mut M> {
        self.modules.iter_mut().find_map(|module| {
            let module: &mut dyn Any = module.as_mut();
            module.downcast_mut()
        })
    }

    /// Makes the screen follow the modules. Only draws what has changed.
    fn refresh(&mut self, ui: &mut Ui<Self>) {
        for panel in &mut self.panels {
            let Some(output) = ui.wl_output(panel.output.id) else {
                continue;
            };
            let group = |indexes: &Vec<usize>| -> Group {
                let items = |&index: &usize| {
                    let items = self.modules[index].view(&output);
                    items.into_iter().map(move |item| (index, item))
                };
                indexes.iter().flat_map(items).collect()
            };
            let parts = self.places.each_ref().map(|groups| {
                let groups = groups.iter().map(group);
                groups.filter(|group| !group.is_empty()).collect()
            });
            if panel.show(parts) {
                ui.redraw(panel.surface);
            }
        }
        if let Some(tooltip) = &self.tooltip {
            let cell = tooltip.cell;
            let spans = self.modules[cell.module].tooltip(cell.item);
            if spans.as_ref() != Some(&tooltip.spans) {
                self.hide_tooltip(ui);
                self.show_tooltip(ui);
            }
        }
        self.refresh_menu(ui);
    }

    /// Opens, changes or closes the menu, as the modules want it.
    fn refresh_menu(&mut self, ui: &mut Ui<Self>) {
        let mut modules = self.modules.iter().enumerate();
        let wanted = modules.find_map(|(index, module)| {
            let (item, entries) = module.menu()?;
            Some((index, item, entries))
        });
        let Some((module, item, entries)) = wanted else {
            if let Some(menu) = self.menu.take() {
                menu.close(ui);
            }
            return;
        };
        if let Some(menu) = &mut self.menu
            && (menu.cell.module, menu.cell.item) == (module, item)
        {
            if menu.entries != entries {
                menu.update(ui, &mut self.fonts, entries.to_vec());
            }
            return;
        }
        let entries = entries.to_vec();
        if let Some(menu) = self.menu.take() {
            menu.close(ui);
        }
        self.hide_tooltip(ui);
        let clicked = self
            .clicked
            .filter(|(_, c)| (c.module, c.item) == (module, item));
        self.menu = clicked.and_then(|(bar, cell)| {
            let panel = self.panels.iter().find(|panel| panel.surface == bar)?;
            let place = (bar, &panel.output);
            let config = &self.settings.config;
            Menu::open(ui, &mut self.fonts, config, place, cell, entries)
        });
        if self.menu.is_none() {
            // The bar is gone.
            self.modules[module].menu_event(menu::Event::Closed);
        }
    }

    /// Tells the module of the menu what the user did.
    fn menu_event(&mut self, ui: &mut Ui<Self>, event: Option<menu::Event>) {
        if let (Some(menu), Some(event)) = (&self.menu, event) {
            self.modules[menu.cell.module].menu_event(event);
            self.refresh(ui);
        }
    }

    /// For the menu, and for the surfaces around it.
    fn menu_pointer(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: PointerEvent) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        if menu.surface != surface {
            if let PointerKind::Press(_) = event.kind {
                self.menu_event(ui, Some(menu::Event::Closed));
            }
            return;
        }
        let mut changed = match event.kind {
            PointerKind::Scroll(scroll) => match scroll.clicks.1 {
                0.0 => menu.scroll_by(scroll.pixels.1 as f32),
                clicks => menu.scroll_rows(clicks as f32),
            },
            _ => false,
        };
        let position = (event.kind != PointerKind::Leave).then_some(event.position);
        changed |= menu.hover(position);
        if changed {
            ui.redraw(surface);
        }
        // Not when it is pressed, or a window below would get the release.
        if let PointerKind::Release(_) = event.kind {
            let event = menu.choose(ui, &mut self.fonts);
            self.menu_event(ui, event);
        }
    }

    /// The bar and the item below the pointer.
    fn hovered(&self) -> Option<(&Panel, Cell)> {
        let pointer = self.pointer.as_ref()?;
        let mut panels = self.panels.iter();
        let panel = panels.find(|panel| panel.surface == pointer.surface)?;
        Some((panel, panel.cell(pointer.x)?))
    }

    fn show_tooltip(&mut self, ui: &mut Ui<Self>) {
        let Some((panel, cell)) = self.hovered() else {
            return;
        };
        let (bar, output) = (panel.surface, panel.output.clone());
        if self.menu.is_some() {
            return;
        }
        if let Some(spans) = self.modules[cell.module].tooltip(cell.item) {
            let place = (bar, &output);
            let config = &self.settings.config;
            self.tooltip = Tooltip::open(ui, &mut self.fonts, config, place, cell, spans);
        }
    }

    /// Also stops one from opening.
    fn hide_tooltip(&mut self, ui: &mut Ui<Self>) {
        if let Some(tooltip) = self.tooltip.take() {
            ui.close(tooltip.surface);
        }
        if let Some(timer) = self.timer.take() {
            ui.loop_handle().remove(timer);
        }
    }

    /// Opens a tooltip if the pointer stays where it is.
    fn plan_tooltip(&mut self, ui: &mut Ui<Self>) {
        self.hide_tooltip(ui);
        let timer = Timer::from_duration(TOOLTIP_DELAY);
        let inserted = ui.loop_handle().insert_source(timer, |_, (), state| {
            state.app.timer = None;
            state.app.show_tooltip(&mut state.ui);
            TimeoutAction::Drop
        });
        match inserted {
            Ok(timer) => self.timer = Some(timer),
            Err(error) => tracing::error!("cannot show a tooltip: {error}"),
        }
    }

    fn scroll(&mut self, ui: &mut Ui<Self>, scroll: Scroll) {
        let Some((_, cell)) = self.hovered() else {
            return;
        };
        let steps = match scroll.clicks.1 {
            0.0 => scroll.pixels.1 / SCROLL_STEP,
            clicks => clicks,
        };
        let Some(pointer) = &mut self.pointer else {
            return;
        };
        pointer.scrolled += steps;
        let whole = pointer.scrolled.trunc();
        pointer.scrolled -= whole;
        if whole != 0.0 {
            self.modules[cell.module].scroll(cell.item, whole as i32);
            self.refresh(ui);
        }
    }

    /// Keeps the current settings if a file has a mistake.
    fn reload(&mut self, ui: &mut Ui<Self>) {
        match Settings::load(&self.config_path) {
            Ok(settings) => {
                self.next = Some(settings);
                ui.exit();
            }
            Err(error) => tracing::error!("keeping the old config: {error}"),
        }
    }

    fn is_wanted(&self, output: &Output) -> bool {
        let wanted = &self.settings.config.outputs;
        wanted.is_empty()
            || output
                .name
                .as_ref()
                .is_some_and(|name| wanted.contains(name))
    }
}

impl App for Bar {
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        if !self.is_wanted(output) {
            return;
        }
        let config = &self.settings.config;
        let height = config.bar_height();
        let surface = ui.layer_surface(LayerOptions {
            output: Some(output.id),
            anchor: config.position.anchor() | Anchor::LEFT | Anchor::RIGHT,
            size: (0, height),
            exclusive_zone: i32::try_from(height).unwrap_or(i32::MAX),
            ..LayerOptions::new("chick-bar")
        });
        if let Some(surface) = surface {
            self.panels.push(Panel::new(surface, output.clone()));
            self.refresh(ui);
        }
    }

    fn output_changed(&mut self, _: &mut Ui<Self>, output: &Output) {
        for panel in &mut self.panels {
            if panel.output.id == output.id {
                panel.output = output.clone();
            }
        }
    }

    fn closed(&mut self, ui: &mut Ui<Self>, surface: SurfaceId) {
        self.panels.retain(|panel| panel.surface != surface);
        self.pointer.take_if(|pointer| pointer.surface == surface);
        let of_surface = |tooltip: &Tooltip| [tooltip.surface, tooltip.bar].contains(&surface);
        if self.tooltip.as_ref().is_some_and(of_surface) {
            self.hide_tooltip(ui);
        }
        let of_menu = |menu: &Menu| menu.has(surface) || menu.bar == surface;
        if self.menu.as_ref().is_some_and(of_menu) {
            self.menu_event(ui, Some(menu::Event::Closed));
        }
    }

    fn draw(&mut self, surface: SurfaceId, canvas: &mut Canvas) {
        let Settings { config, theme } = &self.settings;
        let fonts = &mut self.fonts;
        if let Some(tooltip) = self.tooltip.as_ref().filter(|t| t.surface == surface) {
            tooltip.draw(canvas, fonts, theme);
        } else if let Some(menu) = self.menu.as_ref().filter(|m| m.surface == surface) {
            menu.draw(canvas, fonts, theme);
        } else if let Some(panel) = self.panels.iter_mut().find(|p| p.surface == surface) {
            panel.draw(canvas, fonts, config, theme);
        }
    }

    fn pointer(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: PointerEvent) {
        if self.menu.as_ref().is_some_and(|menu| menu.has(surface)) {
            return self.menu_pointer(ui, surface, event);
        }
        let before = self.hovered().map(|(panel, cell)| (panel.surface, cell));
        if event.kind == PointerKind::Leave {
            self.pointer = None;
        } else {
            let same = self.pointer.take_if(|pointer| pointer.surface == surface);
            self.pointer = Some(Pointer {
                surface,
                x: event.position.0,
                scrolled: same.map_or(0.0, |pointer| pointer.scrolled),
            });
        }
        let now = self.hovered().map(|(panel, cell)| (panel.surface, cell));
        if now != before {
            let is_clickable = self
                .hovered()
                .is_some_and(|(panel, cell)| panel.is_clickable(cell));
            let cursor = if is_clickable {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            };
            ui.set_cursor(surface, cursor);
            match now {
                Some(_) => self.plan_tooltip(ui),
                None => self.hide_tooltip(ui),
            }
        }
        match (event.kind, now) {
            (PointerKind::Press(button), now) => {
                self.hide_tooltip(ui);
                let open = self.menu.as_ref().map(|menu| (menu.bar, menu.cell));
                self.menu_event(ui, Some(menu::Event::Closed));
                // A second click only closes the menu.
                let place = |(bar, cell): (SurfaceId, Cell)| (bar, cell.module, cell.item);
                let Some((_, cell)) = now.filter(|&now| open.map(place) != Some(place(now))) else {
                    return;
                };
                self.clicked = now;
                self.modules[cell.module].press(cell.item, button);
                self.refresh(ui);
            }
            (PointerKind::Scroll(scroll), _) => self.scroll(ui, scroll),
            _ => {}
        }
    }

    fn keyboard(&mut self, ui: &mut Ui<Self>, _: SurfaceId, event: KeyboardEvent) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        let event = match event {
            KeyboardEvent::Press(key) | KeyboardEvent::Repeat(key) => {
                menu.key(ui, &mut self.fonts, key.keysym)
            }
            // The user went elsewhere, or the session was locked.
            KeyboardEvent::Leave => Some(menu::Event::Closed),
            _ => None,
        };
        self.menu_event(ui, event);
    }
}

/// Calls `then` when a byte arrives. Unlike the signals of `calloop`, this
/// blocks none, which the commands of the user would inherit.
fn on_signal(
    ui: &Ui<Bar>,
    receiver: &UnixStream,
    then: impl Fn(&mut State<Bar>) + 'static,
) -> Result<(), Box<dyn Error>> {
    let source = Generic::new(receiver.try_clone()?, Interest::READ, Mode::Level);
    let inserted = ui
        .loop_handle()
        .insert_source(source, move |_, receiver, state| {
            // Many signals at once count as one.
            match rustix::io::read(&*receiver, &mut [0; 64]) {
                Ok(_) => then(state),
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
            Ok(PostAction::Continue)
        });
    inserted.map_err(|error| error.error)?;
    Ok(())
}

/// Registers signals once, for all the times the bar starts over.
fn catch(signals: &[i32]) -> Result<UnixStream, Box<dyn Error>> {
    let (receiver, sender) = UnixStream::pair()?;
    receiver.set_nonblocking(true)?;
    for &signal in signals {
        signal_hook::low_level::pipe::register(signal, sender.try_clone()?)?;
    }
    Ok(receiver)
}

fn run(config: Option<PathBuf>) -> Result<(), Box<dyn Error>> {
    let path = match config {
        Some(path) => path,
        None => paths::config_dir()?.join("chick-bar.toml"),
    };
    let mut next = Some(Settings::load(&path)?);
    let reload = catch(&[SIGHUP])?;
    let stop = catch(&[SIGINT, SIGTERM])?;
    while let Some(settings) = next {
        let bar = chick_ui::run(|ui: &mut Ui<Bar>| {
            on_signal(ui, &reload, |state| state.app.reload(&mut state.ui))?;
            on_signal(ui, &stop, |state| state.ui.exit())?;
            Ok::<_, Box<dyn Error>>(Bar::new(ui, path.clone(), settings))
        })?;
        next = bar.next;
    }
    Ok(())
}

/// What the command line asks for.
#[derive(Debug, PartialEq)]
enum Command {
    Run { config: Option<PathBuf> },
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut config = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-c" | "--config") => {
                config = Some(args.next().ok_or("--config needs a file")?.into());
            }
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-V" | "--version") => return Ok(Command::Version),
            _ => return Err(format!("unknown argument {arg:?}, see --help")),
        }
    }
    Ok(Command::Run { config })
}

fn main() -> ExitCode {
    let result = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run { config }) => {
            logging::init();
            run(config)
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            Ok(())
        }
        Ok(Command::Version) => {
            println!("chick-bar {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Err(message) => Err(message.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chick-bar: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_command_line() {
        let parse = |args: &[&str]| parse_args(args.iter().map(Into::into));
        assert_eq!(parse(&[]), Ok(Command::Run { config: None }));
        let config = Some("a.toml".into());
        assert_eq!(parse(&["-c", "a.toml"]), Ok(Command::Run { config }));
        assert_eq!(parse(&["--help"]), Ok(Command::Help));
        assert!(parse(&["--config"]).is_err() && parse(&["x"]).is_err());
    }
}
