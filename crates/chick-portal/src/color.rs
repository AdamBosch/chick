//! Lets the user pick a colour from the screen, which is frozen meanwhile.

use chick_ui::calloop::channel::Channel;
use chick_ui::capture::{Region, Shot};
use chick_ui::{
    App, BTN_LEFT, BTN_RIGHT, Canvas, CursorIcon, Image, KeyboardEvent, KeyboardInteractivity,
    Keysym, Layer, LayerOptions, Output, PointerEvent, PointerKind, Rect, SurfaceId, Ui,
};

/// `None` if the user does not want to, or if something arrives through `cancel`.
pub fn pick(shots: Vec<Shot>, cancel: Channel<()>) -> Result<Option<[u8; 3]>, String> {
    let shots = shots.into_iter().filter_map(|shot| {
        let picture = &shot.picture;
        let pixels = picture.pixels().to_vec();
        let image = Image::from_rgba(picture.width(), picture.height(), pixels)?;
        Some((shot, image))
    });
    let picker = Picker {
        shots: shots.collect(),
        surfaces: Vec::new(),
        color: None,
    };
    let picker = chick_ui::run(|ui: &mut Ui<Picker>| {
        ui.loop_handle()
            .insert_source(cancel, |_, (), state| {
                state.app.color = None;
                state.ui.exit();
            })
            .map_err(|error| chick_ui::Error::EventLoop(error.error))?;
        Ok::<_, chick_ui::Error>(picker)
    });
    picker
        .map(|picker| picker.color)
        .map_err(|error| error.to_string())
}

struct Picker {
    shots: Vec<(Shot, Image)>,
    /// Each with its position in `shots`.
    surfaces: Vec<(SurfaceId, usize)>,
    color: Option<[u8; 3]>,
}

impl Picker {
    fn shot(&self, surface: SurfaceId) -> Option<&(Shot, Image)> {
        let mut surfaces = self.surfaces.iter();
        let (_, index) = surfaces.find(|(id, _)| *id == surface)?;
        self.shots.get(*index)
    }
}

/// The colour at a position on an output, in logical pixels.
fn color_at(shot: &Shot, (x, y): (f64, f64)) -> [u8; 3] {
    let scale = |length: u32, logical: i32| f64::from(length) / f64::from(logical.max(1));
    let x = x * scale(shot.picture.width(), shot.area.width);
    let y = y * scale(shot.picture.height(), shot.area.height);
    let [r, g, b, _] = shot.picture.pixel(x.floor() as i64, y.floor() as i64);
    [r, g, b]
}

impl App for Picker {
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        let area = Region {
            x: output.position.0,
            y: output.position.1,
            width: output.size.0,
            height: output.size.1,
        };
        let Some(index) = self.shots.iter().position(|(shot, _)| shot.area == area) else {
            return;
        };
        let surface = ui.layer_surface(LayerOptions {
            output: Some(output.id),
            layer: Layer::Overlay,
            // Also over bars.
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::Exclusive,
            ..LayerOptions::new("chick-portal")
        });
        if let Some(surface) = surface {
            ui.set_cursor(surface, CursorIcon::Crosshair);
            self.surfaces.push((surface, index));
        }
    }

    fn closed(&mut self, ui: &mut Ui<Self>, _: SurfaceId) {
        ui.exit();
    }

    fn pointer(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: PointerEvent) {
        match event.kind {
            PointerKind::Press(BTN_LEFT) => {
                let shot = self.shot(surface);
                self.color = shot.map(|(shot, _)| color_at(shot, event.position));
                ui.exit();
            }
            PointerKind::Press(BTN_RIGHT) => ui.exit(),
            _ => {}
        }
    }

    fn keyboard(&mut self, ui: &mut Ui<Self>, _: SurfaceId, event: KeyboardEvent) {
        if let KeyboardEvent::Press(key) = event
            && key.keysym == Keysym::Escape
        {
            ui.exit();
        }
    }

    fn draw(&mut self, surface: SurfaceId, canvas: &mut Canvas) {
        let (width, height) = canvas.size();
        if let Some((_, image)) = self.shot(surface) {
            canvas.image(image, Rect::new(0.0, 0.0, width, height));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chick_ui::capture::Picture;

    #[test]
    fn finds_the_pixel_below_the_pointer() {
        let mut picture = Picture::empty(20, 10).unwrap();
        picture.row_mut(9, 19, 20)[0] = [1, 2, 3, 255];
        let area = "100,0 10x5".parse().unwrap();
        let shot = Shot { area, picture };
        assert_eq!(color_at(&shot, (9.5, 4.9)), [1, 2, 3]);
        assert_eq!(color_at(&shot, (9.4, 4.9)), [0, 0, 0]);
        assert_eq!(color_at(&shot, (50.0, 50.0)), [1, 2, 3]);
    }
}
