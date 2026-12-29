//! All workspaces, and which outputs show them.
//!
//! Every workspace has a number, whatever output it is on. An output shows one,
//! and one of those has the focus. Outputs are known by their name, because they
//! come and go.

use super::{LayoutKind, Options, Rect, Taken, Workspace};

#[derive(Debug, Clone)]
pub struct Workspaces<W> {
    /// Never empty.
    all: Vec<Entry<W>>,
    /// In the order they were connected.
    outputs: Vec<Shown>,
    /// The one with the focus. An output shows it, unless there are none.
    current: usize,
    last: usize,
    /// For when there are more outputs than workspaces.
    empty: Workspace<W>,
}

#[derive(Debug, Clone)]
struct Entry<W> {
    workspace: Workspace<W>,
    /// The output it belongs to, according to the config.
    home: Option<String>,
    /// The output that showed it last.
    output: Option<String>,
}

#[derive(Debug, Clone)]
struct Shown {
    output: String,
    index: usize,
}

/// What a bar shows of a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Whether an output shows it.
    pub active: bool,
    pub empty: bool,
    pub output: Option<String>,
}

impl<W: Clone + PartialEq> Workspaces<W> {
    /// Makes a workspace for each layout, or one if there are none. `homes` are
    /// the outputs that some belong to.
    pub fn new(kinds: &[LayoutKind], homes: &[Option<String>], options: &Options) -> Self {
        let entry = |(index, &kind): (usize, &LayoutKind)| Entry {
            workspace: Workspace::new(kind, options),
            home: homes.get(index).cloned().flatten(),
            output: None,
        };
        let kinds = match kinds {
            [] => &[LayoutKind::Tile],
            kinds => kinds,
        };
        Self {
            all: kinds.iter().enumerate().map(entry).collect(),
            outputs: Vec::new(),
            current: 0,
            last: 0,
            empty: Workspace::new(kinds[0], options),
        }
    }

    pub fn active(&self) -> &Workspace<W> {
        &self.all[self.current].workspace
    }

    pub fn active_mut(&mut self) -> &mut Workspace<W> {
        &mut self.all[self.current].workspace
    }

    /// Counted from 0.
    pub fn active_index(&self) -> usize {
        self.current
    }

    /// In order.
    pub fn all(&self) -> impl Iterator<Item = &Workspace<W>> {
        self.all.iter().map(|entry| &entry.workspace)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut Workspace<W>> {
        self.all.get_mut(index).map(|entry| &mut entry.workspace)
    }

    pub fn all_mut(&mut self) -> impl Iterator<Item = &mut Workspace<W>> {
        self.all.iter_mut().map(|entry| &mut entry.workspace)
    }

    /// Follows a new config, which works like [`Self::new`]. Windows of workspaces
    /// that are gone move to the last one. Outputs go on showing the same ones, if
    /// they still can.
    pub fn reconfigure(
        &mut self,
        kinds: &[LayoutKind],
        homes: &[Option<String>],
        options: &Options,
    ) {
        let fresh = Self::new(kinds, homes, options);
        let count = fresh.all.len();
        for index in count..self.all.len() {
            let windows: Vec<W> = self.all[index].workspace.windows().cloned().collect();
            for window in windows {
                self.transfer(&window, count - 1, options);
            }
        }
        self.all.truncate(count);
        for (index, entry) in fresh.all.into_iter().enumerate() {
            match self.all.get_mut(index) {
                Some(old) => old.home = entry.home,
                None => self.all.push(entry),
            }
        }
        self.empty = fresh.empty;

        let focused = self.focused_output().map(str::to_owned);
        let before = self.outputs.clone();
        // Follow the windows.
        if self.shown_on(count - 1).is_none() {
            let mut outputs = self.outputs.iter_mut();
            if let Some(shown) = outputs.find(|shown| shown.index >= count) {
                shown.index = count - 1;
            }
        }
        let connected = |name: &String| before.iter().any(|shown| shown.output == *name);
        let all = &self.all;
        self.outputs.retain(|shown| {
            all.get(shown.index).is_some_and(|entry| {
                let home = entry.home.as_ref();
                home.is_none_or(|home| *home == shown.output || !connected(home))
            })
        });
        self.last = self.last.min(count - 1);
        self.current = self.current.min(count - 1);
        for shown in &before {
            self.add_output(&shown.output);
        }
        // The first one takes the workspaces of outputs that are gone.
        let position = |shown: &Shown| before.iter().position(|b| b.output == shown.output);
        self.outputs.sort_by_key(position);
        if let Some(index) = focused.and_then(|output| self.index_on(&output)) {
            self.current = index;
        }
    }

    /// The windows of all workspaces.
    pub fn windows(&self) -> impl Iterator<Item = &W> {
        self.all.iter().flat_map(|entry| entry.workspace.windows())
    }

    /// The windows of all workspaces that are on an output, shown or not.
    pub fn windows_on(&self, output: &str) -> impl Iterator<Item = &W> {
        let all = self.all.iter().enumerate();
        let here = all.filter(move |(index, _)| self.output_of(*index) == Some(output));
        here.flat_map(|(_, entry)| entry.workspace.windows())
    }

    /// One for each workspace, in order.
    pub fn statuses(&self) -> Vec<Status> {
        let all = self.all.iter().enumerate();
        all.map(|(index, entry)| Status {
            active: self.shown_on(index).is_some(),
            empty: entry.is_empty(),
            output: self.output_of(index).map(str::to_owned),
        })
        .collect()
    }

    /// The output with the focus.
    pub fn focused_output(&self) -> Option<&str> {
        self.shown_on(self.current)
    }

    /// The output that shows a window.
    pub fn output_with(&self, window: &W) -> Option<&str> {
        let mut all = self.all.iter();
        self.shown_on(all.position(|entry| entry.has(window))?)
    }

    /// The workspace that an output shows, and whether it has the focus.
    pub fn on_mut(&mut self, output: &str) -> Option<(&mut Workspace<W>, bool)> {
        let index = self.index_on(output)?;
        Some((&mut self.all[index].workspace, index == self.current))
    }

    /// The workspace that an output shows, counted from 0.
    pub fn index_on(&self, output: &str) -> Option<usize> {
        let mut outputs = self.outputs.iter();
        let shown = outputs.find(|shown| shown.output == output)?;
        Some(shown.index)
    }

    fn shown_on(&self, index: usize) -> Option<&str> {
        let mut outputs = self.outputs.iter();
        let shown = outputs.find(|shown| shown.index == index)?;
        Some(&shown.output)
    }

    /// Returns the name if it is connected.
    fn connected<'a>(&self, output: Option<&'a String>) -> Option<&'a str> {
        let output = output?;
        self.index_on(output).map(|_| output.as_str())
    }

    /// The output a workspace is on, even if that shows another one.
    fn output_of(&self, index: usize) -> Option<&str> {
        let entry = &self.all[index];
        self.connected(entry.home.as_ref())
            .or_else(|| self.connected(entry.output.as_ref()))
            .or_else(|| self.outputs.first().map(|shown| shown.output.as_str()))
    }

    /// The output where a workspace would open. An empty one without a home can
    /// open anywhere.
    fn target(&self, index: usize) -> Option<&str> {
        let entry = &self.all[index];
        let free = entry.is_empty() && self.shown_on(index).is_none();
        if free && self.connected(entry.home.as_ref()).is_none() {
            self.focused_output()
        } else {
            self.output_of(index)
        }
    }

    pub fn add_output(&mut self, output: &str) {
        if self.index_on(output).is_some() {
            return;
        }
        let index = self.pick(output);
        self.outputs.push(Shown {
            output: output.to_owned(),
            index,
        });
        self.all[index].output = Some(output.to_owned());

        // Others may show a workspace that is at home here.
        for position in 0..self.outputs.len() - 1 {
            let Shown {
                output: other,
                index: old,
            } = self.outputs[position].clone();
            if old != index && self.all[old].home.as_deref() != Some(output) {
                continue;
            }
            // Not taken by any output while looking for another one.
            self.outputs[position].index = usize::MAX;
            let new = self.pick(&other);
            self.outputs[position].index = new;
            self.all[new].output = Some(other);
        }
        if self.shown_on(self.current).is_none() {
            self.current = index;
        }
    }

    /// Its workspaces keep their windows, and can be opened on another output.
    /// They return when it does.
    pub fn remove_output(&mut self, output: &str) {
        self.outputs.retain(|shown| shown.output != output);
        if let Some(first) = self.outputs.first()
            && self.shown_on(self.current).is_none()
        {
            self.current = first.index;
        }
    }

    /// Chooses what a new output shows: one of its own workspaces, or any that is
    /// free.
    fn pick(&mut self, output: &str) -> usize {
        let is = |name: &Option<String>| name.as_deref() == Some(output);
        let rank = |(index, entry): (usize, &Entry<W>)| {
            let at_home = is(&entry.home);
            let away = self.connected(entry.home.as_ref()).is_some();
            let shown = self.shown_on(index).is_some();
            if (shown || away) && !at_home {
                return None;
            }
            let was_here = is(&entry.output);
            let used = !entry.is_empty();
            // The largest one wins, and then the first.
            let rank = (at_home, was_here, was_here && used, !used || at_home);
            Some((rank, std::cmp::Reverse(index)))
        };
        let best = self.all.iter().enumerate().filter_map(rank).max();
        best.map(|(_, std::cmp::Reverse(index))| index)
            .unwrap_or_else(|| {
                self.all.push(Entry {
                    workspace: self.empty.clone(),
                    home: None,
                    output: None,
                });
                self.all.len() - 1
            })
    }

    fn set_current(&mut self, index: usize) {
        if index != self.current {
            self.last = self.current;
            self.current = index;
        }
    }

    /// Shows a workspace on its output, and focuses it. Does nothing if there is
    /// no such workspace.
    pub fn show(&mut self, index: usize) {
        if index >= self.all.len() {
            return;
        }
        if self.shown_on(index).is_none()
            && let Some(target) = self.target(index).map(str::to_owned)
        {
            let mut outputs = self.outputs.iter_mut();
            if let Some(shown) = outputs.find(|shown| shown.output == target) {
                shown.index = index;
            }
            self.all[index].output = Some(target);
        }
        self.set_current(index);
    }

    /// Focuses what an output shows.
    pub fn focus_output(&mut self, output: &str) {
        if let Some(index) = self.index_on(output) {
            self.set_current(index);
        }
    }

    /// Focuses a window, if an output shows it. Returns whether it does.
    pub fn focus_window(&mut self, window: &W) -> bool {
        let Some(output) = self.output_with(window).map(str::to_owned) else {
            return false;
        };
        self.focus_output(&output);
        self.active_mut().focus(window)
    }

    /// Shows the workspace of a window, and focuses the window. Returns whether there is
    /// one.
    pub fn show_window(&mut self, window: &W) -> bool {
        let Some(index) = self.all.iter().position(|entry| entry.has(window)) else {
            return false;
        };
        self.show(index);
        self.active_mut().focus(window)
    }

    /// The one that had the focus before this one.
    pub fn last_index(&self) -> usize {
        self.last
    }

    /// The index of the next or previous one on this output, around the ends.
    pub fn step_index(&self, forward: bool) -> usize {
        self.step_where(forward, |_| true)
    }

    /// The same, but only those with windows. The current one if there are no others.
    pub fn step_used_index(&self, forward: bool) -> usize {
        self.step_where(forward, |entry| !entry.is_empty())
    }

    fn step_where(&self, forward: bool, wanted: impl Fn(&Entry<W>) -> bool) -> usize {
        let focused = self.focused_output();
        let count = self.all.len();
        let by = |step: usize| match forward {
            true => (self.current + step) % count,
            false => (self.current + count - step) % count,
        };
        let mut others = (1..count).map(by);
        others
            .find(|&index| self.target(index) == focused && wanted(&self.all[index]))
            .unwrap_or(self.current)
    }

    /// Moves the focused window, and stays on the current workspace.
    pub fn move_focused_to(&mut self, index: usize, options: &Options) {
        if let Some(window) = self.active().focused().cloned() {
            self.transfer(&window, index, options);
        }
    }

    /// Moves the focused window, and goes to its new workspace. Does nothing if
    /// there is no window.
    pub fn follow_focused_to(&mut self, index: usize, options: &Options) {
        if let Some(window) = self.active().focused().cloned() {
            // Before the window is there, because an empty one can open here.
            self.show(index);
            self.transfer(&window, index, options);
        }
    }

    /// Moves a window to what an output shows, and focuses it there.
    pub fn move_to_output(&mut self, window: &W, output: &str, options: &Options) {
        if let Some(index) = self.index_on(output) {
            self.transfer(window, index, options);
            self.set_current(index);
        }
    }

    fn transfer(&mut self, window: &W, index: usize, options: &Options) {
        let from = self.all.iter().position(|entry| entry.has(window));
        let Some(from) = from.filter(|&from| from != index && index < self.all.len()) else {
            return;
        };
        if let Some(taken) = self.all[from].workspace.take(window) {
            self.all[index].workspace.put(taken, options);
        }
    }

    /// The workspace that has this window.
    pub fn of_mut(&mut self, window: &W) -> Option<&mut Workspace<W>> {
        let mut all = self.all.iter_mut();
        let entry = all.find(|entry| entry.has(window))?;
        Some(&mut entry.workspace)
    }

    /// Takes a window off its workspace, to put it on one later.
    pub fn take(&mut self, window: &W) -> Option<Taken<W>> {
        self.of_mut(window)?.take(window)
    }

    /// Returns whether the window was on one of them.
    pub fn remove(&mut self, window: &W) -> bool {
        let mut all = self.all.iter_mut();
        all.any(|entry| entry.workspace.remove(window))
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

impl<W: Clone + PartialEq> Entry<W> {
    fn has(&self, window: &W) -> bool {
        self.workspace.mode(window).is_some()
    }

    fn is_empty(&self) -> bool {
        self.workspace.windows().next().is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Full, Mode};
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

    /// With one output.
    fn workspaces(count: usize) -> Workspaces<u32> {
        let mut all = Workspaces::new(&vec![LayoutKind::Tile; count], &[], &options());
        all.add_output("A");
        all
    }

    /// The first is at home on B, the others on A.
    fn at_home(count: usize) -> Workspaces<u32> {
        let homes: Vec<_> = (0..count)
            .map(|index| Some(if index == 0 { "B" } else { "A" }.to_owned()))
            .collect();
        Workspaces::new(&vec![LayoutKind::Tile; count], &homes, &options())
    }

    /// The index each output shows.
    fn shown(all: &Workspaces<u32>) -> Vec<(&str, usize)> {
        let outputs = all.outputs.iter();
        outputs.map(|s| (s.output.as_str(), s.index)).collect()
    }

    #[test]
    fn there_is_always_one() {
        let mut one = workspaces(0);
        assert_eq!(one.step_index(false), 0);
        one.show(7);
        assert_eq!(one.active_index(), 0);
    }

    #[test]
    fn steps_can_skip_empty_ones() {
        let options = options();
        let mut all = workspaces(9);
        // Nowhere to go, also from one that is empty itself.
        assert_eq!(all.step_used_index(true), 0);
        for index in [2, 6] {
            all.get_mut(index).unwrap().insert(index as u32, &options);
        }
        assert_eq!(all.step_used_index(true), 2);
        assert_eq!(all.step_index(true), 1);
        all.show(2);
        assert_eq!(all.step_used_index(true), 6);
        all.show(6);
        assert_eq!(all.step_used_index(false), 2);
        // Around the end.
        assert_eq!(all.step_used_index(true), 2);
    }

    #[test]
    fn steps_to_used_ones_stay_on_the_output() {
        let options = options();
        let mut all = at_home(4);
        all.add_output("A");
        all.add_output("B");
        all.focus_output("A");
        all.get_mut(0).unwrap().insert(1, &options);
        assert_eq!(all.step_used_index(false), all.active_index());
        all.get_mut(3).unwrap().insert(2, &options);
        assert_eq!(all.step_used_index(false), 3);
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
    fn follows_windows() {
        let mut all = workspaces(3);
        // Without a window, there is nothing to follow.
        all.follow_focused_to(1, &options());
        assert_eq!(all.active_index(), 0);
        all.active_mut().insert(1, &options());
        all.show(1);
        all.active_mut().insert(2, &options());
        all.follow_focused_to(0, &options());
        assert_eq!((all.active_index(), all.last_index()), (0, 1));
        assert_eq!(all.active().focused(), Some(&2));
        assert_eq!(all.active().windows().count(), 2);
        // Nowhere else to go.
        all.follow_focused_to(0, &options());
        all.follow_focused_to(5, &options());
        assert_eq!((all.active_index(), all.last_index()), (0, 1));
        assert_eq!(all.active().windows().count(), 2);
    }

    #[test]
    fn goes_to_a_window_on_any_workspace() {
        let options = options();
        let mut all = at_home(4);
        all.add_output("A");
        all.add_output("B");
        all.focus_output("A");
        for (index, window) in [(0, 1), (1, 2), (3, 3), (3, 4)] {
            all.get_mut(index).unwrap().insert(window, &options);
        }
        let here = |all: &Workspaces<u32>, output| {
            let mut windows: Vec<u32> = all.windows_on(output).copied().collect();
            windows.sort();
            windows
        };
        assert_eq!(here(&all, "A"), [2, 3, 4]);
        assert_eq!(here(&all, "B"), [1]);
        let before = all.active_index();
        assert!(all.show_window(&3));
        assert_eq!((all.active_index(), all.last_index()), (3, before));
        assert_eq!(all.active().focused(), Some(&3));
        // Also when that is on another output.
        assert!(all.show_window(&1));
        assert_eq!(all.focused_output(), Some("B"));
        assert!(!all.show_window(&9));
        assert_eq!(all.active_index(), 0);
    }

    #[test]
    fn choosing_keeps_a_window_fullscreen_unless_it_would_hide_the_choice() {
        let options = options();
        let mut all = workspaces(2);
        let other = all.get_mut(1).unwrap();
        other.insert(1, &options);
        other.insert(2, &options);
        other.set_full(&2, Some(Full::Fullscreen));
        assert!(all.show_window(&2));
        let full = Some(Mode::Full(Full::Fullscreen));
        assert_eq!(all.active().mode(&2), full);
        assert!(all.show_window(&1));
        assert_eq!(all.active().mode(&2), Some(Mode::Tiled));
    }

    #[test]
    fn follows_windows_across_outputs() {
        let mut all = workspaces(4);
        all.add_output("B");
        all.focus_output("B");
        all.active_mut().insert(1, &options());
        // An empty workspace opens where the focus is.
        all.follow_focused_to(2, &options());
        assert_eq!(shown(&all), [("A", 0), ("B", 2)]);
        assert_eq!(all.output_with(&1), Some("B"));
        // One that is shown stays on its output.
        all.follow_focused_to(0, &options());
        assert_eq!(shown(&all), [("A", 0), ("B", 2)]);
        assert_eq!(all.focused_output(), Some("A"));
        assert_eq!(all.active().focused(), Some(&1));
    }

    #[test]
    fn a_new_config_keeps_windows_and_outputs() {
        let kinds = |count| vec![LayoutKind::Tile; count];
        let home = |name: &str| Some(name.to_owned());
        let mut all = workspaces(3);
        all.add_output("B");
        all.show(2);
        all.active_mut().insert(1, &options());
        all.reconfigure(&kinds(2), &[], &options());
        assert_eq!(all.all().map(|w| w.windows().count()).sum::<usize>(), 1);
        assert_eq!(all.of_mut(&1).map(|w| w.windows().count()), Some(1));

        let mut single = workspaces(4);
        single.show(3);
        single.reconfigure(&kinds(2), &[], &options());
        assert_eq!(shown(&single), [("A", 1)]);

        // Both outputs have to swap now.
        all.reconfigure(&kinds(2), &[home("B"), home("A")], &options());
        assert_eq!(shown(&all), [("A", 1), ("B", 0)]);
        all.reconfigure(&kinds(5), &[home("B"), home("A")], &options());
        assert_eq!(shown(&all), [("A", 1), ("B", 0)]);
        assert_eq!(all.all().count(), 5);
        assert!(all.focused_output().is_some());
    }

    #[test]
    fn statuses_say_what_is_shown_and_used() {
        let mut all = workspaces(3);
        all.active_mut().insert(1, &options());
        all.show(1);
        let statuses: Vec<_> = all.statuses().iter().map(|s| (s.active, s.empty)).collect();
        assert_eq!(statuses, [(false, false), (true, true), (false, true)]);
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

    #[test]
    fn workspaces_go_to_their_home() {
        for order in [["A", "B"], ["B", "A"]] {
            let mut all = at_home(4);
            for output in order {
                all.add_output(output);
            }
            let mut result = shown(&all);
            result.sort_unstable();
            assert_eq!(result, [("A", 1), ("B", 0)]);
            // Showing one moves the focus, and leaves the other output alone.
            all.show(3);
            assert_eq!(all.focused_output(), Some("A"));
            all.show(0);
            assert_eq!(all.focused_output(), Some("B"));
            // There is no other one on B.
            assert_eq!(all.step_index(true), 0);
            all.focus_output("A");
            assert_eq!(all.active_index(), 3);
            assert_eq!(all.step_index(true), 1);
        }
    }

    #[test]
    fn workspaces_survive_without_their_output() {
        let mut all = at_home(3);
        all.add_output("A");
        all.add_output("B");
        all.show(0);
        all.active_mut().insert(7, &options());
        all.remove_output("B");
        assert_eq!((all.focused_output(), all.active_index()), (Some("A"), 1));
        assert_eq!(all.output_with(&7), None);
        assert_eq!(all.statuses()[0].output.as_deref(), Some("A"));
        // It can be opened on the other one meanwhile, and goes back later.
        all.show(0);
        assert_eq!(shown(&all), [("A", 0)]);
        all.add_output("B");
        assert_eq!(shown(&all), [("A", 1), ("B", 0)]);
        assert_eq!(all.output_with(&7), Some("B"));

        // All of them can be gone for a while.
        all.remove_output("A");
        all.remove_output("B");
        assert_eq!(all.focused_output(), None);
        all.active_mut().insert(8, &options());
        all.show(2);
        all.add_output("A");
        assert_eq!(all.windows().count(), 2);
        assert!(all.focused_output().is_some());
    }

    #[test]
    fn free_workspaces_open_where_the_focus_is() {
        let mut all = workspaces(4);
        all.add_output("B");
        assert_eq!(shown(&all), [("A", 0), ("B", 1)]);
        all.focus_output("B");
        all.show(2);
        all.active_mut().insert(1, &options());
        // Now that it is used, it stays there.
        all.show(3);
        all.focus_output("A");
        all.show(2);
        assert_eq!(all.focused_output(), Some("B"));
        // One that is shown elsewhere is only focused.
        all.show(0);
    }

    #[test]
    fn there_can_be_more_outputs_than_workspaces() {
        let mut all = workspaces(1);
        all.add_output("B");
        all.add_output("B");
        assert_eq!(shown(&all), [("A", 0), ("B", 1)]);
        assert_eq!(all.statuses().len(), 2);
    }

    #[test]
    fn windows_move_between_outputs() {
        let mut all = workspaces(2);
        all.add_output("B");
        all.active_mut().insert(1, &options());
        all.active_mut().insert(2, &options());
        all.move_to_output(&1, "B", &options());
        assert_eq!(
            (all.output_with(&1), all.focused_output()),
            (Some("B"), Some("B"))
        );
        assert!(all.focus_window(&2));
        assert_eq!(all.focused_output(), Some("A"));
        assert!(!all.focus_window(&9));
    }
}
