//! Where the picture goes and the input comes from.

mod devices;
mod tty;
mod winit;

use std::error::Error;
use std::io;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::format::FormatSet;
use smithay::backend::egl::EGLDevice;
use smithay::backend::renderer::ImportDma;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::input::keyboard::LedState;
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::calloop::LoopHandle;

use crate::config::{Config, Input};
use crate::state::State;

pub enum Backend {
    /// In a window of another compositor, for development.
    Window(Box<winit::Backend>),
    /// On real hardware.
    Terminal(Box<tty::Backend>),
}

/// Opens a window if there is something to show it, and otherwise takes over the
/// virtual terminal.
pub fn init(loop_handle: &LoopHandle<'static, State>) -> Result<Backend, Box<dyn Error>> {
    let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if is_set("WAYLAND_DISPLAY") || is_set("DISPLAY") {
        winit::init(loop_handle).map(|backend| Backend::Window(Box::new(backend)))
    } else {
        tty::init(loop_handle).map(|backend| Backend::Terminal(Box::new(backend)))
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

    /// The same for one output.
    pub fn queue_redraw_of(&mut self, output: &Output) {
        match self {
            // It shows all of them in one picture.
            Self::Window(window) => window.queue_redraw(),
            Self::Terminal(terminal) => terminal.queue_redraw_of(output),
        }
    }

    /// For one output, or for all of them.
    pub fn queue_redraw_on(&mut self, output: Option<&Output>) {
        match output {
            Some(output) => self.queue_redraw_of(output),
            None => self.queue_redraw(),
        }
    }

    /// Whether this cursor is part of the picture. In a window, the compositor around
    /// it draws the ones that have a name.
    pub fn draws(&self, cursor: &CursorImageStatus) -> bool {
        match cursor {
            CursorImageStatus::Hidden => false,
            CursorImageStatus::Named(_) => !self.is_nested(),
            CursorImageStatus::Surface(_) => true,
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

    /// Follows new settings for mice and touchpads.
    pub fn configure_devices(&mut self, input: &Input) {
        if let Self::Terminal(terminal) = self {
            terminal.configure_devices(input);
        }
    }

    pub fn switch_terminal(&mut self, number: i32) {
        if let Self::Terminal(terminal) = self {
            terminal.switch_terminal(number);
        }
    }

    /// Whether the user can see the outputs. Not while another virtual terminal is
    /// shown.
    pub fn is_shown(&self) -> bool {
        match self {
            Self::Window(_) => true,
            Self::Terminal(terminal) => terminal.is_shown(),
        }
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        match self {
            Self::Window(window) => window.renderer(),
            Self::Terminal(terminal) => terminal.renderer(),
        }
    }

    /// How many steps the colours of an output have, if they can be changed.
    pub fn gamma_size(&self, output: &Output) -> Option<usize> {
        match self {
            Self::Window(_) => None,
            Self::Terminal(terminal) => terminal.gamma_size(output),
        }
    }

    /// Changes the colours of an output. The table has all of red, then green, then
    /// blue.
    pub fn set_gamma(&self, output: &Output, table: &[u16]) -> io::Result<()> {
        match self {
            Self::Window(_) => Err(io::ErrorKind::Unsupported.into()),
            Self::Terminal(terminal) => terminal.set_gamma(output, table),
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

    /// Follows new settings for outputs, except for their positions.
    pub fn reconfigure_outputs(&mut self, old: &Config) {
        if let Backend::Terminal(_) = self.backend {
            self.reset_outputs(old);
        }
    }
}
