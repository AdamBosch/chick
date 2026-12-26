//! All workspaces, of which one is shown.

use super::{LayoutKind, Options, Rect, Workspace};

#[derive(Debug, Clone)]
pub struct Workspaces<W> {
    /// Never empty.
    all: Vec<Workspace<W>>,
    active: usize,
    last: usize,
}

impl<W: Clone + PartialEq> Workspaces<W> {
    /// Makes a workspace for each layout, or one if there are none.
    pub fn new(kinds: &[LayoutKind], options: &Options) -> Self {
        let kinds = if kinds.is_empty() {
            &[LayoutKind::Tile]
        } else {
            kinds
        };
        Self {
            all: kinds
                .iter()
                .map(|&kind| Workspace::new(kind, options))
                .collect(),
            active: 0,
            last: 0,
        }
    }

    pub fn active(&self) -> &Workspace<W> {
        &self.all[self.active]
    }

    pub fn active_mut(&mut self) -> &mut Workspace<W> {
        &mut self.all[self.active]
    }

    /// Counted from 0.
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// The windows of all workspaces.
    pub fn windows(&self) -> impl Iterator<Item = &W> {
        self.all.iter().flat_map(Workspace::windows)
    }

    /// Does nothing if there is no such workspace.
    pub fn show(&mut self, index: usize) {
        if index != self.active && index < self.all.len() {
            self.last = self.active;
            self.active = index;
        }
    }

    /// The one that was shown before this one.
    pub fn last_index(&self) -> usize {
        self.last
    }

    /// The index of the next or previous one, around the ends.
    pub fn step_index(&self, forward: bool) -> usize {
        let by = if forward { 1 } else { self.all.len() - 1 };
        (self.active + by) % self.all.len()
    }

    /// Moves the focused window, and stays on the current workspace.
    pub fn move_focused_to(&mut self, index: usize, options: &Options) {
        if index == self.active || index >= self.all.len() {
            return;
        }
        if let Some(window) = self.active().focused().cloned() {
            let taken = self.active_mut().take(&window);
            if let Some(taken) = taken {
                self.all[index].put(taken, options);
            }
        }
    }

    /// The workspace that has this window.
    pub fn of_mut(&mut self, window: &W) -> Option<&mut Workspace<W>> {
        let mut all = self.all.iter_mut();
        all.find(|workspace| workspace.mode(window).is_some())
    }

    /// Returns whether the window was on one of them.
    pub fn remove(&mut self, window: &W) -> bool {
        self.all
            .iter_mut()
            .any(|workspace| workspace.remove(window))
    }

    /// Where a window would go if it was tiled now.
    pub fn preview(&self, window: W, area: Rect, options: &Options) -> Option<Rect> {
        let mut workspace = self.active().clone();
        workspace.insert(window.clone(), options);
        let mut places = workspace.arrange(area, options).into_iter();
        places
            .find(|place| place.window == window)
            .map(|place| place.rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            inner_gap: (0, 0),
            outer_gap: (0, 0),
            master_ratio: 0.5,
            new_is_master: true,
            column_width: 0.8,
            peek: 0,
        }
    }

    fn workspaces(count: usize) -> Workspaces<u32> {
        Workspaces::new(&vec![LayoutKind::Tile; count], &options())
    }

    #[test]
    fn there_is_always_one() {
        let mut one = workspaces(0);
        assert_eq!(one.step_index(false), 0);
        one.show(7);
        assert_eq!(one.active_index(), 0);
    }

    #[test]
    fn remembers_the_last_one() {
        let mut all = workspaces(9);
        all.show(3);
        all.show(3);
        assert_eq!(all.last_index(), 0);
        all.show(all.last_index());
        assert_eq!((all.active_index(), all.last_index()), (0, 3));
        assert_eq!(all.step_index(false), 8);
    }

    #[test]
    fn moves_windows_without_following() {
        let mut all = workspaces(2);
        all.active_mut().insert(1, &options());
        all.active_mut().insert(2, &options());
        all.move_focused_to(1, &options());
        all.move_focused_to(5, &options());
        assert_eq!(all.active().windows().collect::<Vec<_>>(), [&1]);
        assert_eq!(all.windows().count(), 2);
        all.show(1);
        assert_eq!(all.active().focused(), Some(&2));
        assert!(all.remove(&1));
        assert!(!all.remove(&1));
    }

    #[test]
    fn preview_changes_nothing() {
        let mut all = workspaces(1);
        all.active_mut().insert(1, &options());
        let area = Rect::new(0, 0, 100, 50);
        assert_eq!(
            all.preview(2, area, &options()),
            Some(Rect::new(0, 0, 50, 50))
        );
        assert_eq!(all.windows().count(), 1);
    }
}
