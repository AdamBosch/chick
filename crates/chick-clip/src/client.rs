//! The clipboard as the compositor offers it, through `ext-data-control-v1`.

use std::error::Error;
use std::os::fd::OwnedFd;
use std::sync::{Mutex, PoisonError};

use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::{GlobalListContents, registry_queue_init};
use smithay_client_toolkit::reexports::client::protocol::{wl_registry, wl_seat};
use smithay_client_toolkit::reexports::client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child,
};
use smithay_client_toolkit::reexports::protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::{self, ExtDataControlManagerV1},
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    Clipboard,
    /// What was selected last, for the middle mouse button.
    Primary,
}

/// What a program does with the events.
pub trait Handler: 'static {
    /// The contents were replaced, or this is the first look at them. The offer
    /// must be destroyed by the program.
    fn selection(&mut self, selection: Selection, offer: Option<Offer>);
    /// Someone wants the contents of our source.
    fn send(&mut self, _mime: String, _to: OwnedFd) {}
    /// Our source was replaced.
    fn cancelled(&mut self) {}
    /// The compositor will send nothing any more.
    fn finished(&mut self);
}

/// The contents of a selection, which another program holds.
pub struct Offer(ExtDataControlOfferV1);

impl Offer {
    pub fn mimes(&self) -> Vec<String> {
        let mimes = self.0.data::<Mimes>();
        mimes.map_or(Vec::new(), |mimes| {
            mimes
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        })
    }

    /// Asks the other program to write the contents to `to`.
    pub fn receive(&self, mime: &str, to: impl std::os::fd::AsFd) {
        self.0.receive(mime.into(), to.as_fd());
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        self.0.destroy();
    }
}

/// The types of an offer, which arrive one by one.
#[derive(Default)]
struct Mimes(Mutex<Vec<String>>);

/// Receives the events for a handler.
pub struct State<H>(pub H);

pub struct Clipboard<H: Handler> {
    connection: Connection,
    queue: EventQueue<State<H>>,
    manager: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
}

impl<H: Handler> Clipboard<H> {
    /// Connects, and tells the handler about the current contents.
    pub fn connect(state: &mut State<H>) -> Result<Self, Box<dyn Error>> {
        let connection = Connection::connect_to_env()
            .map_err(|error| format!("cannot connect to the compositor: {error}"))?;
        let (globals, queue) = registry_queue_init::<State<H>>(&connection)?;
        let handle = queue.handle();
        let manager: ExtDataControlManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .map_err(|_| "the compositor does not support ext-data-control-v1")?;
        // Desktops have one seat, so the first is the right one.
        let seat: wl_seat::WlSeat = globals
            .bind(&handle, 1..=1, ())
            .map_err(|_| "the compositor has no seat")?;
        let device = manager.get_data_device(&seat, &handle, ());
        let mut clipboard = Self {
            connection,
            queue,
            manager,
            device,
        };
        clipboard.roundtrip(state)?;
        Ok(clipboard)
    }

    /// Returns when the compositor has handled everything sent so far.
    pub fn roundtrip(&mut self, state: &mut State<H>) -> Result<(), Box<dyn Error>> {
        self.queue.roundtrip(state)?;
        Ok(())
    }

    /// Offers contents of these types. Requests for them go to the handler.
    pub fn offer(&self, selection: Selection, mimes: &[String]) {
        let source = (self.manager).create_data_source(&self.queue.handle(), ());
        for mime in mimes {
            source.offer(mime.clone());
        }
        self.set(selection, Some(&source));
    }

    pub fn clear(&self, selection: Selection) {
        self.set(selection, None);
    }

    fn set(&self, selection: Selection, source: Option<&ExtDataControlSourceV1>) {
        match selection {
            Selection::Clipboard => self.device.set_selection(source),
            Selection::Primary => self.device.set_primary_selection(source),
        }
    }

    /// Lets an event loop deliver the events from now on.
    pub fn insert(self, handle: LoopHandle<'static, State<H>>) -> Result<(), Box<dyn Error>> {
        let source = WaylandSource::new(self.connection, self.queue);
        source.insert(handle).map_err(|error| error.error)?;
        Ok(())
    }
}

impl<H: Handler> Dispatch<ExtDataControlDeviceV1, ()> for State<H> {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_data_control_device_v1::Event;
        match event {
            Event::Selection { id } => {
                state.0.selection(Selection::Clipboard, id.map(Offer));
            }
            Event::PrimarySelection { id } => {
                state.0.selection(Selection::Primary, id.map(Offer));
            }
            Event::Finished => state.0.finished(),
            // Its types follow, and then one of the events above.
            _ => {}
        }
    }

    event_created_child!(State<H>, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, Mimes::default()),
    ]);
}

impl<H: Handler> Dispatch<ExtDataControlOfferV1, Mimes> for State<H> {
    fn event(
        _: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        mimes: &Mimes,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            let mut mimes = mimes.0.lock().unwrap_or_else(PoisonError::into_inner);
            mimes.push(mime_type);
        }
    }
}

impl<H: Handler> Dispatch<ExtDataControlSourceV1, ()> for State<H> {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                state.0.send(mime_type, fd);
            }
            ext_data_control_source_v1::Event::Cancelled => {
                source.destroy();
                state.0.cancelled();
            }
            _ => {}
        }
    }
}

/// Things without events that matter here.
macro_rules! ignore_events {
    ($($interface:ty, $event:ty, $data:ty;)*) => {$(
        impl<H: Handler> Dispatch<$interface, $data> for State<H> {
            fn event(
                _: &mut Self,
                _: &$interface,
                _: $event,
                _: &$data,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

ignore_events! {
    wl_registry::WlRegistry, wl_registry::Event, GlobalListContents;
    wl_seat::WlSeat, wl_seat::Event, ();
    ExtDataControlManagerV1, ext_data_control_manager_v1::Event, ();
}
