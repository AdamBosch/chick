//! Where the picture goes and the input comes from.

mod devices;
mod tty;
mod winit;

use std::error::Error;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::format::FormatSet;
use smithay::backend::egl::EGLDevice;
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::input::keyboard::LedState;
use smithay::input::pointer::CursorImageStatus;
use smithay::reexports::calloop::LoopHandle;

use crate::config::Config;
use crate::state::State;

pub enum Backend {
    /// In a window of another compositor, for development.
    Window(Box<winit::Backend>),
    /// On real hardware.
    Terminal(Box<tty::Backend>),
}

/// Opens a window if there is something to show it, and otherwise takes over the
/// virtual terminal.
pub fn init(
    loop_handle: &LoopHandle<'static, State>,
    config: &Config,
) -> Result<Backend, Box<dyn Error>> {
    let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if is_set("WAYLAND_DISPLAY") || is_set("DISPLAY") {
        winit::init(loop_handle).map(|backend| Backend::Window(Box::new(backend)))
    } else {
        tty::init(loop_handle, config).map(|backend| Backend::Terminal(Box::new(backend)))
    }
}

impl Backend {
    pub fn is_nested(&self) -> bool {
        matches!(self, Self::Window(_))
    }

    /// Draws everything that changed, as soon as an output can show it.
    pub fn queue_redraw(&mut self) {
        match self {
            Self::Window(window) => window.queue_redraw(),
            Self::Terminal(terminal) => terminal.queue_redraw(),
        }
    }

    pub fn set_title(&mut self, title: String) {
        if let Self::Window(window) = self {
            window.set_title(title);
        }
    }

    pub fn show_cursor(&self, cursor: &CursorImageStatus) {
        // On a terminal, it is part of the picture.
        if let Self::Window(window) = self {
            window.show_cursor(cursor);
        }
    }

    pub fn set_leds(&mut self, leds: LedState) {
        if let Self::Terminal(terminal) = self {
            terminal.set_leds(leds);
        }
    }

    pub fn switch_terminal(&mut self, number: i32) {
        if let Self::Terminal(terminal) = self {
            terminal.switch_terminal(number);
        }
    }

    fn renderer(&mut self) -> &mut GlesRenderer {
        match self {
            Self::Window(window) => window.renderer(),
            Self::Terminal(terminal) => terminal.renderer(),
        }
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        let result = self.renderer().import_dmabuf(dmabuf, None);
        if let Err(error) = &result {
            tracing::debug!("cannot use the buffer of a client: {error}");
        }
        result.is_ok()
    }

    /// The buffers clients can share, and the device number of the GPU.
    pub fn dmabuf_formats(&mut self) -> (FormatSet, Option<u64>) {
        let renderer = self.renderer();
        let node = EGLDevice::device_for_display(renderer.egl_context().display())
            .and_then(|device| device.try_get_render_node());
        let node = node.unwrap_or_else(|error| {
            tracing::warn!("cannot find the GPU: {error}");
            None
        });
        (renderer.dmabuf_formats(), node.map(|node| node.dev_id()))
    }
}

impl State {
    /// Starts to use the outputs that are there.
    pub fn find_outputs(&mut self) {
        match self.backend {
            Backend::Window(_) => self.plug_output(),
            Backend::Terminal(_) => self.scan_outputs(),
        }
    }
}
