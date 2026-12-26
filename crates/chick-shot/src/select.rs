//! The overlay for choosing a region with the mouse.

use std::io;
use std::thread::JoinHandle;

use chick_common::theme::{Color, Theme};
use chick_ui::client::{Connection, Proxy};
use chick_ui::{
    App, BTN_LEFT, BTN_RIGHT, Canvas, CursorIcon, Fonts, Image, KeyboardEvent,
    KeyboardInteractivity, Keysym, Layer, LayerOptions, Output, PointerEvent, PointerKind, Rect,
    SurfaceId, TextStyle, Ui,
};

use crate::compose::Shot;
use crate::region::Region;

/// Movement of the mouse, in logical pixels, that still counts as a click.
const CLICK: f64 = 3.0;

/// Between the label and the region, and around its text.
const GAP: f32 = 6.0;

/// Lets the user choose a region. `None` if that was cancelled.
///
/// Each output shows its part of `shots`, as if the screen were frozen. Without
/// one, the screen stays visible as it is.
pub fn select(shots: &[Shot], theme: Theme) -> Result<Option<Region>, chick_ui::Error> {
    let font = theme.font.clone();
    // Takes a while, and the first frame does not need them.
    let fonts = std::thread::Builder::new()
        .spawn(move || Fonts::new(&font))
        .map_err(warn_without_label)
        .ok();
    let pictures = shots.iter().filter_map(|shot| {
        let picture = &shot.picture;
        let pixels = picture.pixels().to_vec();
        let image = Image::from_rgba(picture.width(), picture.height(), pixels)?;
        Some((shot.area, image))
    });
    let selector = Selector {
        pictures: pictures.collect(),
        screens: Vec::new(),
        theme,
        label: Label::Loading(fonts),
        drag: None,
        chosen: None,
        connection: None,
    };
    let mut selector = chick_ui::run(|_| Ok::<_, chick_ui::Error>(selector))?;

    // The surfaces are gone now, but the compositor may not know that yet.
    // Whoever takes a picture next must not see them.
    if let Some(connection) = selector.connection.take()
        && let Err(error) = connection.roundtrip()
    {
        tracing::debug!("the overlay may still be visible: {error}");
    }
    Ok(selector.chosen)
}

fn warn_without_label(error: io::Error) {
    tracing::warn!("cannot load the fonts, so the size is not shown: {error}");
}

struct Selector {
    pictures: Vec<(Region, Image)>,
    screens: Vec<Screen>,
    theme: Theme,
    label: Label,
    drag: Option<Drag>,
    chosen: Option<Region>,
    connection: Option<Connection>,
}

struct Screen {
    surface: SurfaceId,
    area: Region,
    /// The position in `pictures`.
    picture: Option<usize>,
}

/// The button is held down. Both ends are in the compositor's space.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    start: (f64, f64),
    end: (f64, f64),
    /// It was more than a click.
    moved: bool,
}

/// The fonts for the size of the region.
enum Label {
    Loading(Option<JoinHandle<Fonts>>),
    Ready(Box<Fonts>),
}

impl Label {
    fn fonts(&mut self) -> Option<&mut Fonts> {
        if let Self::Loading(thread) = self {
            *self = Self::Ready(Box::new(thread.take()?.join().ok()?));
        }
        match self {
            Self::Ready(fonts) => Some(fonts),
            Self::Loading(_) => None,
        }
    }
}

impl Drag {
    fn new(start: (f64, f64)) -> Self {
        Self {
            start,
            end: start,
            moved: false,
        }
    }

    fn move_to(&mut self, end: (f64, f64)) {
        self.end = end;
        let far = |a: f64, b: f64| (a - b).abs() >= CLICK;
        self.moved |= far(self.start.0, end.0) || far(self.start.1, end.1);
    }

    /// `None` for a click, and outside of all screens.
    fn region(&self, screens: impl Iterator<Item = Region>) -> Option<Region> {
        let region = Region::between(self.start, self.end);
        self.moved
            .then(|| region.intersection(&Region::around(screens)?))?
    }
}

impl Selector {
    fn region(&self) -> Option<Region> {
        let screens = self.screens.iter().map(|screen| screen.area);
        self.drag?.region(screens)
    }

    fn screen(&self, surface: SurfaceId) -> Option<&Screen> {
        self.screens.iter().find(|s| s.surface == surface)
    }

    /// Changes the drag, and redraws the outputs where that is visible.
    fn update(&mut self, ui: &mut Ui<Self>, change: impl FnOnce(&mut Option<Drag>)) {
        let before = self.region();
        change(&mut self.drag);
        let after = self.region();
        if before == after {
            return;
        }
        for screen in &self.screens {
            let shows = |region: Option<Region>| region?.intersection(&screen.area);
            // The size is shown on one output, but changes with the others.
            if shows(before).is_some() || shows(after).is_some() {
                ui.redraw(screen.surface);
            }
        }
    }
}

impl App for Selector {
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        let area = Region {
            x: output.position.0,
            y: output.position.1,
            width: output.size.0,
            height: output.size.1,
        };
        let surface = ui.layer_surface(LayerOptions {
            output: Some(output.id),
            layer: Layer::Overlay,
            // Also over bars.
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::Exclusive,
            ..LayerOptions::new("chick-shot")
        });
        let Some(surface) = surface else {
            return;
        };
        ui.set_cursor(surface, CursorIcon::Crosshair);
        if self.connection.is_none() {
            let backend = ui.wl_surface(surface).and_then(|s| s.backend().upgrade());
            self.connection = backend.map(Connection::from_backend);
        }
        self.screens.push(Screen {
            surface,
            area,
            picture: self.pictures.iter().position(|(shot, _)| *shot == area),
        });
    }

    /// Without it, the user may not see what is being chosen.
    fn closed(&mut self, ui: &mut Ui<Self>, _: SurfaceId) {
        self.chosen = None;
        ui.exit();
    }

    fn pointer(&mut self, ui: &mut Ui<Self>, surface: SurfaceId, event: PointerEvent) {
        let Some(area) = self.screen(surface).map(|screen| screen.area) else {
            return;
        };
        // While a button is held, the position may be outside of the surface.
        let position = (
            f64::from(area.x) + event.position.0,
            f64::from(area.y) + event.position.1,
        );
        match event.kind {
            PointerKind::Press(BTN_LEFT) => {
                self.update(ui, |drag| *drag = Some(Drag::new(position)));
            }
            PointerKind::Enter | PointerKind::Motion => self.update(ui, |drag| {
                if let Some(drag) = drag {
                    drag.move_to(position);
                }
            }),
            PointerKind::Release(BTN_LEFT) => {
                let Some(drag) = self.drag else {
                    return;
                };
                self.chosen = if drag.moved {
                    self.region()
                } else {
                    let mut areas = self.screens.iter().map(|screen| screen.area);
                    areas.find(|area| area.contains(drag.start))
                };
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
        let Some(screen) = self.screens.iter().find(|s| s.surface == surface) else {
            return;
        };
        let (width, height) = canvas.size();
        let all = Rect::new(0.0, 0.0, width, height);
        if let Some(index) = screen.picture {
            canvas.image(&self.pictures[index].1, all);
        }
        let shade = Color {
            a: 0x80,
            ..self.theme.colors.background
        };
        let region = self.region();
        let Some(visible) = region.and_then(|region| region.intersection(&screen.area)) else {
            canvas.rect(all, shade);
            return;
        };
        let local = |region: Region| {
            Rect::new(
                (region.x - screen.area.x) as f32,
                (region.y - screen.area.y) as f32,
                region.width as f32,
                region.height as f32,
            )
        };
        let hole = local(visible);
        for part in around(all, hole) {
            canvas.rect(part, shade);
        }

        // Outside of the region, so that all of it can be seen. Where it goes on
        // on another output, the border is off this one.
        let Some(region) = region else {
            return;
        };
        let line = self.theme.border.width.max(1) as f32;
        canvas.border(
            local(region).inset(-line),
            0.0,
            line,
            self.theme.colors.accent,
        );

        // On the output with the bottom right corner.
        let corner = (region.right() as f64 - 1.0, region.bottom() as f64 - 1.0);
        if !screen.area.contains(corner) {
            return;
        }
        let Some(fonts) = self.label.fonts() else {
            return;
        };
        let text = format!("{} × {}", region.width, region.height);
        let text = fonts.layout(&text, &TextStyle::default());
        let size = (text.width() + 2.0 * GAP, text.height() + GAP);
        let label = place_label(hole, size, (width, height));
        let radius = (self.theme.border.radius as f32).min(size.1 / 2.0);
        canvas.rounded_rect(label, radius, self.theme.colors.background);
        let (x, y) = (label.x + GAP, label.y + GAP / 2.0);
        canvas.text(fonts, &text, x, y, self.theme.colors.text);
    }
}

/// What is left of `all` without `hole`, which must be inside of it.
fn around(all: Rect, hole: Rect) -> [Rect; 4] {
    let (right, bottom) = (hole.x + hole.width, hole.y + hole.height);
    [
        Rect::new(0.0, 0.0, all.width, hole.y),
        Rect::new(0.0, bottom, all.width, all.height - bottom),
        Rect::new(0.0, hole.y, hole.x, hole.height),
        Rect::new(right, hole.y, all.width - right, hole.height),
    ]
}

/// Below the right end of the region, or above it, or else inside.
fn place_label(region: Rect, size: (f32, f32), screen: (f32, f32)) -> Rect {
    let bottom = region.y + region.height;
    let y = if bottom + GAP + size.1 <= screen.1 {
        bottom + GAP
    } else if region.y - GAP - size.1 >= 0.0 {
        region.y - GAP - size.1
    } else {
        bottom - GAP - size.1
    };
    let x = (region.x + region.width - size.0).max(0.0);
    Rect::new(x, y, size.0, size.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_clicks_from_drags() {
        let screen: Region = "0,0 100x100".parse().unwrap();
        let mut drag = Drag::new((10.0, 10.0));
        drag.move_to((12.0, 8.0));
        assert_eq!(drag.region([screen].into_iter()), None);
        drag.move_to((14.0, 10.0));
        // Also when it goes back.
        drag.move_to((11.0, 10.0));
        let region = drag.region([screen].into_iter());
        assert_eq!(region, Some("10,10 2x1".parse().unwrap()));
        // No further than the screen.
        drag.move_to((500.0, -20.0));
        let region = drag.region([screen].into_iter());
        assert_eq!(region, Some("10,0 90x11".parse().unwrap()));
    }

    #[test]
    fn shades_everything_else() {
        let all = Rect::new(0.0, 0.0, 100.0, 50.0);
        let hole = Rect::new(10.0, 20.0, 30.0, 5.0);
        let parts = around(all, hole);
        let covered = |point| parts.iter().filter(|part| part.contains(point)).count();
        for x in 0..100 {
            for y in 0..50 {
                let point = (f64::from(x), f64::from(y));
                assert_eq!(
                    covered(point),
                    usize::from(!hole.contains(point)),
                    "{point:?}"
                );
            }
        }
    }

    #[test]
    fn keeps_the_label_on_the_screen() {
        let place = |region: [f32; 4]| {
            let [x, y, width, height] = region;
            let label = place_label(Rect::new(x, y, width, height), (50.0, 20.0), (200.0, 100.0));
            (label.x, label.y)
        };
        assert_eq!(place([50.0, 10.0, 100.0, 10.0]), (100.0, 26.0));
        assert_eq!(place([50.0, 60.0, 100.0, 40.0]), (100.0, 34.0));
        assert_eq!(place([0.0, 0.0, 200.0, 100.0]), (150.0, 74.0));
        assert_eq!(place([0.0, 0.0, 5.0, 5.0]), (0.0, 11.0));
    }
}
