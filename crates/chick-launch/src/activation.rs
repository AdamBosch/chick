//! Gets a token that lets the started application take the focus.

use chick_ui::client::protocol::wl_seat::WlSeat;
use chick_ui::client::{Connection, QueueHandle};
use chick_ui::protocols::xdg::activation::v1::client::xdg_activation_token_v1::{
    self, XdgActivationTokenV1,
};
use chick_ui::protocols::xdg::activation::v1::client::xdg_activation_v1::{self, XdgActivationV1};
use chick_ui::{Dispatch2, State, SurfaceId, Ui};

use crate::Launcher;

pub struct Activation(XdgActivationV1);

impl Activation {
    /// `None` if the compositor does not support it.
    pub fn new(ui: &Ui<Launcher>) -> Option<Self> {
        let manager = ui.globals().bind(ui.queue_handle(), 1..=1, Manager);
        manager.ok().map(Self)
    }

    /// Asks for a token, with the key or click that chose the application. The
    /// answer goes to [`Launcher::start`]. Returns `false` if that is not
    /// possible.
    pub fn request(
        &self,
        ui: &Ui<Launcher>,
        surface: SurfaceId,
        cause: Option<(&WlSeat, u32)>,
        app: usize,
    ) -> bool {
        let (Some((seat, serial)), Some(surface)) = (cause, ui.wl_surface(surface)) else {
            return false;
        };
        let token = self.0.get_activation_token(ui.queue_handle(), Choice(app));
        token.set_serial(serial, seat);
        token.set_surface(surface);
        token.commit();
        true
    }
}

/// The application to start once its token is there.
struct Choice(usize);

impl Dispatch2<XdgActivationTokenV1, State<Launcher>> for Choice {
    fn event(
        &self,
        state: &mut State<Launcher>,
        request: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &Connection,
        _: &QueueHandle<State<Launcher>>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            request.destroy();
            state.app.start(&mut state.ui, self.0, Some(&token));
        }
    }
}

/// The manager has no events.
struct Manager;

impl Dispatch2<XdgActivationV1, State<Launcher>> for Manager {
    fn event(
        &self,
        _: &mut State<Launcher>,
        _: &XdgActivationV1,
        _: xdg_activation_v1::Event,
        _: &Connection,
        _: &QueueHandle<State<Launcher>>,
    ) {
    }
}
