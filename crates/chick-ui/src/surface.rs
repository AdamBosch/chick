//! Surfaces and the buffers behind them.

use smithay_client_toolkit::compositor::FrameCallbackData;
use smithay_client_toolkit::reexports::client::QueueHandle;
use smithay_client_toolkit::reexports::client::protocol::wl_shm;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::wp_viewport::WpViewport;
use smithay_client_toolkit::seat::pointer::CursorIcon;
use smithay_client_toolkit::session_lock::SessionLockSurface;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerSurface,
};
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};

use crate::app::{App, Error, State};
use crate::canvas::Canvas;
use crate::output::OutputId;
use crate::scale::Scale;

/// Never reused while the program runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfaceId(pub(crate) u64);

/// How to place a layer-shell surface.
///
/// ```
/// use chick_ui::{Anchor, LayerOptions};
/// let bar = LayerOptions {
///     anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
///     size: (0, 36),
///     exclusive_zone: 36,
///     ..LayerOptions::new("chick-bar")
/// };
/// ```
#[derive(Debug, Clone)]
pub struct LayerOptions {
    /// Lets users write compositor rules for the surface.
    pub namespace: String,
    /// `None` lets the compositor choose, usually the focused output.
    pub output: Option<OutputId>,
    pub layer: Layer,
    pub anchor: Anchor,
    /// Zero fills the space between two opposite anchors. It is only allowed
    /// if both of these are set.
    pub size: (u32, u32),
    /// Space to keep free of windows. -1 ignores the space others reserve.
    pub exclusive_zone: i32,
    pub margin: Margin,
    pub keyboard: KeyboardInteractivity,
    /// Let clicks go to what is below.
    pub click_through: bool,
}

/// Distances from the anchored edges.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Margin {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl LayerOptions {
    /// Covers a whole output on the top layer, below the space others reserve.
    pub fn new(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            output: None,
            layer: Layer::Top,
            anchor: Anchor::all(),
            size: (0, 0),
            exclusive_zone: 0,
            margin: Margin::default(),
            keyboard: KeyboardInteractivity::None,
            click_through: false,
        }
    }

    /// The size with zeros the protocol does not allow made valid, since the
    /// compositor would end the connection over them.
    pub(crate) fn valid_size(&self, (width, height): (u32, u32)) -> (u32, u32) {
        let stretches = |edges| self.anchor.contains(edges);
        let fix = |length: u32, edges| {
            if stretches(edges) {
                length
            } else {
                length.max(1)
            }
        };
        (
            fix(width, Anchor::LEFT | Anchor::RIGHT),
            fix(height, Anchor::TOP | Anchor::BOTTOM),
        )
    }
}

/// Exact scaling. Both parts are needed, or whole scales are used instead.
pub(crate) struct Fractional {
    pub scale: WpFractionalScaleV1,
    pub viewport: WpViewport,
}

pub(crate) enum Role {
    Layer {
        layer: LayerSurface,
        options: LayerOptions,
    },
    Lock(SessionLockSurface),
}

pub(crate) struct Surface {
    // Before `role`, because it must be destroyed before the surface.
    pub fractional: Option<Fractional>,
    pub role: Role,
    /// Where it was placed. `None` if the compositor chose.
    pub output: Option<OutputId>,
    pub cursor: CursorIcon,
    scale: Scale,
    /// In logical pixels. `None` until the compositor allows drawing.
    size: Option<(u32, u32)>,
    /// The size and scale of the last frame.
    drawn: Option<((u32, u32), Scale)>,
    /// The program asked for a redraw.
    dirty: bool,
    /// A configure was acknowledged, which only counts after a commit.
    needs_commit: bool,
    /// Without one, a commit is an error for lock surfaces.
    has_frame: bool,
    /// The compositor has not shown the last frame yet.
    waiting: bool,
    buffers: Option<Buffers>,
}

impl Drop for Fractional {
    fn drop(&mut self) {
        self.scale.destroy();
        self.viewport.destroy();
    }
}

impl Surface {
    pub fn new(
        role: Role,
        output: Option<OutputId>,
        fractional: Option<Fractional>,
        scale: Scale,
    ) -> Self {
        Self {
            fractional,
            role,
            output,
            cursor: CursorIcon::Default,
            scale,
            size: None,
            drawn: None,
            dirty: false,
            needs_commit: false,
            has_frame: false,
            waiting: false,
            buffers: None,
        }
    }

    pub fn wl_surface(&self) -> &WlSurface {
        match &self.role {
            Role::Layer { layer, .. } => layer.wl_surface(),
            Role::Lock(lock) => lock.wl_surface(),
        }
    }

    pub fn size(&self) -> Option<(u32, u32)> {
        self.size
    }

    pub fn redraw(&mut self) {
        self.dirty = true;
    }

    /// The last frame was shown, so it makes sense to draw another.
    pub fn frame_shown(&mut self) {
        self.waiting = false;
    }

    pub fn configure(&mut self, (width, height): (u32, u32)) {
        // Zero means the program may choose.
        let choose = |given: u32, wanted: u32| if given == 0 { wanted.max(1) } else { given };
        let wanted = match &self.role {
            Role::Layer { options, .. } => options.size,
            Role::Lock(_) => (0, 0),
        };
        self.size = Some((choose(width, wanted.0), choose(height, wanted.1)));
        self.needs_commit = true;
    }

    pub fn set_scale(&mut self, scale: Scale) {
        self.scale = scale;
    }

    /// Compositors may change the size or scale and then change it back, so
    /// this looks at the result once all events are handled.
    pub fn should_draw(&self) -> bool {
        let Some(size) = self.size else {
            return false;
        };
        // The last frame is wrong now, so do not wait for it to be shown.
        let changed = self.drawn != Some((size, self.scale));
        changed || (self.dirty && !self.waiting)
    }

    /// Finishes a configure that did not lead to a new frame.
    pub fn commit_if_needed(&mut self) {
        if std::mem::take(&mut self.needs_commit) && self.has_frame {
            self.wl_surface().commit();
        }
    }

    /// Gives up on this frame, until the size, the scale or the program asks
    /// for another.
    pub fn skip_frame(&mut self) {
        // A commit now would show the last frame at a size it does not have.
        self.needs_commit = false;
        self.drawn = self.size.map(|size| (size, self.scale));
        self.dirty = false;
    }

    pub fn draw<A: App>(
        &mut self,
        shm: &Shm,
        queue_handle: &QueueHandle<State<A>>,
        draw: impl FnOnce(&mut Canvas),
    ) -> Result<(), Error> {
        let Some((width, height)) = self.size else {
            return Ok(());
        };
        let pixels = (
            self.scale.to_physical(width),
            self.scale.to_physical(height),
        );

        // Buffers of another size are of no use any more.
        if self.buffers.as_ref().is_some_and(|b| b.size != pixels) {
            self.buffers = None;
        }
        let buffers = match &mut self.buffers {
            Some(buffers) => buffers,
            empty => empty.insert(Buffers::new(pixels, shm)?),
        };
        let Some((buffer, bytes)) = buffers.free()? else {
            // All in use. Their release wakes the loop, which tries again.
            return Ok(());
        };

        let size = (width as f32, height as f32);
        let mut canvas = Canvas::new(bytes, pixels, size, self.scale.as_f64() as f32)
            .ok_or_else(|| Error::Buffer(format!("bad size {pixels:?}")))?;
        draw(&mut canvas);
        self.dirty = canvas.wants_next_frame();
        self.waiting = true;

        let wl_surface = match &self.role {
            Role::Layer { layer, .. } => layer.wl_surface(),
            Role::Lock(lock) => lock.wl_surface(),
        };
        match &self.fractional {
            Some(fractional) => fractional
                .viewport
                .set_destination(to_i32(width), to_i32(height)),
            None => wl_surface.set_buffer_scale(self.scale.as_integer()),
        }
        wl_surface.damage(0, 0, i32::MAX, i32::MAX);
        wl_surface.frame(queue_handle, FrameCallbackData(wl_surface.clone()));
        buffer
            .attach_to(wl_surface)
            .map_err(|error| Error::Buffer(error.to_string()))?;
        wl_surface.commit();
        self.drawn = Some(((width, height), self.scale));
        self.needs_commit = false;
        self.has_frame = true;
        Ok(())
    }
}

fn to_i32(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// Shared memory for one surface, at one size.
///
/// Most compositors copy a buffer at once, so usually there is only one. More
/// are added when a compositor still reads from the others.
struct Buffers {
    pool: SlotPool,
    buffers: Vec<Buffer>,
    /// In physical pixels.
    size: (u32, u32),
}

const MAX_BUFFERS: usize = 3;
const BYTES_PER_PIXEL: i32 = 4;

impl Buffers {
    fn new(size: (u32, u32), shm: &Shm) -> Result<Self, Error> {
        let error = || Error::Buffer(format!("{}x{} pixels is too large", size.0, size.1));
        // The protocol counts bytes in an i32, for all buffers together.
        let bytes = u64::from(size.0) * u64::from(size.1) * BYTES_PER_PIXEL as u64;
        if bytes * 2 * MAX_BUFFERS as u64 > i32::MAX as u64 {
            return Err(error());
        }
        let bytes = usize::try_from(bytes).map_err(|_| error())?;
        let pool = SlotPool::new(bytes, shm).map_err(|error| Error::Buffer(error.to_string()))?;
        Ok(Self {
            pool,
            buffers: Vec::new(),
            size,
        })
    }

    /// A buffer the compositor is not reading, with its bytes.
    fn free(&mut self) -> Result<Option<(&Buffer, &mut [u8])>, Error> {
        let unused = (self.buffers.iter()).position(|buffer| !buffer.slot().has_active_buffers());
        let index = match unused {
            Some(index) => index,
            None if self.buffers.len() < MAX_BUFFERS => {
                let (width, height) = (to_i32(self.size.0), to_i32(self.size.1));
                let stride = width * BYTES_PER_PIXEL;
                let format = wl_shm::Format::Argb8888;
                let (buffer, _) = (self.pool)
                    .create_buffer(width, height, stride, format)
                    .map_err(|error| Error::Buffer(error.to_string()))?;
                self.buffers.push(buffer);
                self.buffers.len() - 1
            }
            None => return Ok(None),
        };
        let buffer = &self.buffers[index];
        Ok(buffer.canvas(&mut self.pool).map(|bytes| (buffer, bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_size_needs_both_anchors() {
        let mut options = LayerOptions::new("test");
        assert_eq!(options.valid_size((0, 0)), (0, 0));
        options.anchor = Anchor::TOP | Anchor::LEFT | Anchor::RIGHT;
        assert_eq!(options.valid_size((0, 0)), (0, 1));
        options.anchor = Anchor::TOP;
        assert_eq!(options.valid_size((0, 36)), (1, 36));
    }
}
