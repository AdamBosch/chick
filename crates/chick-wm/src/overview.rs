//! All windows of an output at once, to choose one by its letter or with the mouse.
//!
//! Nothing about the windows and workspaces changes until one is chosen. Clients keep
//! their size, and only their picture gets smaller.

use chick_ipc::{Action, Toward};
use smithay::desktop::Window;
use smithay::input::keyboard::Keysym;
use smithay::input::pointer::CursorImageStatus;

use crate::label::Label;
use crate::layout::{Mode, Place, Rect, arrange_overview, letter};
use crate::motion::Look;
use crate::screen::Screen;
use crate::state::State;

/// Set while an output shows it.
pub struct Overview {
    /// The one that has the keyboard, and where the focus goes at the end. Without one,
    /// that is the focused window of the workspace.
    pub selected: Option<Window>,
}

/// How a window is shown in the overview.
pub struct Card {
    /// The real size of the window, with its border.
    pub size: (i32, i32),
    pub scale: f64,
    pub letter: Option<char>,
    pub label: Option<Label>,
}

impl Card {
    /// The whole window, in the middle of the place it has in the overview.
    pub fn look(&self, rect: Rect) -> Look {
        Look {
            rect: rect.centered(self.size),
            zoom: self.scale,
            alpha: 1.0,
        }
    }
}

/// The others are about workspaces, or about places that windows do not have now.
fn works_in_overview(action: &Action) -> bool {
    matches!(
        action,
        Action::Spawn(_)
            | Action::Close
            | Action::Focus(Toward::Step(_))
            | Action::FocusOutput(_)
            | Action::ToggleOverview
            | Action::KeyboardLayout(_)
            | Action::Mode(_)
            | Action::Reload
            | Action::Quit
    )
}

impl State {
    /// Whether the output with the focus shows it.
    pub fn in_overview(&self) -> bool {
        let screen = self.focused_screen();
        screen.is_some_and(|screen| screen.overview.is_some())
    }

    /// The error is for the user.
    pub fn check_overview(&self, action: &Action) -> Result<(), String> {
        match self.in_overview() && !works_in_overview(action) {
            true => Err("this does not work in the overview".to_owned()),
            false => Ok(()),
        }
    }

    /// The window that actions are about.
    pub fn focused_window(&self) -> Option<&Window> {
        let overview = self.focused_screen().and_then(|s| s.overview.as_ref());
        let selected = overview.and_then(|overview| overview.selected.as_ref());
        selected.or(self.workspaces.active().focused())
    }

    pub fn focused_screen_mut(&mut self) -> Option<&mut Screen> {
        let name = self.workspaces.focused_output()?;
        let mut screens = self.screens.iter_mut();
        screens.find(|screen| screen.output.name() == name)
    }

    pub fn toggle_overview(&mut self) -> Result<(), String> {
        if self.in_overview() {
            self.leave_overview(None);
            return Ok(());
        }
        let name = self.workspaces.focused_output();
        let mut windows = name.into_iter().flat_map(|n| self.workspaces.windows_on(n));
        if windows.next().is_none() {
            return Err("there are no windows".to_owned());
        }
        drop(windows);
        // Such as a menu, which would keep the keys.
        self.drop_grabs();
        self.set_cursor(CursorImageStatus::default_named());
        let selected = self.workspaces.active().focused().cloned();
        if let Some(screen) = self.focused_screen_mut() {
            screen.overview = Some(Overview { selected });
        }
        self.clicked_layer = None;
        self.swipe = None;
        // Moving the pointer selects what is below it, even if it is the same window.
        self.hovered = None;
        self.arrange();
        Ok(())
    }

    /// Goes to this window, or to the selected one.
    pub fn leave_overview(&mut self, window: Option<Window>) {
        let screen = self.focused_screen_mut();
        let Some(overview) = screen.and_then(|screen| screen.overview.take()) else {
            return;
        };
        if let Some(window) = window.or(overview.selected) {
            self.workspaces.show_window(&window);
            self.workspaces.active_mut().raise(&window);
        }
        self.clicked_layer = None;
        self.arrange();
        // The focus only leaves it when the pointer gets to another one.
        let pointer = self.seat.get_pointer();
        let below = pointer.and_then(|p| self.placed_under(p.current_location()));
        self.hovered = below.map(|placed| placed.window.clone());
    }

    /// Selects a window if it is in an overview. `None` if it is not, and otherwise
    /// whether that changed anything.
    pub fn select(&mut self, window: &Window) -> Option<bool> {
        let screen = self.screens.iter_mut().find(|screen| {
            let mut placed = screen.placed.iter();
            screen.overview.is_some() && placed.any(|placed| placed.window == *window)
        })?;
        let name = screen.output.name();
        let overview = screen.overview.as_mut()?;
        let changed = overview.selected.as_ref() != Some(window)
            || self.workspaces.focused_output() != Some(&name);
        overview.selected = Some(window.clone());
        self.workspaces.focus_output(&name);
        Some(changed)
    }

    /// Selects the next window, or the previous one, in the order of the letters.
    pub fn select_step(&mut self, forward: bool) {
        let Some(screen) = self.focused_screen() else {
            return;
        };
        let focused = self.focused_window();
        let count = screen.placed.len();
        let mut placed = screen.placed.iter();
        let index = placed.position(|placed| Some(&placed.window) == focused);
        let index = match (index, forward) {
            (Some(index), true) => (index + 1) % count,
            (Some(index), false) => (index + count - 1) % count,
            (None, _) => 0,
        };
        if let Some(window) = screen.placed.get(index).map(|p| p.window.clone()) {
            self.select(&window);
        }
    }

    /// What a key does in the overview: `None` if nothing, and otherwise the window to
    /// go to, or the selected one.
    pub fn overview_key(&self, key: Keysym) -> Option<Option<Window>> {
        // Something like a launcher needs its letters.
        if !self.in_overview() || self.is_locked() || self.layer_with_keyboard().is_some() {
            return None;
        }
        if key == Keysym::Escape {
            return Some(None);
        }
        let letter = key.key_char()?;
        let mut placed = self.focused_screen()?.placed.iter();
        let placed = placed.find(|placed| {
            let card = placed.card.as_ref();
            card.is_some_and(|card| card.letter == Some(letter))
        })?;
        Some(Some(placed.window.clone()))
    }

    /// Forgets windows that are gone, and closes overviews that have none left.
    pub fn check_overviews(&mut self) {
        for screen in &mut self.screens {
            let Some(overview) = &mut screen.overview else {
                continue;
            };
            let name = screen.output.name();
            let windows = || self.workspaces.windows_on(&name);
            let is_here = |window: &mut Window| windows().any(|other| other == window);
            overview.selected = overview.selected.take_if(is_here);
            if windows().next().is_none() {
                screen.overview = None;
            }
        }
    }

    /// The windows of an output and where they go in its overview, from its corner.
    pub fn arrange_cards(&self, output: &str, area: Rect) -> Vec<(Place<Window>, Option<Card>)> {
        let here: Vec<&Window> = self.workspaces.windows_on(output).collect();
        let known = self.protocols.windows.all();
        let mut windows: Vec<&Window> = known.filter(|window| here.contains(window)).collect();
        if self.options.new_is_master {
            // Then they come first everywhere.
            windows.reverse();
        }
        let sizes: Vec<_> = windows.iter().map(|w| self.outer_size(w)).collect();
        let settings = &self.config.overview;
        let (inner, outer) = (settings.inner_gap.into(), settings.outer_gap.into());
        let (scale, rects) = arrange_overview(&sizes, area.shrink(outer, outer), inner);
        let all = windows.into_iter().zip(sizes).zip(rects).enumerate();
        all.map(|(index, ((window, size), rect))| {
            let place = Place {
                window: window.clone(),
                rect,
                mode: Mode::Tiled,
                wanted: None,
                hidden: false,
            };
            let card = Card {
                size,
                scale,
                letter: letter(index),
                label: None,
            };
            (place, Some(card))
        })
        .collect()
    }
}
