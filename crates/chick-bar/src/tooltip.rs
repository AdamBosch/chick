//! The text next to the bar while the pointer rests on something.

use chick_common::theme::Theme;
use chick_ui::{
    Anchor, Canvas, Fonts, LayerOptions, Margin, Output, Rect, Span, SurfaceId, Text, TextStyle, Ui,
};

use crate::Bar;
use crate::config::Config;
use crate::panel::Cell;

const PADDING: f32 = 10.0;
/// Between the bar and the tooltip.
const GAP: i32 = 4;
const MOST_LINES: usize = 60;

pub struct Tooltip {
    pub surface: SurfaceId,
    /// What it belongs to: the surface of the bar, and the place there.
    pub bar: SurfaceId,
    pub cell: Cell,
    pub spans: Vec<Span>,
    text: Text,
}

impl Tooltip {
    pub fn open(
        ui: &mut Ui<Bar>,
        fonts: &mut Fonts,
        config: &Config,
        (bar, output): (SurfaceId, &Output),
        cell: Cell,
        spans: Vec<Span>,
    ) -> Option<Self> {
        let side = f32::from(config.side_gap);
        let screen = output.size.0 as f32;
        let style = TextStyle {
            max_width: Some((screen - 2.0 * (side + PADDING)).max(1.0)),
            max_lines: MOST_LINES,
            ..TextStyle::default()
        };
        let text = fonts.layout_spans(&spans, &style);
        let width = (text.width() + 2.0 * PADDING).ceil();
        let height = (text.height() + 2.0 * PADDING).ceil();
        let x = beside((cell.start + cell.end) / 2.0, width, side, screen);
        let surface = ui.layer_surface(LayerOptions {
            output: Some(output.id),
            anchor: config.position.anchor() | Anchor::LEFT,
            size: (width as u32, height as u32),
            // The compositor keeps it clear of the bar by itself.
            margin: Margin {
                top: GAP,
                bottom: GAP,
                left: x as i32,
                ..Margin::default()
            },
            click_through: true,
            ..LayerOptions::new("chick-bar-tooltip")
        })?;
        Some(Self {
            surface,
            bar,
            cell,
            spans,
            text,
        })
    }

    pub fn draw(&self, canvas: &mut Canvas, fonts: &mut Fonts, theme: &Theme) {
        let (width, height) = canvas.size();
        let area = Rect::new(0.0, 0.0, width, height);
        let radius = theme.border.radius as f32;
        canvas.rounded_rect(area, radius, theme.colors.background);
        let border = theme.border.width as f32;
        canvas.border(area, radius, border, theme.colors.border);
        canvas.text(fonts, &self.text, PADDING, PADDING, theme.colors.text);
    }
}

/// The left edge of something centred on `center`, but not off the screen.
fn beside(center: f32, width: f32, side: f32, screen: f32) -> f32 {
    let last = screen - side - width;
    (center - width / 2.0).min(last).max(side).round()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_on_the_screen() {
        assert_eq!(beside(50.0, 20.0, 5.0, 100.0), 40.0);
        assert_eq!(beside(8.0, 20.0, 5.0, 100.0), 5.0);
        assert_eq!(beside(95.0, 20.0, 5.0, 100.0), 75.0);
        assert_eq!(beside(50.0, 200.0, 5.0, 100.0), 5.0);
    }
}
