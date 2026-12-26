//! Lays out and draws the notifications.

use std::sync::Arc;

use chick_common::theme::{Color, Theme};
use chick_ui::{Canvas, Fonts, Image, Rect, Text, TextStyle};
use image::imageops::FilterType;

use crate::config::{Config, Look};
use crate::icon::{self, Picture};
use crate::layout::{self, Content, Frame, PADDING};
use crate::store::{Active, DEFAULT_ACTION, Notification};

/// The rest can still be used with `chick-notify invoke`.
const MOST_BUTTONS: usize = 6;
const SUMMARY_LINES: usize = 2;

/// A notification that is ready to draw.
pub struct Card {
    pub id: u32,
    content: Arc<Notification>,
    look: Look,
    frame: Frame,
    summary: Text,
    body: Option<Text>,
    /// The keys of the actions, and their labels.
    buttons: Vec<(String, Text)>,
    /// At the size for the scale it was last drawn at.
    icon: Option<(f32, Image)>,
}

/// What is below the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    Card(u32),
    Button(u32, &'a str),
}

impl Card {
    pub fn new(active: &Active, config: &Config, theme: &Theme, fonts: &mut Fonts) -> Self {
        let content = active.content.clone();
        let width = config.width as f32;
        let icon = (content.icon.as_ref())
            .map(|icon| icon::fit(icon.pixels.dimensions(), config.icon_size as f32));
        let text_width = layout::text_width(width, icon.map(|(width, _)| width));

        let style = TextStyle {
            bold: true,
            max_width: Some(text_width),
            max_lines: SUMMARY_LINES,
            ..TextStyle::default()
        };
        // Some programs only send a body.
        let title = if content.summary.is_empty() && content.body.is_empty() {
            &content.app_name
        } else {
            &content.summary
        };
        let summary = fonts.layout(title, &style);
        let body = (!content.body.is_empty() && config.body_lines > 0).then(|| {
            let style = TextStyle {
                bold: false,
                max_lines: config.body_lines,
                ..style
            };
            fonts.layout_spans(&content.body, &style)
        });

        let actions = content.actions.iter();
        let actions = actions.filter(|(key, _)| key != DEFAULT_ACTION);
        let actions: Vec<_> = actions.take(MOST_BUTTONS).collect();
        let style = TextStyle {
            max_width: Some(layout::label_width(width, actions.len())),
            ..TextStyle::default()
        };
        let buttons = actions.iter().map(|(key, label)| {
            let label = if label.is_empty() { key } else { label };
            (key.clone(), fonts.layout(label, &style))
        });
        let buttons: Vec<_> = buttons.collect();

        let sizes = Content {
            icon,
            summary: summary.height(),
            body: body.as_ref().map(Text::height),
            progress: content.progress.is_some(),
            buttons: buttons.len(),
            button_text: (buttons.iter()).fold(0.0, |most, (_, text)| most.max(text.height())),
        };
        Self {
            id: active.id,
            look: config.look(content.urgency, theme),
            frame: layout::arrange(width, &sizes),
            content,
            summary,
            body,
            buttons,
            icon: None,
        }
    }

    /// Whether this still shows what it should.
    pub fn is_for(&self, active: &Active) -> bool {
        self.id == active.id && Arc::ptr_eq(&self.content, &active.content)
    }

    pub fn height(&self) -> f32 {
        self.frame.height
    }

    fn draw(
        &mut self,
        canvas: &mut Canvas,
        fonts: &mut Fonts,
        theme: &Theme,
        area: Rect,
        pointer: Option<(f64, f64)>,
    ) {
        let Look {
            background,
            text,
            border,
        } = self.look;
        let radius = theme.border.radius as f32;
        canvas.rounded_rect(area, radius, background);
        canvas.border(area, radius, theme.border.width as f32, border);

        if let (Some(place), Some(picture)) = (self.frame.icon, &self.content.icon) {
            let scale = canvas.scale();
            if self.icon.as_ref().is_none_or(|(drawn, _)| *drawn != scale) {
                self.icon = scale_icon(picture, place, scale, text).map(|image| (scale, image));
            }
            if let Some((_, image)) = &self.icon {
                canvas.image(image, moved(place, area));
            }
        }

        let (x, y) = self.frame.summary;
        canvas.text(fonts, &self.summary, area.x + x, area.y + y, text);
        if let Some(body) = &self.body {
            let (x, y) = self.frame.body;
            canvas.text(fonts, body, area.x + x, area.y + y, text);
        }

        if let (Some(place), Some(percent)) = (self.frame.progress, self.content.progress) {
            let place = moved(place, area);
            let radius = place.height / 2.0;
            canvas.rounded_rect(place, radius, theme.colors.surface);
            let done = Rect {
                width: place.width * f32::from(percent) / 100.0,
                ..place
            };
            canvas.rounded_rect(done, radius, theme.colors.accent);
        }

        for (place, (_, label)) in self.frame.buttons.iter().zip(&self.buttons) {
            let place = moved(*place, area);
            let radius = (radius / 2.0).min(place.height / 2.0);
            canvas.rounded_rect(place, radius, theme.colors.surface);
            if pointer.is_some_and(|pointer| place.contains(pointer)) {
                canvas.border(place, radius, 1.0, theme.colors.accent);
            }
            let x = place.x + (place.width - label.width()) / 2.0;
            let y = place.y + (place.height - label.height()) / 2.0;
            canvas.text(fonts, label, x, y, theme.colors.text);
        }
    }
}

fn moved(rect: Rect, area: Rect) -> Rect {
    Rect {
        x: area.x + rect.x,
        y: area.y + rect.y,
        ..rect
    }
}

/// Resizes an icon to exactly the pixels it will cover.
fn scale_icon(picture: &Picture, place: Rect, scale: f32, text: Color) -> Option<Image> {
    let physical = |length: f32| ((length * scale).round() as u32).max(1);
    let (width, height) = (physical(place.width), physical(place.height));
    let mut pixels = if picture.pixels.dimensions() == (width, height) {
        picture.pixels.clone()
    } else {
        image::imageops::resize(&picture.pixels, width, height, FilterType::CatmullRom)
    };
    if picture.symbolic {
        for pixel in pixels.pixels_mut() {
            pixel.0 = [text.r, text.g, text.b, pixel[3]];
        }
    }
    Image::from_rgba(width, height, pixels.into_raw())
}

/// All notifications on the screen, in one surface.
#[derive(Default)]
pub struct Stack {
    /// The first is the closest to the edge of the screen.
    cards: Vec<Card>,
    /// "3 more", if some do not fit.
    more: Option<Text>,
    gap: f32,
    from_bottom: bool,
}

impl Stack {
    /// Shows these, as far as they fit in `space`. Keeps cards that did not
    /// change, because layout takes longer than drawing.
    pub fn update(
        &mut self,
        visible: &[Active],
        config: &Config,
        theme: &Theme,
        fonts: &mut Fonts,
        space: f32,
    ) {
        self.gap = config.gap as f32;
        self.from_bottom = config.position.is_bottom();
        let mut old = std::mem::take(&mut self.cards);
        let mut height = 0.0;
        for active in visible.iter().take(config.max_visible.max(1)) {
            let card = match old.iter().position(|card| card.is_for(active)) {
                Some(index) => old.swap_remove(index),
                None => Card::new(active, config, theme, fonts),
            };
            height += card.height() + self.gap;
            // Always show the first one, even if some of it is cut off.
            if height > space && !self.cards.is_empty() {
                break;
            }
            self.cards.push(card);
        }
        let hidden = visible.len() - self.cards.len();
        self.more = (hidden > 0).then(|| {
            let text = format!("{hidden} more");
            fonts.layout(&text, &TextStyle::default())
        });
    }

    /// Forgets the cards, so that they are made again.
    pub fn clear(&mut self) {
        self.cards.clear();
    }

    /// 0 if there is nothing to show.
    pub fn height(&self) -> u32 {
        let cards = self.cards.iter().map(Card::height);
        let heights = cards.chain(self.more.as_ref().map(more_height));
        let height = heights.fold(-self.gap, |sum, height| sum + height + self.gap);
        height.max(0.0).ceil() as u32
    }

    /// Where each card goes on a surface of this size, and then the count of
    /// the others.
    fn places(&self, (width, height): (f32, f32)) -> Vec<Rect> {
        let cards = self.cards.iter().map(Card::height);
        let heights = cards.chain(self.more.as_ref().map(more_height));
        let mut start = 0.0;
        let places = heights.map(|own| {
            let y = if self.from_bottom {
                height - start - own
            } else {
                start
            };
            start += own + self.gap;
            Rect::new(0.0, y, width, own)
        });
        places.collect()
    }

    pub fn draw(
        &mut self,
        canvas: &mut Canvas,
        fonts: &mut Fonts,
        theme: &Theme,
        pointer: Option<(f64, f64)>,
    ) {
        let places = self.places(canvas.size());
        for (card, area) in self.cards.iter_mut().zip(&places) {
            card.draw(canvas, fonts, theme, *area, pointer);
        }
        if let (Some(text), Some(area)) = (&self.more, places.last()) {
            let radius = (theme.border.radius as f32).min(area.height / 2.0);
            canvas.rounded_rect(*area, radius, theme.colors.background);
            let x = area.x + (area.width - text.width()) / 2.0;
            let y = area.y + (area.height - text.height()) / 2.0;
            canvas.text(fonts, text, x, y, theme.colors.muted);
        }
    }

    pub fn target(&self, size: (f32, f32), pointer: (f64, f64)) -> Option<Target<'_>> {
        let places = self.places(size);
        let mut cards = self.cards.iter().zip(places);
        let (card, area) = cards.find(|(_, area)| area.contains(pointer))?;
        let mut buttons = card.frame.buttons.iter().zip(&card.buttons);
        let button = buttons.find(|(place, _)| moved(**place, area).contains(pointer));
        Some(match button {
            Some((_, (key, _))) => Target::Button(card.id, key),
            None => Target::Card(card.id),
        })
    }
}

fn more_height(text: &Text) -> f32 {
    (text.height() + PADDING / 2.0).ceil()
}
