//! The menu that is open. Submenus take its place, with a way back.

use chick_common::theme::Theme;
use chick_ui::{
    Anchor, Canvas, Fonts, KeyboardInteractivity, Keysym, Layer, LayerOptions, Margin, Output,
    Rect, SurfaceId, Text, TextStyle, Ui,
};

use crate::Bar;
use crate::config::Config;
use crate::dbusmenu::{Action, Entry, Mark};
use crate::panel::Cell;

/// Around all rows.
const PADDING: f32 = 6.0;
/// Inside a row, on the left and right.
const SIDE: f32 = 10.0;
/// Inside a row, above and below its text.
const ABOVE: f32 = 4.0;
const SEPARATOR: f32 = 9.0;
/// For what stands before and after the labels.
const MARK: f32 = 20.0;
/// Between the bar and the menu.
const GAP: i32 = 4;
const NARROWEST: f32 = 120.0;

pub struct Menu {
    pub surface: SurfaceId,
    /// Invisible, over everything else. They get the clicks next to the menu.
    pub around: Vec<SurfaceId>,
    /// What it belongs to: the surface of the bar, and the place there.
    pub bar: SurfaceId,
    pub cell: Cell,
    pub entries: Vec<Entry>,
    /// The submenus that lead to the one that is shown.
    path: Vec<i32>,
    rows: Vec<Row>,
    selected: Option<usize>,
    /// How far it is scrolled, in logical pixels.
    offset: f32,
    /// The largest size there is room for.
    room: (f32, f32),
    size: (f32, f32),
}

struct Row {
    kind: Kind,
    text: Option<Text>,
    /// What stands before and after the label.
    signs: [Option<Text>; 2],
    y: f32,
    height: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// Leaves a submenu.
    Back,
    Separator,
    Action {
        id: i32,
        enabled: bool,
        mark: Option<Mark>,
        submenu: bool,
    },
}

/// What the user did with the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// An entry was chosen, which closes the menu.
    Chosen(i32),
    /// A submenu was opened.
    Opened(i32),
    Closed,
}

impl Menu {
    pub fn open(
        ui: &mut Ui<Bar>,
        fonts: &mut Fonts,
        config: &Config,
        (bar, output): (SurfaceId, &Output),
        cell: Cell,
        entries: Vec<Entry>,
    ) -> Option<Self> {
        let screen = (output.size.0 as f32, output.size.1 as f32);
        let side = f32::from(config.side_gap);
        let place = place((cell.start, cell.end), side, screen.0);
        let below = screen.1 - config.bar_height() as f32 - 2.0 * GAP as f32;
        let rows = rows(fonts, &entries, false, place.room);
        let room = (place.room, below.max(1.0));
        let size = measure(&rows, room);

        let mut around = Vec::new();
        for output in ui.outputs() {
            around.extend(ui.layer_surface(LayerOptions {
                output: Some(output.id),
                ..LayerOptions::new("chick-bar-menu-outside")
            }));
        }
        let (edge, left, right) = if place.from_right {
            (Anchor::RIGHT, 0.0, place.margin)
        } else {
            (Anchor::LEFT, place.margin, 0.0)
        };
        let surface = ui.layer_surface(LayerOptions {
            output: Some(output.id),
            layer: Layer::Overlay,
            anchor: config.position.anchor() | edge,
            size: (size.0 as u32, size.1 as u32),
            // The compositor keeps it clear of the bar by itself.
            margin: Margin {
                top: GAP,
                bottom: GAP,
                left: left as i32,
                right: right as i32,
            },
            keyboard: KeyboardInteractivity::Exclusive,
            ..LayerOptions::new("chick-bar-menu")
        });
        let Some(surface) = surface else {
            around.into_iter().for_each(|surface| ui.close(surface));
            return None;
        };
        Some(Self {
            surface,
            around,
            bar,
            cell,
            entries,
            path: Vec::new(),
            rows,
            selected: None,
            offset: 0.0,
            room,
            size,
        })
    }

    pub fn close(self, ui: &mut Ui<Bar>) {
        ui.close(self.surface);
        self.around
            .into_iter()
            .for_each(|surface| ui.close(surface));
    }

    pub fn has(&self, surface: SurfaceId) -> bool {
        self.surface == surface || self.around.contains(&surface)
    }

    /// Shows entries that have changed, if possible in the same submenu.
    pub fn update(&mut self, ui: &mut Ui<Bar>, fonts: &mut Fonts, entries: Vec<Entry>) {
        self.entries = entries;
        while level(&self.entries, &self.path).is_none() {
            self.path.pop();
        }
        let selected = self.selected.and_then(|index| self.rows.get(index));
        let selected = selected.map(|row| row.kind.clone());
        self.show(ui, fonts);
        // The same entry, wherever it is now.
        let is_selected = |row: &Row| match (&selected, &row.kind) {
            (Some(Kind::Action { id: old, .. }), Kind::Action { id, .. }) => id == old,
            (Some(old), new) => old == new,
            (None, _) => false,
        };
        let index = self.rows.iter().position(is_selected);
        self.selected = index.filter(|&index| self.rows[index].kind.is_usable());
    }

    /// Lays out the current submenu.
    fn show(&mut self, ui: &mut Ui<Bar>, fonts: &mut Fonts) {
        let entries = level(&self.entries, &self.path).unwrap_or_default();
        self.rows = rows(fonts, entries, !self.path.is_empty(), self.room.0);
        self.scroll_by(0.0);
        let size = measure(&self.rows, self.room);
        if size != self.size {
            self.size = size;
            ui.resize(self.surface, (size.0 as u32, size.1 as u32));
        }
        ui.redraw(self.surface);
    }

    /// Returns whether that changes anything.
    pub fn hover(&mut self, position: Option<(f64, f64)>) -> bool {
        let selected = position.and_then(|(x, y)| {
            let area = Rect::new(0.0, 0.0, self.size.0, self.size.1);
            let y = y as f32 + self.offset;
            let hit = |row: &Row| (row.y..row.y + row.height).contains(&y);
            let index = self.rows.iter().position(hit)?;
            (area.contains((x, f64::from(y - self.offset))) && self.rows[index].kind.is_usable())
                .then_some(index)
        });
        std::mem::replace(&mut self.selected, selected) != selected
    }

    /// Returns whether that changes anything.
    pub fn scroll_by(&mut self, distance: f32) -> bool {
        let most = (total(&self.rows) - self.room.1).max(0.0);
        let offset = (self.offset + distance).clamp(0.0, most);
        std::mem::replace(&mut self.offset, offset) != offset
    }

    /// Scrolls by whole rows.
    pub fn scroll_rows(&mut self, rows: f32) -> bool {
        let height = (self.rows.iter()).fold(0.0, |most: f32, row| most.max(row.height));
        self.scroll_by(rows * height)
    }

    pub fn key(&mut self, ui: &mut Ui<Bar>, fonts: &mut Fonts, key: Keysym) -> Option<Event> {
        match key {
            Keysym::Escape => return Some(Event::Closed),
            Keysym::Return | Keysym::KP_Enter | Keysym::space => return self.choose(ui, fonts),
            Keysym::Right => {
                let row = self.selected.and_then(|index| self.rows.get(index))?;
                if matches!(row.kind, Kind::Action { submenu: true, .. }) {
                    return self.choose(ui, fonts);
                }
            }
            Keysym::Left => self.back(ui, fonts),
            Keysym::Down | Keysym::Up => {
                let usable: Vec<bool> = self.rows.iter().map(|r| r.kind.is_usable()).collect();
                self.selected = step(&usable, self.selected, key == Keysym::Down);
                if let Some(row) = self.selected.map(|index| &self.rows[index]) {
                    let (start, end) = (row.y - PADDING, row.y + row.height + PADDING);
                    self.offset = self.offset.min(start).max(end - self.size.1);
                }
                ui.redraw(self.surface);
            }
            _ => {}
        }
        None
    }

    /// Uses the selected entry.
    pub fn choose(&mut self, ui: &mut Ui<Bar>, fonts: &mut Fonts) -> Option<Event> {
        let row = self.selected.and_then(|index| self.rows.get(index))?;
        match row.kind {
            Kind::Action {
                id, submenu: false, ..
            } => Some(Event::Chosen(id)),
            Kind::Action { id, .. } => {
                self.path.push(id);
                self.enter(ui, fonts);
                Some(Event::Opened(id))
            }
            Kind::Back => {
                self.back(ui, fonts);
                None
            }
            Kind::Separator => None,
        }
    }

    fn back(&mut self, ui: &mut Ui<Bar>, fonts: &mut Fonts) {
        if self.path.pop().is_some() {
            self.enter(ui, fonts);
        }
    }

    fn enter(&mut self, ui: &mut Ui<Bar>, fonts: &mut Fonts) {
        self.selected = None;
        self.offset = 0.0;
        self.show(ui, fonts);
    }

    pub fn draw(&self, canvas: &mut Canvas, fonts: &mut Fonts, theme: &Theme) {
        let (width, height) = canvas.size();
        let area = Rect::new(0.0, 0.0, width, height);
        let radius = theme.border.radius as f32;
        canvas.rounded_rect(area, radius, theme.colors.background);
        let marks = mark_width(&self.rows);
        for (index, row) in self.rows.iter().enumerate() {
            let y = row.y - self.offset;
            if y + row.height < 0.0 || y > height {
                continue;
            }
            let inside = Rect::new(PADDING, y, width - 2.0 * PADDING, row.height);
            if self.selected == Some(index) {
                let radius = (radius - PADDING).max(0.0);
                canvas.rounded_rect(inside, radius, theme.colors.surface);
            }
            let Some(text) = &row.text else {
                let line = Rect::new(inside.x + SIDE, y + row.height / 2.0, 0.0, 1.0);
                let width = inside.width - 2.0 * SIDE;
                canvas.rect(Rect { width, ..line }, theme.colors.surface);
                continue;
            };
            let color = match row.kind {
                Kind::Action { enabled: true, .. } => theme.colors.text,
                _ => theme.colors.muted,
            };
            let start = inside.x + SIDE;
            let end = inside.x + inside.width - SIDE - MARK / 2.0;
            for (sign, x) in row.signs.iter().zip([start, end]) {
                if let Some(sign) = sign {
                    canvas.text(fonts, sign, x, y + ABOVE, color);
                }
            }
            canvas.text(fonts, text, start + marks, y + ABOVE, color);
        }
        // Over the rows, which may be cut off at the edges.
        let border = theme.border.width as f32;
        canvas.border(area, radius, border, theme.colors.border);
    }
}

impl Kind {
    fn is_usable(&self) -> bool {
        matches!(self, Self::Back | Self::Action { enabled: true, .. })
    }

    /// What stands before and after the label.
    fn signs(&self) -> [&'static str; 2] {
        match self {
            Self::Back => ["‹", ""],
            Self::Separator => ["", ""],
            Self::Action { mark, submenu, .. } => {
                let before = match mark {
                    Some(Mark::Check(true)) => "✓",
                    Some(Mark::Radio(true)) => "●",
                    _ => "",
                };
                [before, if *submenu { "›" } else { "" }]
            }
        }
    }
}

/// The space for signs before the labels, if any row can have one.
fn mark_width(rows: &[Row]) -> f32 {
    let has_mark = |row: &Row| match &row.kind {
        Kind::Back => true,
        Kind::Separator => false,
        Kind::Action { mark, .. } => mark.is_some(),
    };
    if rows.iter().any(has_mark) { MARK } else { 0.0 }
}

fn rows(fonts: &mut Fonts, entries: &[Entry], is_submenu: bool, room: f32) -> Vec<Row> {
    let style = TextStyle {
        max_width: Some((room - 2.0 * (PADDING + SIDE + MARK)).max(1.0)),
        ..TextStyle::default()
    };
    let mut y = PADDING;
    let mut rows = Vec::new();
    let mut push = |kind: Kind, label: Option<&str>| {
        let text = label.map(|label| fonts.layout(label, &style));
        let height = (text.as_ref()).map_or(SEPARATOR, |text| text.height() + 2.0 * ABOVE);
        let signs = kind.signs().map(|sign| {
            let style = TextStyle::default();
            (!sign.is_empty()).then(|| fonts.layout(sign, &style))
        });
        rows.push(Row {
            kind,
            text,
            signs,
            y,
            height,
        });
        y += height;
    };
    if is_submenu {
        push(Kind::Back, Some("Back"));
    }
    for entry in entries {
        match entry {
            Entry::Separator => push(Kind::Separator, None),
            Entry::Action(action) => {
                let kind = Kind::Action {
                    id: action.id,
                    enabled: action.enabled,
                    mark: action.mark,
                    submenu: action.submenu.is_some(),
                };
                push(kind, Some(&action.label));
            }
        }
    }
    rows
}

/// The height of all rows.
fn total(rows: &[Row]) -> f32 {
    rows.last().map_or(0.0, |row| row.y + row.height) + PADDING
}

fn measure(rows: &[Row], (width, height): (f32, f32)) -> (f32, f32) {
    let texts = rows.iter().filter_map(|row| row.text.as_ref());
    let widest = texts.fold(0.0, |most: f32, text| most.max(text.width()));
    let arrows = rows.iter().any(|row| row.signs[1].is_some());
    let signs = mark_width(rows) + if arrows { MARK } else { 0.0 };
    let wanted = (widest + signs + 2.0 * (PADDING + SIDE)).ceil();
    (
        wanted.max(NARROWEST).min(width).max(1.0),
        total(rows).ceil().min(height),
    )
}

/// The entries of a submenu.
fn level<'a>(entries: &'a [Entry], path: &[i32]) -> Option<&'a [Entry]> {
    path.iter().try_fold(entries, |entries, id| {
        entries.iter().find_map(|entry| match entry {
            Entry::Action(Action {
                id: this,
                submenu: Some(entries),
                ..
            }) if this == id => Some(entries.as_slice()),
            _ => None,
        })
    })
}

/// The next entry that can be used, starting over at the end.
fn step(usable: &[bool], selected: Option<usize>, down: bool) -> Option<usize> {
    let count = usable.len();
    let steps = 1..=count;
    let mut places = steps.map(|step| match (selected, down) {
        (Some(from), true) => (from + step) % count,
        (Some(from), false) => (from + count - step) % count,
        (None, true) => step - 1,
        (None, false) => count - step,
    });
    places.find(|&place| usable[place])
}

/// Where a menu is, horizontally.
#[derive(Debug, PartialEq)]
struct Place {
    /// Measured from the right side of the screen, so that it can grow.
    from_right: bool,
    margin: f32,
    /// How wide it can be.
    room: f32,
}

/// In line with an item, reaching towards the middle of the screen.
fn place((start, end): (f32, f32), side: f32, screen: f32) -> Place {
    let from_right = start + end > screen;
    let margin = if from_right { screen - end } else { start };
    let margin = margin.max(side).round();
    Place {
        from_right,
        margin,
        room: (screen - margin - side).max(1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn submenu(id: i32, entries: Vec<Entry>) -> Entry {
        Entry::Action(Action {
            id,
            submenu: Some(entries),
            ..Action::default()
        })
    }

    #[test]
    fn finds_submenus() {
        let inner = vec![Entry::Separator];
        let entries = vec![Entry::Separator, submenu(1, vec![submenu(2, inner)])];
        assert_eq!(level(&entries, &[]), Some(&entries[..]));
        assert_eq!(level(&entries, &[1, 2]), Some(&[Entry::Separator][..]));
        assert_eq!(level(&entries, &[2]), None);
    }

    #[test]
    fn keys_skip_what_cannot_be_used() {
        let usable = [false, true, false, true];
        assert_eq!(step(&usable, None, true), Some(1));
        assert_eq!(step(&usable, Some(1), true), Some(3));
        assert_eq!(step(&usable, Some(3), true), Some(1));
        assert_eq!(step(&usable, None, false), Some(3));
        assert_eq!(step(&usable, Some(1), false), Some(3));
        assert_eq!(step(&[false], Some(0), true), None);
        assert_eq!(step(&[], None, false), None);
    }

    #[test]
    fn menus_stay_on_the_screen() {
        let place = |start, end| {
            let place = place((start, end), 5.0, 100.0);
            (place.from_right, place.margin, place.room)
        };
        assert_eq!(place(10.0, 20.0), (false, 10.0, 85.0));
        assert_eq!(place(80.0, 90.0), (true, 10.0, 85.0));
        assert_eq!(place(95.0, 100.0), (true, 5.0, 90.0));
    }
}
