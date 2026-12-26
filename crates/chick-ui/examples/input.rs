//! A small panel with a text field and a scroll counter, to try the keyboard
//! and pointer. Events are printed. Escape or a click on the red button ends it.

use chick_common::logging;
use chick_common::theme::Theme;
use chick_ui::{
    Anchor, App, BTN_LEFT, Canvas, CursorIcon, Error, Fonts, KeyboardEvent, KeyboardInteractivity,
    Keysym, LayerOptions, PointerEvent, PointerKind, Rect, SurfaceId, TextStyle, Ui,
};

const FIELD: Rect = Rect::new(20.0, 20.0, 360.0, 40.0);
const BUTTON: Rect = Rect::new(320.0, 80.0, 60.0, 40.0);

struct Input {
    theme: Theme,
    fonts: Fonts,
    typed: String,
    layout: u32,
    scrolled: f64,
    on_button: bool,
}

impl App for Input {
    fn keyboard(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: KeyboardEvent) {
        match event {
            KeyboardEvent::Enter => println!("keyboard enter"),
            KeyboardEvent::Leave => println!("keyboard leave"),
            KeyboardEvent::Release(_) => {}
            KeyboardEvent::Modifiers { modifiers, layout } => {
                println!("{modifiers:?}, layout {layout}");
                self.layout = layout;
            }
            KeyboardEvent::Press(ref key) | KeyboardEvent::Repeat(ref key) => {
                let repeat = matches!(event, KeyboardEvent::Repeat(_));
                println!("key {:?}, text {:?}, repeat {repeat}", key.keysym, key.text);
                match (key.keysym, &key.text) {
                    (Keysym::Escape, _) => ui.exit(),
                    (Keysym::BackSpace, _) => drop(self.typed.pop()),
                    (_, Some(text)) => self.typed.push_str(text),
                    _ => {}
                }
            }
        }
        ui.redraw(surface);
    }

    fn pointer(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: PointerEvent) {
        if event.kind != PointerKind::Motion {
            println!("{event:?}");
        }
        match event.kind {
            PointerKind::Scroll(scroll) => self.scrolled += scroll.pixels.1,
            PointerKind::Press(BTN_LEFT) if self.on_button => ui.exit(),
            _ => {}
        }
        let on_button = event.kind != PointerKind::Leave && BUTTON.contains(event.position);
        let changed = std::mem::replace(&mut self.on_button, on_button) != on_button;
        if changed || matches!(event.kind, PointerKind::Scroll(_)) {
            ui.redraw(surface);
        }
        ui.set_cursor(
            surface,
            if on_button {
                CursorIcon::Pointer
            } else if FIELD.contains(event.position) {
                CursorIcon::Text
            } else {
                CursorIcon::Default
            },
        );
    }

    fn closed(&mut self, ui: &mut Ui<Self>, _surface: SurfaceId) {
        ui.exit();
    }

    fn draw(&mut self, _surface: SurfaceId, canvas: &mut Canvas) {
        println!("draw");
        let colors = &self.theme.colors;
        let (width, height) = canvas.size();
        let all = Rect::new(0.0, 0.0, width, height);
        canvas.rounded_rect(all, 10.0, colors.background);
        canvas.border(all, 10.0, 1.0, colors.border);
        canvas.rounded_rect(FIELD, 6.0, colors.surface);
        let button = if self.on_button {
            colors.urgent
        } else {
            colors.surface
        };
        canvas.rounded_rect(BUTTON, 6.0, button);

        let style = TextStyle {
            max_width: Some(FIELD.width - 20.0),
            ..TextStyle::default()
        };
        let status = format!("Layout {}, scrolled {:.0}", self.layout, self.scrolled);
        for (text, y) in [(&self.typed, FIELD.y), (&status, BUTTON.y)] {
            let text = self.fonts.layout(text, &style);
            let y = y + (40.0 - text.height()) / 2.0;
            canvas.text(&mut self.fonts, &text, 30.0, y, colors.text);
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    logging::init();
    let theme = Theme::load()?;
    let input = chick_ui::run(|ui| {
        ui.layer_surface(LayerOptions {
            anchor: Anchor::empty(),
            size: (400, 140),
            keyboard: KeyboardInteractivity::Exclusive,
            ..LayerOptions::new("chick-ui-input")
        });
        Ok::<_, Error>(Input {
            fonts: Fonts::new(&theme.font),
            theme,
            typed: String::new(),
            layout: 0,
            scrolled: 0.0,
            on_button: false,
        })
    })?;
    println!("typed {:?}", input.typed);
    Ok(())
}
