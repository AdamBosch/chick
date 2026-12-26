//! Windows that are hidden until they are needed.

use chick_ipc::Action;
use smithay::desktop::Window;

use crate::layout::{Mode, Rect};
use crate::screen::Placed;
use crate::state::State;

/// The windows that belong to a scratchpad, hidden or not. `W` is as in
/// [`crate::layout`].
#[derive(Debug)]
pub struct Scratchpads<W> {
    /// The hidden ones are in the order they get shown.
    pads: Vec<Pad<W>>,
}

#[derive(Debug, Clone, PartialEq)]
struct Pad<W> {
    window: W,
    /// The one from the config, or the one without a name.
    name: Option<String>,
    /// What to give it when it is shown.
    size: Option<(i32, i32)>,
    hidden: bool,
}

/// What to do to toggle a scratchpad.
#[derive(Debug, PartialEq, Eq)]
pub enum Toggle<W> {
    Hide(W),
    Show(W, Option<(i32, i32)>),
    /// It has no windows.
    Empty,
}

impl<W> Default for Scratchpads<W> {
    fn default() -> Self {
        Self { pads: Vec::new() }
    }
}

impl<W: Clone + PartialEq> Scratchpads<W> {
    /// The hidden windows, which no workspace has.
    pub fn hidden(&self) -> impl Iterator<Item = &W> {
        let hidden = self.pads.iter().filter(|pad| pad.hidden);
        hidden.map(|pad| &pad.window)
    }

    pub fn is_hidden(&self, window: &W) -> bool {
        self.hidden().any(|other| other == window)
    }

    pub fn is_empty(&self, name: &str) -> bool {
        let mut pads = self.pads.iter();
        !pads.any(|pad| pad.name.as_deref() == Some(name))
    }

    /// Adds a window that is shown now.
    pub fn add(&mut self, window: W, name: Option<String>) {
        self.remove(&window);
        self.pads.push(Pad {
            window,
            name,
            size: None,
            hidden: false,
        });
    }

    pub fn remove(&mut self, window: &W) {
        self.pads.retain(|pad| pad.window != *window);
    }

    /// Hides a window, which gets this size when it is shown. It joins the
    /// scratchpad without a name if it is in none.
    pub fn hide(&mut self, window: W, size: Option<(i32, i32)>) {
        let index = self.pads.iter().position(|pad| pad.window == window);
        let name = index.and_then(|index| self.pads.remove(index).name);
        // At the end, so that each one gets its turn.
        self.pads.push(Pad {
            window,
            name,
            size,
            hidden: true,
        });
    }

    /// `is_here` tells whether the current workspace has a window.
    pub fn toggle(&mut self, name: Option<&str>, is_here: impl Fn(&W) -> bool) -> Toggle<W> {
        let of_name = |pad: &&mut Pad<W>| pad.name.as_deref() == name;
        let mut all = self.pads.iter_mut().filter(of_name);
        if let Some(pad) = all.find(|pad| !pad.hidden && is_here(&pad.window)) {
            return Toggle::Hide(pad.window.clone());
        }
        // Rather bring one from another workspace than show a second one.
        let mut all: Vec<_> = self.pads.iter_mut().filter(of_name).collect();
        all.sort_by_key(|pad| pad.hidden);
        match all.into_iter().next() {
            Some(pad) => {
                pad.hidden = false;
                Toggle::Show(pad.window.clone(), pad.size)
            }
            None => Toggle::Empty,
        }
    }
}

impl State {
    pub fn toggle_scratchpad(&mut self, name: Option<&str>) -> Result<(), String> {
        let command = match name.map(|name| self.config.scratchpads.get(name)) {
            Some(None) => {
                let name = name.unwrap_or_default();
                return Err(format!("the config has no scratchpad {name:?}"));
            }
            Some(Some(settings)) => Some(settings.command.clone()),
            None => None,
        };
        let workspace = self.workspaces.active();
        let is_here = |window: &Window| workspace.mode(window).is_some();
        match self.scratchpads.toggle(name, is_here) {
            Toggle::Hide(window) => self.hide(&window),
            Toggle::Show(window, size) => self.show(window, size),
            Toggle::Empty => match command.filter(|command| !command.is_empty()) {
                Some(command) => return self.run(Action::Spawn(command)),
                None => return Err("the scratchpad has no windows".to_owned()),
            },
        }
        Ok(())
    }

    pub fn move_to_scratchpad(&mut self) {
        if let Some(window) = self.workspaces.active().focused().cloned() {
            self.hide(&window);
        }
    }

    fn hide(&mut self, window: &Window) {
        self.close_slowly(window);
        // A tile gets a size of its own once it floats.
        let is_it = |placed: &&Placed| placed.window == *window && placed.mode == Mode::Floating;
        let size = self.placed().find(is_it).map(|p| (p.rect.w, p.rect.h));
        self.workspaces.remove(window);
        self.scratchpads.hide(window.clone(), size);
    }

    fn show(&mut self, window: Window, size: Option<(i32, i32)>) {
        // It can be on another workspace.
        self.workspaces.remove(&window);
        let area = self.area();
        let size = size.unwrap_or_else(|| large(area));
        let workspace = self.workspaces.active_mut();
        workspace.insert_floating_as(window.clone(), size, area);
        self.opening.push(window);
    }
}

/// Most of the screen, but clearly in front of something.
fn large(area: Rect) -> (i32, i32) {
    (area.w * 4 / 5, area.h * 9 / 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unnamed_ones_take_turns() {
        let mut pads = Scratchpads::default();
        assert_eq!(pads.toggle(None, |_: &u32| true), Toggle::Empty);
        pads.hide(1, Some((5, 5)));
        pads.hide(2, None);
        assert_eq!(pads.toggle(None, |_| true), Toggle::Show(1, Some((5, 5))));
        assert_eq!(pads.hidden().collect::<Vec<_>>(), [&2]);
        assert_eq!(pads.toggle(None, |_| true), Toggle::Hide(1));
        pads.hide(1, None);
        assert_eq!(pads.toggle(None, |_| true), Toggle::Show(2, None));
        pads.remove(&2);
        assert_eq!(pads.toggle(None, |_| true), Toggle::Show(1, None));
    }

    #[test]
    fn comes_from_another_workspace() {
        let mut pads = Scratchpads::default();
        pads.hide(1, None);
        pads.add(2, None);
        assert_eq!(pads.toggle(None, |_| false), Toggle::Show(2, None));
    }

    #[test]
    fn names_are_apart() {
        let mut pads = Scratchpads::default();
        pads.add(1, Some("notes".to_owned()));
        assert!(!pads.is_empty("notes") && pads.is_empty("music"));
        assert_eq!(pads.toggle(None, |_| true), Toggle::Empty);
        assert_eq!(pads.toggle(Some("notes"), |_| true), Toggle::Hide(1));
        // Hiding does not change the name.
        pads.hide(1, None);
        assert_eq!(pads.toggle(Some("notes"), |_| true), Toggle::Show(1, None));
    }
}
