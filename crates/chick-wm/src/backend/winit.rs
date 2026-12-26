//! Runs in a window of another compositor, for development.

use std::error::Error;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::format::FormatSet;
use smithay::backend::egl::EGLDevice;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::{Color32F, Frame, ImportDma, Renderer};
use smithay::backend::winit::{self, WinitEvent, WinitGraphicsBackend};
use smithay::input::pointer::CursorImageStatus;
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::winit::dpi::LogicalSize;
use smithay::reexports::winit::window::Window;
use smithay::utils::{Physical, Size, Transform};

use crate::layout::{Full, Mode};
use crate::render::{Scene, color};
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

fn mode(size: Size<i32, Physical>) -> OutputMode {
    OutputMode {
        size,
        // The real one is unknown, and clients only take it as a hint.
        refresh: 60_000,
    }
}

impl Backend {
    pub fn create_output(&self) -> Output {
        let output = Output::new(
            "WINIT-1".to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "chick".to_owned(),
                model: "window".to_owned(),
            },
        );
        let mode = mode(self.graphics.window_size());
        let scale = Scale::Fractional(self.graphics.scale_factor());
        output.change_current_state(Some(mode), None, Some(scale), Some((0, 0).into()));
        output.set_preferred(mode);
        output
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

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        let result = self.graphics.renderer().import_dmabuf(dmabuf, None);
        if let Err(error) = &result {
            tracing::debug!("cannot use the buffer of a client: {error}");
        }
        result.is_ok()
    }

    /// The buffers clients can share, and the device number of the GPU.
    pub fn dmabuf_formats(&mut self) -> (FormatSet, Option<u64>) {
        let renderer = self.graphics.renderer();
        let node = EGLDevice::device_for_display(renderer.egl_context().display())
            .and_then(|device| device.try_get_render_node());
        let node = node.unwrap_or_else(|error| {
            tracing::warn!("cannot find the GPU: {error}");
            None
        });
        (renderer.dmabuf_formats(), node.map(|node| node.dev_id()))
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
    fn on_window_event(&mut self, event: WinitEvent) {
        match event {
            WinitEvent::Resized { size, scale_factor } => {
                let scale = Scale::Fractional(scale_factor);
                let mode = mode(size);
                let old = self.output.current_mode();
                self.output
                    .change_current_state(Some(mode), None, Some(scale), None);
                self.output.set_preferred(mode);
                if let Some(old) = old.filter(|old| *old != mode) {
                    self.output.delete_mode(old);
                }
                self.backend.damage = tracker(size, scale_factor);
                self.arrange();
            }
            WinitEvent::Redraw => {
                self.refresh_pointer();
                match self.draw() {
                    // The window tells when it is time for the next frame.
                    Ok(true) => self.send_frames(),
                    Ok(false) => self.send_frames_soon(),
                    Err(error) => {
                        tracing::error!("cannot draw: {error}");
                        self.send_frames_soon();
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
    fn draw(&mut self) -> Result<bool, Box<dyn Error>> {
        let size = self.backend.graphics.window_size();
        if size.is_empty() {
            return Ok(false);
        }
        let pointer = self.seat.get_pointer();
        let scene = Scene {
            scale: self.output.current_scale().fractional_scale().into(),
            placed: &self.placed,
            cursor: &self.cursor,
            pointer: pointer.map(|p| p.current_location()).unwrap_or_default(),
        };
        let elements = scene.elements(self.backend.graphics.renderer());
        // Around a fullscreen window that is smaller than the screen.
        let fullscreen = Mode::Full(Full::Fullscreen);
        let background = match self.placed.iter().any(|placed| placed.mode == fullscreen) {
            true => Color32F::BLACK,
            false => color(self.theme.colors.background),
        };

        let Backend {
            graphics, damage, ..
        } = &mut self.backend;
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
