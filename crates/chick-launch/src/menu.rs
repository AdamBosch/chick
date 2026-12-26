//! What can be chosen, and what is chosen now. Knows nothing about drawing.

use std::cmp::Ordering;
use std::ops::Range;

use crate::input::Input;
use crate::matching::{Matcher, Pattern, Quality};

#[derive(Debug, Clone, Default)]
pub struct Item {
    pub title: String,
    /// More to search in.
    pub extra: Vec<String>,
    /// A name or a path. Empty for none.
    pub icon: String,
    /// How often it is used.
    pub usage: f64,
}

struct Found {
    item: usize,
    quality: Quality,
}

pub struct Menu {
    items: Vec<Item>,
    pub input: Input,
    pattern: Pattern,
    matcher: Matcher,
    /// The best first.
    found: Vec<Found>,
    /// Positions in `found`.
    selected: usize,
    top: usize,
    lines: usize,
}

impl Menu {
    /// `lines` is how many are visible at once.
    pub fn new(lines: usize) -> Self {
        Self {
            items: Vec::new(),
            input: Input::default(),
            pattern: Pattern::default(),
            matcher: Matcher::default(),
            found: Vec::new(),
            selected: 0,
            top: 0,
            lines: lines.max(1),
        }
    }

    pub fn add(&mut self, items: impl IntoIterator<Item = Item>) {
        let first = self.items.len();
        self.items.extend(items);
        let selected = self.selected().filter(|_| self.selected > 0);
        self.search(first);
        if let Some(selected) = selected {
            // Stay on what the user went to.
            let place = self.found.iter().position(|found| found.item == selected);
            self.select(place.unwrap_or(0));
        }
    }

    /// Call it after changes to `input`.
    pub fn update(&mut self) {
        self.pattern = Pattern::new(self.input.text());
        self.found.clear();
        (self.selected, self.top) = (0, 0);
        self.search(0);
    }

    /// Adds the items from `first` on that fit.
    fn search(&mut self, first: usize) {
        for (item, content) in self.items.iter().enumerate().skip(first) {
            let quality = (self.matcher).quality(&self.pattern, &content.title, &content.extra);
            self.found
                .extend(quality.map(|quality| Found { item, quality }));
        }
        let items = &self.items;
        self.found.sort_by(|a, b| {
            let group = |found: &Found| found.quality.kind.group();
            let usage = |found: &Found| items[found.item].usage;
            (group(b).cmp(&group(a)))
                .then(usage(b).partial_cmp(&usage(a)).unwrap_or(Ordering::Equal))
                .then(b.quality.cmp(&a.quality))
                .then(a.item.cmp(&b.item))
        });
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn found(&self) -> usize {
        self.found.len()
    }

    /// The index of the selected item, in the order they were added.
    pub fn selected(&self) -> Option<usize> {
        self.found.get(self.selected).map(|found| found.item)
    }

    pub fn is_selected(&self, place: usize) -> bool {
        place == self.selected
    }

    /// The places that are visible.
    pub fn visible(&self) -> Range<usize> {
        self.top..(self.top + self.lines).min(self.found.len())
    }

    /// What is at a place, with which characters of its title to highlight.
    pub fn at(&mut self, place: usize) -> Option<(&Item, Vec<bool>)> {
        let item = &self.items[self.found.get(place)?.item];
        let marks = if self.pattern.is_empty() {
            Vec::new()
        } else {
            self.matcher.marks(&self.pattern, &item.title)
        };
        Some((item, marks))
    }

    /// Selects a place, and makes it visible.
    pub fn select(&mut self, place: usize) {
        self.selected = place.min(self.found.len().saturating_sub(1));
        let highest = (self.selected + 1).saturating_sub(self.lines);
        self.top = self.top.clamp(highest, self.selected);
    }

    /// To the next one, or from the last to the first.
    pub fn next(&mut self) {
        let next = self.selected + 1;
        self.select(if next < self.found.len() { next } else { 0 });
    }

    pub fn previous(&mut self) {
        self.select(match self.selected {
            0 => usize::MAX,
            place => place - 1,
        });
    }

    pub fn page_down(&mut self) {
        self.select(self.selected.saturating_add(self.lines));
    }

    pub fn page_up(&mut self) {
        self.select(self.selected.saturating_sub(self.lines));
    }

    pub fn first(&mut self) {
        self.select(0);
    }

    pub fn last(&mut self) {
        self.select(usize::MAX);
    }

    /// Moves the view, down if positive. The selection stays visible.
    pub fn scroll(&mut self, by: isize) {
        let lowest = self.found.len().saturating_sub(self.lines);
        self.top = self.top.saturating_add_signed(by).min(lowest);
        let visible = self.visible();
        if !visible.is_empty() {
            self.selected = self.selected.clamp(visible.start, visible.end - 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(titles: &[&str]) -> Menu {
        let mut menu = Menu::new(3);
        menu.add(titles.iter().map(|&title| item(title, 0.0)));
        menu
    }

    fn item(title: &str, usage: f64) -> Item {
        Item {
            title: title.into(),
            usage,
            ..Item::default()
        }
    }

    fn found(menu: &Menu) -> Vec<&str> {
        let found = menu.found.iter();
        found.map(|found| &*menu.items[found.item].title).collect()
    }

    fn search(menu: &mut Menu, query: &str) {
        menu.input = Input::default();
        menu.input.insert(query);
        menu.update();
    }

    #[test]
    fn sorts_by_fit_and_then_by_order() {
        let mut menu = menu(&["xaxb", "zab", "b ab", "ab", "c ab", "no", "abc"]);
        assert_eq!(found(&menu).len(), 7);
        search(&mut menu, "ab");
        let expected = ["ab", "abc", "b ab", "c ab", "zab", "xaxb"];
        assert_eq!(found(&menu), expected);
        search(&mut menu, "nothing");
        assert_eq!((menu.found(), menu.selected()), (0, None));
        assert!(menu.visible().is_empty());
        search(&mut menu, "");
        assert_eq!(found(&menu)[0], "xaxb");
    }

    #[test]
    fn what_is_used_more_comes_first() {
        let mut menu = Menu::new(3);
        menu.add([
            item("Files", 0.0),
            item("My Files", 2.0),
            item("Profile", 9.0),
        ]);
        assert_eq!(found(&menu), ["Profile", "My Files", "Files"]);
        // But not if it fits much worse.
        search(&mut menu, "file");
        assert_eq!(found(&menu), ["My Files", "Files", "Profile"]);
    }

    #[test]
    fn moves_and_scrolls() {
        let mut menu = menu(&["0", "1", "2", "3", "4"]);
        menu.previous();
        assert_eq!((menu.selected(), menu.visible()), (Some(4), 2..5));
        menu.next();
        assert_eq!((menu.selected(), menu.visible()), (Some(0), 0..3));
        menu.page_down();
        assert_eq!((menu.selected(), menu.visible()), (Some(3), 1..4));
        menu.page_down();
        assert_eq!(menu.selected(), Some(4));
        menu.page_up();
        assert_eq!((menu.selected(), menu.visible()), (Some(1), 1..4));

        menu.scroll(-5);
        assert_eq!((menu.selected(), menu.visible()), (Some(1), 0..3));
        menu.scroll(9);
        assert_eq!((menu.selected(), menu.visible()), (Some(2), 2..5));
        menu.first();
        menu.scroll(1);
        assert_eq!((menu.selected(), menu.visible()), (Some(1), 1..4));
        menu.last();
        assert_eq!(menu.selected(), Some(4));
    }

    #[test]
    fn nothing_to_choose_is_fine() {
        let mut menu = menu(&[]);
        menu.next();
        menu.previous();
        menu.page_down();
        menu.scroll(1);
        assert_eq!((menu.selected(), menu.visible()), (None, 0..0));
        assert!(menu.at(0).is_none());
    }

    #[test]
    fn late_items_keep_the_selection() {
        let mut menu = menu(&["xa", "xxa"]);
        search(&mut menu, "a");
        menu.add([item("ab", 0.0)]);
        // The user did not move, so the best is selected.
        assert_eq!(menu.selected(), Some(2));
        menu.next();
        assert_eq!(menu.selected(), Some(0));
        menu.add([item("a", 0.0)]);
        assert_eq!(found(&menu), ["a", "ab", "xa", "xxa"]);
        assert_eq!(menu.selected(), Some(0));
    }
}
