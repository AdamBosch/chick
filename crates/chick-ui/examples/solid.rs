//! Fills the background of every output, including ones plugged in later.
//!
//! Stop it with Ctrl+C.

use chick_common::logging;
use chick_common::theme::{Color, Theme};
use chick_ui::{App, Canvas, Error, Layer, LayerOptions, Output, Rect, SurfaceId, Ui};

struct Solid {
    color: Color,
}

impl App for Solid {
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        let surface = ui.layer_surface(LayerOptions {
            output: Some(output.id),
            layer: Layer::Bottom,
            exclusive_zone: -1,
            click_through: true,
            ..LayerOptions::new("chick-ui-solid")
        });
        println!("added {output:?}, showing {surface:?}");
    }

    fn output_changed(&mut self, _ui: &mut Ui<Self>, output: &Output) {
        println!("changed {output:?}");
    }

    fn output_removed(&mut self, _ui: &mut Ui<Self>, output: &Output) {
        println!("removed {:?}", output.name);
    }

    fn closed(&mut self, _ui: &mut Ui<Self>, surface: SurfaceId) {
        println!("closed {surface:?}");
    }

    fn draw(&mut self, surface: SurfaceId, canvas: &mut Canvas) {
        let (width, height) = canvas.size();
        println!("draw {surface:?}: {width}x{height} at {}", canvas.scale());
        canvas.rect(Rect::new(0.0, 0.0, width, height), self.color);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    logging::init();
    let color = Theme::load()?.colors.accent;
    chick_ui::run(|_| Ok::<_, Error>(Solid { color }))?;
    Ok(())
}
