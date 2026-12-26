//! The bar on one output: what it shows, and where.

use chick_common::theme::{Color, Theme};
use chick_ui::icon::fit;
use chick_ui::{Canvas, Fonts, Image, Output, Rect, Span, SurfaceId, Text, TextStyle};

use crate::config::{Config, Position};
use crate::layout;
use crate::modules::{Icon, Item, Look};

/// Items of the modules that share a box, with the index of their module.
pub type Group = Vec<(usize, Item)>;

pub struct Panel {
    pub surface: SurfaceId,
    pub output: Output,
    /// Left, centre and right. None of the groups is empty.
    parts: [Vec<Group>; 3],
    /// From the last frame.
    cells: Vec<Cell>,
    texts: Vec<(Vec<Span>, Text)>,
    pictures: Vec<Picture>,
}

/// Between an icon and the text after it.
const ICON_GAP: f32 = 6.0;

/// An icon in the pixels it covers.
struct Picture {
    icon: Icon,
    scale: f32,
    color: Color,
    /// `None` if it cannot be drawn.
    image: Option<Image>,
}

/// Where an item is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cell {
    pub module: usize,
    pub item: u32,
    /// Horizontally. It reaches over the whole height of the bar, because the
    /// edge of the screen is easy to hit.
    pub start: f32,
    pub end: f32,
}

impl Panel {
    pub fn new(surface: SurfaceId, output: Output) -> Self {
        Self {
            surface,
            output,
            parts: Default::default(),
            cells: Vec::new(),
            texts: Vec::new(),
            pictures: Vec::new(),
        }
    }

    /// Returns whether this changes anything.
    pub fn show(&mut self, parts: [Vec<Group>; 3]) -> bool {
        let changed = self.parts != parts;
        self.parts = parts;
        changed
    }

    pub fn cell(&self, x: f64) -> Option<Cell> {
        let hit = |cell: &&Cell| (f64::from(cell.start)..f64::from(cell.end)).contains(&x);
        self.cells.iter().find(hit).copied()
    }

    pub fn is_clickable(&self, cell: Cell) -> bool {
        let mut items = self.parts.iter().flatten().flatten();
        items.any(|(module, item)| (*module, item.id) == (cell.module, cell.item) && item.clickable)
    }

    pub fn draw(&mut self, canvas: &mut Canvas, fonts: &mut Fonts, config: &Config, theme: &Theme) {
        let (width, _) = canvas.size();
        let top = f32::from(match config.position {
            Position::Top => config.edge_gap,
            Position::Bottom => config.window_gap,
        });
        let height = f32::from(config.height);
        let radius = theme.border.radius as f32;
        // Every item has this on both sides, and every box once more.
        let pad = f32::from(config.padding) / 2.0;

        // Texts that are still the same are not laid out again.
        let mut old = std::mem::take(&mut self.texts);
        let items = self.parts.iter().flatten().flatten();
        for (_, item) in items {
            let known = old.iter().position(|(spans, _)| *spans == item.text);
            self.texts.push(match known {
                Some(index) => old.swap_remove(index),
                None => {
                    let text = fonts.layout_spans(&item.text, &TextStyle::default());
                    (item.text.clone(), text)
                }
            });
        }

        // Neither are icons resized again.
        let mut old = std::mem::take(&mut self.pictures);
        let items = self.parts.iter().flatten().flatten();
        for (icon, look) in items.filter_map(|(_, item)| Some((item.icon.as_ref()?, item.look))) {
            let (scale, color) = (canvas.scale(), ink(look, theme));
            let is_same = |old: &Picture| (&old.icon, old.scale, old.color) == (icon, scale, color);
            self.pictures.push(match old.iter().position(is_same) {
                Some(index) => old.swap_remove(index),
                None => {
                    let size = fit(icon.picture.pixels.dimensions(), icon.size.into());
                    Picture {
                        icon: icon.clone(),
                        scale,
                        color,
                        image: icon.picture.to_image(size, scale, color),
                    }
                }
            });
        }

        let items = self.parts.iter().flatten().flatten();
        let widths = items.zip(&self.texts).map(|((_, item), (_, text))| {
            let icon = item.icon.as_ref().map_or(0.0, |icon| icon.size.into());
            let gap = if item.icon.is_some() && !item.text.is_empty() {
                ICON_GAP
            } else {
                0.0
            };
            (icon + gap, icon + gap + text.width())
        });
        // Where the text of each item starts, and where it ends.
        let widths: Vec<(f32, f32)> = widths.collect();
        let mut item_widths = widths.iter().map(|(_, width)| width);
        let box_widths = self.parts.each_ref().map(|groups| {
            let width = |group: &Group| {
                let items: f32 = item_widths.by_ref().take(group.len()).sum();
                items + 2.0 * pad * (group.len() + 1) as f32
            };
            groups.iter().map(width).collect::<Vec<f32>>()
        });
        let [left, center, right] = &box_widths;
        let (side, gap) = (f32::from(config.side_gap), f32::from(config.gap));
        let places = layout::place(width, side, gap, [left, center, right]);

        self.cells.clear();
        let mut texts = self.texts.iter().zip(&widths);
        let mut pictures = self.pictures.iter();
        let boxes = (self.parts.iter().flatten())
            .zip(box_widths.iter().flatten())
            .zip(places.iter().flatten());
        for ((group, &width), &x) in boxes {
            let mut texts = texts.by_ref().take(group.len());
            let Some(x) = x else {
                // The contents of a hidden box have to be skipped too.
                texts.for_each(drop);
                let icons = group.iter().filter(|(_, item)| item.icon.is_some());
                pictures.by_ref().take(icons.count()).for_each(drop);
                continue;
            };
            let area = Rect::new(x, top, width, height);
            let background = group.iter().find_map(|(_, item)| fill(item.look, theme));
            // In a list like the workspaces, only the item itself stands out.
            let is_list = group.len() > 1;
            let whole = background.filter(|_| !is_list);
            canvas.rounded_rect(area, radius, whole.unwrap_or(theme.colors.background));

            let mut start = x + pad;
            let last = group.len() - 1;
            for (index, ((module, item), ((_, text), (indent, content)))) in
                group.iter().zip(&mut texts).enumerate()
            {
                let end = start + content + 2.0 * pad;
                let color = match item.look {
                    Look::Selected => Some(theme.colors.surface),
                    look => fill(look, theme).filter(|_| is_list),
                };
                if let Some(color) = color {
                    let inside = Rect::new(start, top + 3.0, end - start, height - 6.0);
                    canvas.rounded_rect(inside, (radius - 3.0).max(0.0), color);
                }
                if item.icon.is_some()
                    && let Some(Picture { icon, image, .. }) = pictures.next()
                    && let Some(image) = image
                {
                    let side = f32::from(icon.size);
                    let size = fit(icon.picture.pixels.dimensions(), side);
                    let x = start + pad + (side - size.0) / 2.0;
                    let y = top + (height - size.1) / 2.0;
                    canvas.image(image, Rect::new(x, y, size.0, size.1));
                }
                let y = top + (height - text.height()) / 2.0;
                canvas.text(fonts, text, start + pad + indent, y, ink(item.look, theme));
                self.cells.push(Cell {
                    module: *module,
                    item: item.id,
                    start: if index == 0 { x } else { start },
                    end: if index == last { x + width } else { end },
                });
                start = end;
            }
        }
    }
}

const WARNING: Color = Color::rgb(0xff, 0xbe, 0x61);

/// The background of what needs attention.
fn fill(look: Look, theme: &Theme) -> Option<Color> {
    match look {
        Look::Warning => Some(WARNING),
        Look::Urgent => Some(theme.colors.urgent),
        _ => None,
    }
}

fn ink(look: Look, theme: &Theme) -> Color {
    match look {
        Look::Normal | Look::Selected => theme.colors.text,
        Look::Muted => theme.colors.muted,
        Look::Accent => theme.colors.accent,
        Look::Warning => contrast(WARNING),
        Look::Urgent => contrast(theme.colors.urgent),
    }
}

/// Black or white, whichever is easier to read on a colour.
fn contrast(on: Color) -> Color {
    let brightness = 299 * u32::from(on.r) + 587 * u32::from(on.g) + 114 * u32::from(on.b);
    if brightness > 140_000 {
        Color::rgb(0, 0, 0)
    } else {
        Color::rgb(255, 255, 255)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_can_be_read_on_every_color() {
        let (black, white) = (Color::rgb(0, 0, 0), Color::rgb(255, 255, 255));
        assert_eq!(contrast(WARNING), black);
        assert_eq!(contrast(Color::rgb(0xff, 0xb4, 0xab)), black);
        assert_eq!(contrast(Color::rgb(0xeb, 0x4d, 0x4b)), white);
    }
}
