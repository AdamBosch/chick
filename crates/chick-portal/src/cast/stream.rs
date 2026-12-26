//! The PipeWire side: a stream that other programs can watch.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::rc::Rc;
use std::time::Duration;

use pipewire::Error;
use pipewire::context::ContextRc;
use pipewire::core::{CoreRc, Listener, PW_ID_CORE};
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::properties::properties;
use pipewire::spa::param::ParamType;
use pipewire::spa::pod::Pod;
use pipewire::spa::sys;
use pipewire::spa::utils::Direction;
use pipewire::stream::{StreamFlags, StreamListener, StreamRc, StreamState};
use pipewire::sys::pw_buffer;
use smithay_client_toolkit::reexports::client::protocol::wl_buffer::WlBuffer;
use smithay_client_toolkit::reexports::client::protocol::wl_output::Transform;

use super::format::{self, Constraints, Memory, Negotiated};
use super::memory::{Allocator, Memories};

/// One of the buffers of the stream. It may be gone already.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot(*mut pw_buffer);

#[derive(Debug)]
pub enum Event {
    /// The stream exists, but nobody watches it.
    Paused,
    /// Somebody watches.
    Streaming,
    /// This buffer must not be used any more.
    Removed(Slot),
    /// It cannot go on. The message is for the log.
    Failed(String),
}

/// What the callbacks use.
struct Shared {
    allocator: Allocator,
    constraints: Constraints,
    rate: u32,
    negotiated: Option<Negotiated>,
    buffers: HashMap<Slot, Memories>,
    events: VecDeque<Event>,
}

pub struct Stream {
    // Dropped in this order. Without the listener, nothing is called any more.
    _listener: StreamListener<Rc<RefCell<Shared>>>,
    stream: StreamRc,
    _core_listener: Listener,
    _core: CoreRc,
    _context: ContextRc,
    main_loop: MainLoopRc,
    shared: Rc<RefCell<Shared>>,
}

/// Becomes readable when [`Stream::dispatch`] has something to do.
pub struct Wakeup(MainLoopRc);

impl AsFd for Wakeup {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.loop_().fd()
    }
}

/// What belongs to a picture.
pub struct Info {
    pub transform: Transform,
    /// In nanoseconds, by the clock of the compositor.
    pub time: i64,
    /// Counts the pictures.
    pub number: u64,
}

impl Stream {
    /// `rate` is how many pictures there can be in a second.
    pub fn new(allocator: Allocator, constraints: Constraints, rate: u32) -> Result<Self, Error> {
        let main_loop = MainLoopRc::new(None)?;
        let context = ContextRc::new(&main_loop, None)?;
        let core = context.connect_rc(None)?;
        let shared = Rc::new(RefCell::new(Shared {
            allocator,
            constraints,
            rate,
            negotiated: None,
            buffers: HashMap::new(),
            events: VecDeque::new(),
        }));

        let failed = shared.clone();
        let core_listener = core
            .add_listener_local()
            .error(move |id, _, _, message| {
                if id == PW_ID_CORE {
                    let message = format!("lost PipeWire: {message}");
                    (failed.borrow_mut().events).push_back(Event::Failed(message));
                }
            })
            .register();

        let properties = properties! {
            "media.class" => "Video/Source",
            "media.role" => "Screen",
            "node.name" => "chick-portal",
            "node.description" => "Shared screen",
        };
        let stream = StreamRc::new(core.clone(), "chick-portal", properties)?;
        let listener = stream
            .add_local_listener_with_user_data(shared.clone())
            .state_changed(|_, shared, _, state| {
                let event = match state {
                    StreamState::Paused => Event::Paused,
                    StreamState::Streaming => Event::Streaming,
                    StreamState::Error(message) => {
                        Event::Failed(format!("PipeWire ended the stream: {message}"))
                    }
                    StreamState::Unconnected | StreamState::Connecting => return,
                };
                shared.borrow_mut().events.push_back(event);
            })
            .param_changed(|stream, shared, id, param| {
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let answer = shared.borrow_mut().negotiate(param);
                if let Err(error) = update(stream, &answer) {
                    let message = format!("cannot agree on a format: {error}");
                    (shared.borrow_mut().events).push_back(Event::Failed(message));
                }
            })
            .add_buffer(|_, shared, buffer| {
                let mut shared = shared.borrow_mut();
                let added = shared.add_buffer(Slot(buffer));
                if let Err(message) = added {
                    let message = format!("cannot make a buffer: {message}");
                    shared.events.push_back(Event::Failed(message));
                }
            })
            .remove_buffer(|_, shared, buffer| {
                let mut shared = shared.borrow_mut();
                forget_files(Slot(buffer));
                shared.buffers.remove(&Slot(buffer));
                shared.events.push_back(Event::Removed(Slot(buffer)));
            })
            .register()?;

        let offers = shared.borrow().offers(None);
        let mut pods: Vec<&Pod> = offers
            .iter()
            .filter_map(|pod| Pod::from_bytes(pod))
            .collect();
        // It gives the pace, because pictures come when something changed.
        let flags = StreamFlags::DRIVER | StreamFlags::ALLOC_BUFFERS;
        stream.connect(Direction::Output, None, flags, &mut pods)?;
        Ok(Self {
            _listener: listener,
            stream,
            _core_listener: core_listener,
            _core: core,
            _context: context,
            main_loop,
            shared,
        })
    }

    pub fn wakeup(&self) -> Wakeup {
        Wakeup(self.main_loop.clone())
    }

    /// Handles everything that is waiting.
    pub fn dispatch(&self) {
        self.main_loop
            .loop_()
            .iterate(Timeout::Finite(Duration::ZERO));
    }

    pub fn next_event(&self) -> Option<Event> {
        self.shared.borrow_mut().events.pop_front()
    }

    /// The ID and serial of the stream, for the program that wants to watch it.
    pub fn node(&self) -> (u32, Option<u64>) {
        let serial = self.stream.properties().get("object.serial");
        let serial = serial.and_then(|serial| serial.parse().ok());
        (self.stream.node_id(), serial)
    }

    /// What the pictures are like now. `None` if that is not settled.
    pub fn negotiated(&self) -> Option<Negotiated> {
        self.shared.borrow().negotiated.clone()
    }

    /// Whether it already works with these.
    pub fn has(&self, constraints: &Constraints) -> bool {
        self.shared.borrow().constraints == *constraints
    }

    /// Call it when the compositor wants other buffers.
    pub fn set_constraints(&self, constraints: Constraints) -> Result<(), Error> {
        let mut shared = self.shared.borrow_mut();
        shared.constraints = constraints;
        shared.negotiated = None;
        let offers = shared.offers(None);
        drop(shared);
        update(&self.stream, &offers)
    }

    /// A buffer to fill. `None` if the other program still uses all of them.
    pub fn take(&self) -> Option<Slot> {
        // SAFETY: the pointer is not used here. It is null or one that was given to
        // `add_buffer`, and stays valid until `remove_buffer` is called for it.
        #[allow(unsafe_code)]
        let slot = Slot(unsafe { self.stream.dequeue_raw_buffer() });
        self.shared
            .borrow()
            .buffers
            .contains_key(&slot)
            .then_some(slot)
    }

    pub fn buffer(&self, slot: Slot) -> Option<WlBuffer> {
        let shared = self.shared.borrow();
        shared
            .buffers
            .get(&slot)
            .map(|memory| memory.buffer.clone())
    }

    /// Hands a filled buffer to the other program. It must come from
    /// [`take`](Self::take).
    pub fn give(&self, slot: Slot, info: &Info) {
        if !self.shared.borrow().buffers.contains_key(&slot) {
            return;
        }
        describe(slot, info);
        // SAFETY: the buffer is from this stream, and was not removed, or it would
        // not be in `buffers`. The slot was taken, so it is ours.
        #[allow(unsafe_code)]
        unsafe {
            self.stream.queue_raw_buffer(slot.0)
        };
        self.trigger();
    }

    /// Lets the other program return buffers.
    pub fn trigger(&self) {
        if let Err(error) = self.stream.trigger_process() {
            tracing::debug!("PipeWire does not take the picture now: {error}");
        }
    }
}

fn update(stream: &pipewire::stream::Stream, params: &[Vec<u8>]) -> Result<(), Error> {
    if params.is_empty() {
        return Ok(());
    }
    let mut pods: Vec<&Pod> = params
        .iter()
        .filter_map(|pod| Pod::from_bytes(pod))
        .collect();
    stream.update_params(&mut pods)
}

impl Shared {
    /// All formats, the best first. `decided` is one that is sure to work.
    fn offers(&self, decided: Option<(&Negotiated, u64)>) -> Vec<Vec<u8>> {
        let (size, rate) = (self.constraints.size, self.rate);
        let first = decided.map(|(chosen, modifier)| {
            format::offer(chosen.format, chosen.size, rate, &[modifier], true)
        });
        let can_use_gpu = self.allocator.gpu.is_some() && self.allocator.dmabuf.is_some();
        let gpu = self.constraints.gpu.iter().filter(|_| can_use_gpu);
        let gpu =
            gpu.map(|(format, modifiers)| format::offer(*format, size, rate, modifiers, false));
        let shm = self.constraints.shm.iter();
        let shm = shm.map(|format| format::offer(*format, size, rate, &[], false));
        first.into_iter().chain(gpu).chain(shm).collect()
    }

    /// Reacts to the format that the other program chose. Returns what to tell it.
    fn negotiate(&mut self, param: Option<&Pod>) -> Vec<Vec<u8>> {
        self.negotiated = None;
        let Some(param) = param else {
            return Vec::new();
        };
        let Some(chosen) = format::read(param.as_bytes()) else {
            tracing::warn!("the other program chose a format that was not offered");
            return Vec::new();
        };
        let (candidates, decided) = match &chosen.memory {
            Memory::Shared => (None, true),
            Memory::Gpu(modifier) => (Some(vec![*modifier]), true),
            Memory::Undecided(modifiers) => (Some(modifiers.clone()), false),
        };
        let mut planes = 1;
        if let Some(candidates) = &candidates {
            match self.allocator.try_modifiers(&chosen, candidates) {
                Ok((modifier, _)) if !decided => {
                    // It answers with the same format again.
                    return self.offers(Some((&chosen, modifier)));
                }
                Ok((_, count)) => planes = count,
                Err(error) => {
                    tracing::info!("using shared memory, because the GPU refused: {error}");
                    self.allocator.gpu = None;
                    return self.offers(None);
                }
            }
        }
        tracing::debug!("agreed on {chosen:?} with {planes} planes");
        self.negotiated = Some(chosen);
        vec![
            format::buffers(planes, candidates.is_some()),
            format::meta(sys::SPA_META_Header, size_of::<sys::spa_meta_header>()),
            format::meta(
                sys::SPA_META_VideoTransform,
                size_of::<sys::spa_meta_videotransform>(),
            ),
        ]
    }

    fn add_buffer(&mut self, slot: Slot) -> Result<(), String> {
        let wanted = self.negotiated.as_ref().ok_or("no format was chosen")?;
        let memory = self.allocator.allocate(wanted);
        let memory = memory.map_err(|error| error.to_string())?;
        if !fill_in(slot, &memory) {
            return Err("PipeWire expects something else".into());
        }
        self.buffers.insert(slot, memory);
        Ok(())
    }
}

/// Tells PipeWire where the memory of a new buffer is. `false` if the buffer does
/// not have the right form.
///
/// Only call this from `add_buffer`.
#[allow(unsafe_code)]
fn fill_in(slot: Slot, memory: &Memories) -> bool {
    let (kind, extra) = if memory.gpu {
        (sys::SPA_DATA_DmaBuf, 0)
    } else {
        // `SPA_DATA_FLAG_MAPPABLE`, which older headers lack.
        (sys::SPA_DATA_MemFd, 1 << 3)
    };
    // SAFETY: PipeWire passes a valid buffer to `add_buffer`, with `n_datas` entries
    // in `datas` that each have a `chunk`. Nothing else uses them meanwhile.
    unsafe {
        let buffer = &*(*slot.0).buffer;
        if buffer.n_datas as usize != memory.planes.len() || buffer.datas.is_null() {
            return false;
        }
        let datas = std::slice::from_raw_parts_mut(buffer.datas, memory.planes.len());
        for (data, plane) in datas.iter_mut().zip(&memory.planes) {
            if data.type_ & (1 << kind) == 0 || data.chunk.is_null() {
                return false;
            }
            data.type_ = kind;
            data.flags = sys::SPA_DATA_FLAG_READABLE | extra;
            // `memory` keeps it open until the buffer is removed.
            data.fd = plane.file.as_raw_fd().into();
            data.mapoffset = 0;
            data.maxsize = plane.size;
            data.data = std::ptr::null_mut();
            let chunk = &mut *data.chunk;
            chunk.offset = plane.offset;
            chunk.stride = plane.stride as i32;
            // Some programs take a size of 0 for an empty picture.
            chunk.size = plane.size.saturating_sub(plane.offset).max(1);
            chunk.flags = 0;
        }
    }
    true
}

/// The files are about to be closed. Only call this from `remove_buffer`.
#[allow(unsafe_code)]
fn forget_files(slot: Slot) {
    // SAFETY: PipeWire passes a valid buffer to `remove_buffer`, with `n_datas`
    // entries in `datas`.
    unsafe {
        let buffer = &*(*slot.0).buffer;
        if !buffer.datas.is_null() {
            let datas = std::slice::from_raw_parts_mut(buffer.datas, buffer.n_datas as usize);
            for data in datas {
                data.fd = -1;
            }
        }
    }
}

/// Writes down when a picture was taken and how it is turned. The slot must be one
/// that is in `Shared::buffers`.
#[allow(unsafe_code)]
fn describe(slot: Slot, info: &Info) {
    // SAFETY: a buffer in `Shared::buffers` is valid. `spa_buffer_find_meta_data`
    // returns null, or space for at least the size that it is given.
    unsafe {
        let buffer = (*slot.0).buffer;
        let size = size_of::<sys::spa_meta_header>();
        let header = sys::spa_buffer_find_meta_data(buffer, sys::SPA_META_Header, size);
        if let Some(header) = header.cast::<sys::spa_meta_header>().as_mut() {
            header.pts = info.time;
            header.flags = 0;
            header.seq = info.number;
            header.dts_offset = 0;
        }
        let kind = sys::SPA_META_VideoTransform;
        let size = size_of::<sys::spa_meta_videotransform>();
        let transform = sys::spa_buffer_find_meta_data(buffer, kind, size);
        if let Some(transform) = transform.cast::<sys::spa_meta_videotransform>().as_mut() {
            // Both count the same turns with the same numbers.
            transform.transform = info.transform.into();
        }
    }
}
