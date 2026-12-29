//! Windows that are hidden until they are needed.

use chick_ipc::Action;
use smithay::desktop::Window;

use crate::layout::{Mode, Rect, Taken};
use crate::screen::Placed;
use crate::state::State;

/// The windows that belong to a scratchpad, hidden or not. `W` is as in
/// [`crate::layout`].
#[derive(Debug)]
pub struct Scratchpads<W> {
    /// The hidden ones are in the order they get shown.
    pads: Vec<Pad<W>>,
}

#[derive(Debug)]
struct Pad<W> {
    window: W,
    /// The one from the config, or the one without a name.
    name: Option<String>,
    /// What to give it when it is shown.
    size: Option<(i32, i32)>,
    /// How it was before, if it was hidden once.
    home: Option<Taken<W>>,
    hidden: bool,
}

/// A window that leaves its scratchpad.
#[derive(Debug)]
pub struct Restored<W> {
    pub window: W,
    pub home: Option<Taken<W>>,
    pub hidden: bool,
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
            home: None,
            hidden: false,
        });
    }

    pub fn remove(&mut self, window: &W) {
        self.pads.retain(|pad| pad.window != *window);
    }

    /// Hides a window, which gets this size when it is shown, and becomes what it was
    /// in `home` when it is restored. It joins the scratchpad without a name if it is
    /// in none.
    pub fn hide(&mut self, window: W, size: Option<(i32, i32)>, home: Option<Taken<W>>) {
        let index = self.pads.iter().position(|pad| pad.window == window);
        let old = index.map(|index| self.pads.remove(index));
        let (name, before) = old.map_or((None, None), |pad| (pad.name, pad.home));
        // A tile only floats because it is in a scratchpad.
        let home = before.filter(Taken::is_tile).or(home);
        // At the end, so that each one gets its turn.
        self.pads.push(Pad {
            window,
            name,
            size,
            home,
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

    /// Takes a window out of the scratchpad without a name: the one that is shown on
    /// the current workspace, or else the one that was hidden last.
    pub fn restore(&mut self, is_here: impl Fn(&W) -> bool) -> Option<Restored<W>> {
        let find = |wanted: &dyn Fn(&Pad<W>) -> bool| {
            let mut pads = self.pads.iter();
            pads.rposition(|pad| pad.name.is_none() && wanted(pad))
        };
        let index = find(&|pad| !pad.hidden && is_here(&pad.window))
            .or_else(|| find(&|pad| pad.hidden))
            // Shown on another workspace.
            .or_else(|| find(&|_| true))?;
        let pad = self.pads.remove(index);
        Some(Restored {
            window: pad.window,
            home: pad.home,
            hidden: pad.hidden,
        })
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

    /// Puts a window back among the others, on the current workspace.
    pub fn restore_from_scratchpad(&mut self) -> Result<(), String> {
        let workspace = self.workspaces.active();
        let is_here = |window: &Window| workspace.mode(window).is_some();
        let Some(restored) = self.scratchpads.restore(is_here) else {
            return Err("the scratchpad has no windows".to_owned());
        };
        let Restored {
            window,
            home,
            hidden,
        } = restored;
        // What is shown can have changed since it was hidden.
        let now = self.workspaces.take(&window);
        let floats = now.as_ref().is_some_and(|now| !now.is_tile());
        let home = home.filter(|home| hidden || (floats && home.is_tile()));
        if let Some(taken) = home.or(now) {
            let workspace = self.workspaces.active_mut();
            workspace.put(taken, &self.options);
        }
        if hidden {
            self.opening.push(window);
        }
        Ok(())
    }

    fn hide(&mut self, window: &Window) {
        self.close_slowly(window);
        // A tile gets a size of its own once it floats.
        let is_it = |placed: &&Placed| placed.window == *window && placed.mode == Mode::Floating;
        let size = self.placed().find(is_it).map(|p| (p.rect.w, p.rect.h));
        let home = self.workspaces.take(window);
        self.scratchpads.hide(window.clone(), size, home);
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
    use crate::layout::{LayoutKind, Options, Workspace};

    #[test]
    fn unnamed_ones_take_turns() {
        let mut pads = Scratchpads::default();
        assert_eq!(pads.toggle(None, |_: &u32| true), Toggle::Empty);
        pads.hide(1, Some((5, 5)), None);
        pads.hide(2, None, None);
        assert_eq!(pads.toggle(None, |_| true), Toggle::Show(1, Some((5, 5))));
        assert_eq!(pads.hidden().collect::<Vec<_>>(), [&2]);
        assert_eq!(pads.toggle(None, |_| true), Toggle::Hide(1));
        pads.hide(1, None, None);
        assert_eq!(pads.toggle(None, |_| true), Toggle::Show(2, None));
        pads.remove(&2);
        assert_eq!(pads.toggle(None, |_| true), Toggle::Show(1, None));
    }

    #[test]
    fn comes_from_another_workspace() {
        let mut pads = Scratchpads::default();
        pads.hide(1, None, None);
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
        pads.hide(1, None, None);
        assert_eq!(pads.toggle(Some("notes"), |_| true), Toggle::Show(1, None));
    }

    /// What a workspace gives for a window.
    fn taken(window: u32, floating: bool) -> Taken<u32> {
        let options = Options {
            inner_gap: (0, 0),
            outer_gap: (0, 0),
            master_ratio: 0.5,
            new_is_master: true,
            column_width: 0.8,
            peek: 0,
        };
        let mut workspace = Workspace::new(LayoutKind::Tile, &options);
        match floating {
            true => workspace.insert_floating_as(window, (5, 5), Rect::new(0, 0, 100, 100)),
            false => workspace.insert(window, &options),
        }
        workspace.take(&window).unwrap()
    }

    #[test]
    fn restores_the_one_that_is_shown_and_then_the_last() {
        let mut pads = Scratchpads::default();
        assert!(pads.restore(|_: &u32| true).is_none());
        pads.add(9, Some("notes".to_owned()));
        for window in 1..=3 {
            pads.hide(window, None, Some(taken(window, false)));
        }
        assert_eq!(pads.toggle(None, |_| true), Toggle::Show(1, None));
        let mut restore = |here| {
            let restored = pads.restore(|_| here)?;
            Some((restored.window, restored.hidden))
        };
        // One that is shown elsewhere has to wait.
        assert_eq!(restore(false), Some((3, true)));
        assert_eq!(restore(true), Some((1, false)));
        assert_eq!(restore(true), Some((2, true)));
        // Those with a name stay.
        assert_eq!(restore(true), None);
        assert!(!pads.is_empty("notes"));
    }

    #[test]
    fn remembers_that_it_was_a_tile() {
        for was_tile in [true, false] {
            let mut pads = Scratchpads::default();
            pads.hide(1, None, Some(taken(1, !was_tile)));
            assert_eq!(pads.toggle(None, |_| true), Toggle::Show(1, None));
            // It floats while it is shown.
            pads.hide(1, None, Some(taken(1, true)));
            let home = pads.restore(|_| true).unwrap().home.unwrap();
            assert_eq!(home.is_tile(), was_tile);
        }
    }
}
