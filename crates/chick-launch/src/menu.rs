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

#[derive(Debug, Clone, Copy)]
struct Found {
    item: usize,
    quality: Quality,
    /// Of the item. A copy, because looking it up while sorting is slow.
    usage: f64,
}

impl Found {
    /// The best is the least.
    fn compare(&self, other: &Self) -> Ordering {
        let group = |found: &Self| found.quality.kind.group();
        (group(other).cmp(&group(self)))
            .then(other.usage.total_cmp(&self.usage))
            .then(other.quality.cmp(&self.quality))
            .then(self.item.cmp(&other.item))
    }
}

pub struct Menu {
    items: Vec<Item>,
    pub input: Input,
    pattern: Pattern,
    matcher: Matcher,
    /// The best first, but only the first `ranked` are in order yet.
    found: Vec<Found>,
    ranked: usize,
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
            ranked: 0,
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
            let mut place = None;
            let mut looked_at = 0;
            while place.is_none() && looked_at < self.found.len() {
                self.rank(looked_at + 1);
                let mut new = self.found[looked_at..self.ranked].iter();
                place = new.position(|found| found.item == selected);
                place = place.map(|place| looked_at + place);
                looked_at = self.ranked;
            }
            self.select(place.unwrap_or(0));
        }
    }

    /// Call it after changes to `input`.
    pub fn update(&mut self) {
        let pattern = Pattern::new(self.input.text());
        let old = std::mem::replace(&mut self.pattern, pattern);
        (self.selected, self.top, self.ranked) = (0, 0, 0);
        if self.pattern.narrows(&old) {
            // Only what was found before can still fit.
            let (matcher, pattern, items) = (&mut self.matcher, &self.pattern, &self.items);
            self.found.retain_mut(|found| {
                let item = &items[found.item];
                let quality = matcher.quality(pattern, &item.title, &item.extra);
                found.quality = quality.unwrap_or(found.quality);
                quality.is_some()
            });
            self.rank(self.lines);
        } else {
            self.found.clear();
            self.search(0);
        }
    }

    /// Adds the items from `first` on that fit.
    fn search(&mut self, first: usize) {
        for (item, content) in self.items.iter().enumerate().skip(first) {
            let quality = (self.matcher).quality(&self.pattern, &content.title, &content.extra);
            let Some(quality) = quality else {
                continue;
            };
            let new = Found {
                item,
                quality,
                usage: content.usage,
            };
            let last = self.ranked.checked_sub(1).map(|last| &self.found[last]);
            if last.is_some_and(|last| new.compare(last).is_lt()) {
                self.ranked = 0;
            }
            self.found.push(new);
        }
        self.rank(self.lines);
    }

    /// Puts at least the first `count` in order. There can be very many, and
    /// the user rarely looks at more than a few.
    fn rank(&mut self, count: usize) {
        if count.min(self.found.len()) <= self.ranked {
            return;
        }
        // Twice as many each time, so that going through all is fast too.
        let count = count.max(2 * self.ranked).min(self.found.len());
        let rest = &mut self.found[self.ranked..];
        let wanted = count - self.ranked;
        if wanted < rest.len() {
            rest.select_nth_unstable_by(wanted, Found::compare);
        }
        rest[..wanted].sort_unstable_by(Found::compare);
        self.ranked = count;
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn found(&self) -> usize {
        self.found.len()
    }

    /// An item, by its index in the order they were added.
    pub fn item(&self, index: usize) -> &Item {
        &self.items[index]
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
        self.rank(self.top + self.lines);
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
        self.rank(visible.end);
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

    fn found(menu: &mut Menu) -> Vec<&str> {
        menu.rank(usize::MAX);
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
        assert_eq!(found(&mut menu).len(), 7);
        search(&mut menu, "ab");
        let expected = ["ab", "abc", "b ab", "c ab", "zab", "xaxb"];
        assert_eq!(found(&mut menu), expected);
        search(&mut menu, "nothing");
        assert_eq!((menu.found(), menu.selected()), (0, None));
        assert!(menu.visible().is_empty());
        search(&mut menu, "");
        assert_eq!(found(&mut menu)[0], "xaxb");
    }

    #[test]
    fn what_is_used_more_comes_first() {
        let mut menu = Menu::new(3);
        menu.add([
            item("Files", 0.0),
            item("My Files", 2.0),
            item("Profile", 9.0),
        ]);
        assert_eq!(found(&mut menu), ["Profile", "My Files", "Files"]);
        // But not if it fits much worse.
        search(&mut menu, "file");
        assert_eq!(found(&mut menu), ["My Files", "Files", "Profile"]);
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

    /// Typing on only looks at what was found before, and only the first are put
    /// in order. Neither may change the result.
    #[test]
    fn finds_the_same_in_small_steps() {
        let words = ["ab", "b a", "Cab", "bAc", "acb ab", "c", "aXb", "x abc"];
        let title = |i: usize| format!("{} {}", words[i % 8], words[i / 8 % 8]);
        let items = (0..64).map(|i| Item {
            extra: vec![title(i * 7), title(i * 5)],
            ..item(&title(i), (i % 3) as f64)
        });
        let items: Vec<Item> = items.collect();
        for query in ["abc", "ab c", "b  a x", " c ab", "xbab"] {
            let mut typed = Menu::new(3);
            typed.add(items[..20].to_vec());
            for (index, char) in query.char_indices() {
                typed.input.insert(char.encode_utf8(&mut [0; 4]));
                typed.update();
                if index == 1 {
                    typed.add(items[20..].to_vec());
                }

                let known = if index < 1 { 20 } else { 64 };
                let mut whole = Menu::new(100);
                whole.input.insert(&query[..index + 1]);
                whole.update();
                whole.add(items[..known].to_vec());
                let expected: Vec<_> = whole.found.iter().map(|f| (f.item, f.quality)).collect();
                assert_eq!(whole.ranked, expected.len());
                assert!(whole.found.is_sorted_by(|a, b| a.compare(b).is_lt()));

                let mut seen = Vec::new();
                for place in 0..typed.found() {
                    typed.select(place);
                    let found = typed.found[place];
                    seen.push((found.item, found.quality));
                    assert_eq!(typed.selected(), Some(found.item));
                }
                assert_eq!(seen, expected, "{query:?} after {index}");
                typed.first();
            }
        }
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
        assert_eq!(found(&mut menu), ["a", "ab", "xa", "xxa"]);
        assert_eq!(menu.selected(), Some(0));
    }
}
