//! Where things go inside a notification. All in logical pixels, from its
//! top-left corner.

use chick_ui::Rect;

pub const PADDING: f32 = 12.0;
const ICON_GAP: f32 = 12.0;
const LINE_GAP: f32 = 4.0;
const ROW_GAP: f32 = 8.0;
const PROGRESS_HEIGHT: f32 = 6.0;
const BUTTON_PADDING: f32 = 5.0;
const BUTTONS_PER_ROW: usize = 3;

/// The sizes of what is in a notification.
#[derive(Debug, Clone, Default)]
pub struct Content {
    pub icon: Option<(f32, f32)>,
    /// Heights.
    pub summary: f32,
    pub body: Option<f32>,
    pub progress: bool,
    pub buttons: usize,
    pub button_text: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    pub height: f32,
    pub icon: Option<Rect>,
    pub summary: (f32, f32),
    pub body: (f32, f32),
    pub progress: Option<Rect>,
    pub buttons: Vec<Rect>,
}

fn text_start(icon: Option<f32>) -> f32 {
    PADDING + icon.map_or(0.0, |width| width + ICON_GAP)
}

/// How wide the text may be next to an icon of this width.
pub fn text_width(width: f32, icon: Option<f32>) -> f32 {
    (width - text_start(icon) - PADDING).max(1.0)
}

/// How wide the label of a button may be.
pub fn label_width(width: f32, buttons: usize) -> f32 {
    (button_width(width, buttons) - 2.0 * BUTTON_PADDING).max(1.0)
}

fn button_width(width: f32, buttons: usize) -> f32 {
    let columns = buttons.clamp(1, BUTTONS_PER_ROW) as f32;
    (width - 2.0 * PADDING - (columns - 1.0) * ROW_GAP) / columns
}

pub fn arrange(width: f32, content: &Content) -> Frame {
    let text_height = content.summary + content.body.map_or(0.0, |body| LINE_GAP + body);
    let icon_height = content.icon.map_or(0.0, |(_, height)| height);
    let main = text_height.max(icon_height);

    // Next to an icon, a short text looks better in the middle.
    let text_x = text_start(content.icon.map(|(width, _)| width));
    let text_y = PADDING + (main - text_height) / 2.0;
    let mut frame = Frame {
        height: PADDING + main,
        icon: (content.icon).map(|(width, height)| Rect::new(PADDING, PADDING, width, height)),
        summary: (text_x, text_y),
        body: (text_x, text_y + content.summary + LINE_GAP),
        ..Frame::default()
    };
    if content.progress {
        let y = frame.height + ROW_GAP;
        let bar = Rect::new(PADDING, y, width - 2.0 * PADDING, PROGRESS_HEIGHT);
        frame.progress = Some(bar);
        frame.height = y + PROGRESS_HEIGHT;
    }
    let button = (
        button_width(width, content.buttons),
        content.button_text + 2.0 * BUTTON_PADDING,
    );
    for index in 0..content.buttons {
        let column = index % BUTTONS_PER_ROW;
        if column == 0 {
            frame.height += ROW_GAP + button.1;
        }
        let x = PADDING + column as f32 * (button.0 + ROW_GAP);
        let y = frame.height - button.1;
        frame.buttons.push(Rect::new(x, y, button.0, button.1));
    }
    frame.height = (frame.height + PADDING).ceil();
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: f32 = 324.0;

    #[test]
    fn text_only() {
        let content = Content {
            summary: 20.0,
            ..Content::default()
        };
        let frame = arrange(WIDTH, &content);
        assert_eq!(frame.height, 44.0);
        assert_eq!(frame.summary, (12.0, 12.0));
        assert_eq!(text_width(WIDTH, None), 300.0);
        assert!(frame.icon.is_none() && frame.progress.is_none() && frame.buttons.is_empty());
    }

    #[test]
    fn the_smaller_of_icon_and_text_does_not_change_the_height() {
        let mut content = Content {
            icon: Some((48.0, 48.0)),
            summary: 20.0,
            ..Content::default()
        };
        let frame = arrange(WIDTH, &content);
        assert_eq!((frame.height, frame.summary), (72.0, (72.0, 26.0)));
        content.body = Some(60.0);
        let frame = arrange(WIDTH, &content);
        assert_eq!((frame.height, frame.summary.1), (108.0, 12.0));
        assert_eq!(frame.body, (72.0, 36.0));
    }

    #[test]
    fn buttons_and_progress_go_below() {
        let content = Content {
            summary: 20.0,
            progress: true,
            buttons: 4,
            button_text: 20.0,
            ..Content::default()
        };
        let frame = arrange(WIDTH, &content);
        assert_eq!(frame.progress.unwrap().y, 40.0);
        let tops: Vec<f32> = frame.buttons.iter().map(|rect| rect.y).collect();
        assert_eq!(tops, [54.0, 54.0, 54.0, 92.0]);
        let last = frame.buttons[2];
        assert!((last.x + last.width - (WIDTH - PADDING)).abs() < 0.01);
        assert_eq!(frame.height, 92.0 + 30.0 + PADDING);
        // Two share the whole width.
        assert_eq!(button_width(WIDTH, 2), 146.0);
    }
}
