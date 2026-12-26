//! Shows shapes, an image and text in the corner of every output, to check that
//! they look sharp. Clicks go through it. Stop it with Ctrl+C.

use chick_common::logging;
use chick_common::theme::Theme;
use chick_ui::{
    Anchor, App, Canvas, Error, Fonts, Image, LayerOptions, Margin, Output, Rect, SurfaceId,
    TextStyle, Ui,
};

struct Gallery {
    theme: Theme,
    fonts: Fonts,
    image: Image,
}

impl App for Gallery {
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        ui.layer_surface(LayerOptions {
            output: Some(output.id),
            anchor: Anchor::TOP | Anchor::RIGHT,
            size: (420, 330),
            margin: Margin {
                top: 20,
                right: 20,
                ..Margin::default()
            },
            click_through: true,
            ..LayerOptions::new("chick-ui-gallery")
        });
    }

    fn draw(&mut self, _surface: SurfaceId, canvas: &mut Canvas) {
        let colors = &self.theme.colors;
        let radius = self.theme.border.radius as f32;
        let (width, height) = canvas.size();
        let all = Rect::new(0.0, 0.0, width, height);
        canvas.rounded_rect(all, radius, colors.background);
        canvas.border(all, radius, self.theme.border.width as f32, colors.border);

        // One-pixel lines and gaps show any blur at once.
        for i in 0..20 {
            let line = Rect::new(20.0 + 4.0 * i as f32, 20.0, 1.0, 60.0);
            canvas.rect(line, colors.text);
        }
        canvas.rounded_rect(Rect::new(120.0, 20.0, 60.0, 60.0), 30.0, colors.accent);
        canvas.border(Rect::new(200.0, 20.0, 60.0, 60.0), 30.0, 6.0, colors.urgent);
        canvas.rounded_rect(Rect::new(280.0, 20.0, 60.0, 60.0), 10.0, colors.surface);
        canvas.border(Rect::new(280.0, 20.0, 60.0, 60.0), 10.0, 1.0, colors.accent);
        canvas.image(&self.image, Rect::new(360.0, 20.0, 40.0, 60.0));

        let wide = Some(width - 40.0);
        let one_line = TextStyle {
            max_width: wide,
            ..TextStyle::default()
        };
        let bold = TextStyle {
            size: Some(26.0),
            bold: true,
            ..one_line.clone()
        };
        let wrapped = TextStyle {
            max_lines: 2,
            ..one_line.clone()
        };
        let long = "This sentence is much too long for one line, so it wraps, and what is \
                    left after two lines is cut off with an ellipsis at the end.";
        let scale = format!("Scale {}", canvas.scale());
        let mut y = 95.0;
        for (text, style, color) in [
            (scale.as_str(), &bold, colors.text),
            (
                "fi != => 0O Il1 \u{f015} \u{f240} \u{f1eb}",
                &one_line,
                colors.accent,
            ),
            (
                "Åäö Ελληνικά Кириллица 日本語 العربية",
                &one_line,
                colors.text,
            ),
            ("Emoji 🐤 👩‍🚀 🇸🇪 ❤️", &one_line, colors.text),
            (long, &one_line, colors.muted),
            (long, &wrapped, colors.muted),
        ] {
            let text = self.fonts.layout(text, style);
            canvas.text(&mut self.fonts, &text, 20.0, y, color);
            y += text.height() + 8.0;
        }
    }
}

/// Red grows to the right and green downwards, so swapped colours or sides show.
fn test_image() -> Option<Image> {
    let (width, height) = (80, 120);
    let pixel = |x: u32, y: u32| [(x * 3) as u8, (y * 2) as u8, 60, 255];
    let rows = (0..height).flat_map(|y| (0..width).flat_map(move |x| pixel(x, y)));
    Image::from_rgba(width, height, rows.collect())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    logging::init();
    let theme = Theme::load()?;
    let image = test_image().ok_or("bad image size")?;
    chick_ui::run(|_| {
        let fonts = Fonts::new(&theme.font);
        Ok::<_, Error>(Gallery {
            theme,
            fonts,
            image,
        })
    })?;
    Ok(())
}
