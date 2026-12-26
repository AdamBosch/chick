//! Runs in a window of another compositor, for development.
//!
//! To try several outputs, the window can be split into two. They are next to each
//! other in it, whatever position they have.

use std::error::Error;

use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::{Frame, Renderer};
use smithay::backend::winit::{self, WinitEvent, WinitGraphicsBackend};
use smithay::input::pointer::CursorImageStatus;
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::winit::dpi::LogicalSize;
use smithay::reexports::winit::window::Window;
use smithay::utils::{Physical, Rectangle, Size, Transform};

use crate::render::{Scene, background};
use crate::screen::Screen;
use crate::state::State;

pub struct Backend {
    graphics: WinitGraphicsBackend<GlesRenderer>,
    damage: OutputDamageTracker,
    title: String,
}

pub fn init(loop_handle: &LoopHandle<'static, State>) -> Result<Backend, Box<dyn Error>> {
    let attributes = Window::default_attributes()
        .with_inner_size(LogicalSize::new(1280.0, 800.0))
        .with_title("chick-wm");
    let (graphics, events) =
        winit::init_from_attributes::<GlesRenderer>(attributes).map_err(|error| {
            format!("cannot open a window, which needs a running Wayland or X11 session: {error}")
        })?;
    loop_handle
        .insert_source(events, |event, (), state| state.on_window_event(event))
        .map_err(|error| error.error)?;
    let damage = tracker(graphics.window_size(), graphics.scale_factor());
    Ok(Backend {
        graphics,
        damage,
        title: String::new(),
    })
}

/// OpenGL has the origin at the bottom, so everything is drawn upside down.
fn tracker(size: Size<i32, Physical>, scale: f64) -> OutputDamageTracker {
    OutputDamageTracker::new(size, scale, Transform::Flipped180)
}

/// Changes the size of an output.
fn resize(output: &Output, size: Size<i32, Physical>, scale: f64) {
    let mode = OutputMode {
        size,
        // The real one is unknown, and clients only take it as a hint.
        refresh: 60_000,
    };
    let old = output.current_mode();
    output.change_current_state(Some(mode), None, Some(Scale::Fractional(scale)), None);
    output.set_preferred(mode);
    if let Some(old) = old.filter(|old| *old != mode) {
        output.delete_mode(old);
    }
}

impl Backend {
    pub fn renderer(&mut self) -> &mut GlesRenderer {
        self.graphics.renderer()
    }

    pub fn set_title(&mut self, title: String) {
        if self.title != title {
            self.graphics.window().set_title(&title);
            self.title = title;
        }
    }

    /// Draws once the window can show something new.
    pub fn queue_redraw(&self) {
        self.graphics.window().request_redraw();
    }

    pub fn show_cursor(&self, cursor: &CursorImageStatus) {
        let window = self.graphics.window();
        if let CursorImageStatus::Named(icon) = cursor {
            window.set_cursor(*icon);
        }
        window.set_cursor_visible(matches!(cursor, CursorImageStatus::Named(_)));
    }
}

impl State {
    /// Adds the first or second output, or removes the second one.
    pub fn plug_output(&mut self) {
        let super::Backend::Window(_) = &self.backend else {
            return;
        };
        if let [_, second, ..] = &self.screens[..] {
            let output = second.output.clone();
            self.resize_outputs(1);
            self.remove_output(&output);
            return;
        }
        let output = Output::new(
            format!("WINIT-{}", self.screens.len() + 1),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "chick".to_owned(),
                model: "window".to_owned(),
            },
        );
        let count = self.screens.len() + 1;
        // First, so that no window gets a size in between.
        let (size, scale) = self.resize_outputs(count);
        resize(&output, size, scale);
        self.add_output(output);
    }

    /// Splits the window between this many outputs. Returns what each gets.
    fn resize_outputs(&mut self, count: usize) -> (Size<i32, Physical>, f64) {
        let super::Backend::Window(window) = &mut self.backend else {
            return Default::default();
        };
        let (size, scale) = (
            window.graphics.window_size(),
            window.graphics.scale_factor(),
        );
        window.damage = tracker(size, scale);
        let part = (size.w / count.max(1) as i32, size.h).into();
        for screen in &self.screens {
            resize(&screen.output, part, scale);
        }
        self.place_screens();
        (part, scale)
    }

    fn on_window_event(&mut self, event: WinitEvent) {
        match event {
            WinitEvent::Resized { .. } => {
                self.resize_outputs(self.screens.len());
            }
            WinitEvent::Redraw => {
                self.refresh_pointer();
                self.drawn_at = self.now();
                let outputs = self.screens.iter().map(|screen| screen.output.clone());
                let outputs = outputs.collect::<Vec<_>>();
                for output in &outputs {
                    self.update_backdrop(output);
                }
                let result = self.draw_window();
                if let Err(error) = &result {
                    tracing::error!("cannot draw: {error}");
                }
                for output in outputs {
                    if result.is_ok() {
                        self.on_covered(&output);
                    }
                    self.keep_moving(&output, matches!(result, Ok(true)));
                    match result {
                        // The window tells when it is time for the next frame.
                        Ok(true) => self.send_frames(&output),
                        _ => self.send_frames_soon(&output),
                    }
                }
            }
            WinitEvent::Input(event) => self.on_input(event),
            WinitEvent::Focus(false) => self.release_keys(),
            WinitEvent::Focus(true) => {}
            WinitEvent::CloseRequested => self.stop(),
        }
    }

    /// Returns whether anything changed.
    fn draw_window(&mut self) -> Result<bool, Box<dyn Error>> {
        let super::Backend::Window(window) = &mut self.backend else {
            return Ok(false);
        };
        let Backend {
            graphics, damage, ..
        } = &mut **window;
        let size = graphics.window_size();
        if size.is_empty() {
            return Ok(false);
        }
        let pointer = self.seat.get_pointer();
        let pointer = pointer.map(|p| p.current_location()).unwrap_or_default();
        let mut elements = Vec::new();
        let mut x = 0;
        for screen in &self.screens {
            let mode = screen.output.current_mode();
            let part = mode.map(|mode| mode.size).unwrap_or_default();
            let scene = Scene {
                screens: &self.screens,
                screen,
                layers: &self.layers,
                menus: &self.x11.menus,
                now: self.drawn_at,
                lock: self.lock.as_ref(),
                cursor: &self.cursor,
                // The window shows it.
                named_cursor: None,
                pointer,
                region: Rectangle::new((x, 0).into(), part),
            };
            elements.extend(scene.elements(graphics.renderer()));
            x += part.w;
        }
        let background = background(
            self.lock.as_ref(),
            self.screens.iter().any(Screen::has_fullscreen),
            &self.theme.colors,
        );

        {
            // The age can only be asked while OpenGL draws to the window, which it
            // does not after using the buffers of clients. Starting a frame, even
            // an empty one, changes that.
            let (renderer, mut framebuffer) = graphics.bind()?;
            let frame = renderer.render(&mut framebuffer, size, Transform::Normal)?;
            let _ = frame.finish()?;
        }
        let age = graphics.buffer_age().unwrap_or(0);
        let changed = {
            let (renderer, mut framebuffer) = graphics.bind()?;
            let result =
                damage.render_output(renderer, &mut framebuffer, age, &elements, background)?;
            result.damage.cloned()
        };
        if let Some(changed) = &changed {
            graphics.submit(Some(changed))?;
        }
        Ok(changed.is_some())
    }
}
