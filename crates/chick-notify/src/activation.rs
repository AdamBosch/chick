//! Gets tokens that let another program take the focus, because the user
//! clicked on its notification.

use chick_ui::client::{Connection, QueueHandle};
use chick_ui::protocols::xdg::activation::v1::client::xdg_activation_token_v1::{
    self, XdgActivationTokenV1,
};
use chick_ui::protocols::xdg::activation::v1::client::xdg_activation_v1::{self, XdgActivationV1};
use chick_ui::{Dispatch2, State, SurfaceId, Ui};

use crate::Notify;

pub struct Activation(XdgActivationV1);

impl Activation {
    /// `None` if the compositor does not support it.
    pub fn new(ui: &Ui<Notify>) -> Option<Self> {
        let manager = ui.globals().bind(ui.queue_handle(), 1..=1, Manager);
        manager.ok().map(Self)
    }

    /// Asks for a token for the last click, which was on `surface`. The answer
    /// goes to [`Notify::invoke`]. Returns `false` if that is not possible.
    pub fn request(&self, ui: &Ui<Notify>, surface: SurfaceId, id: u32, key: &str) -> bool {
        let Some((seat, serial)) = ui.last_press() else {
            return false;
        };
        let Some(surface) = ui.wl_surface(surface) else {
            return false;
        };
        let action = Action {
            id,
            key: key.into(),
        };
        let token = self.0.get_activation_token(ui.queue_handle(), action);
        token.set_serial(serial, seat);
        token.set_surface(surface);
        token.commit();
        true
    }
}

/// The action to use once its token is there.
struct Action {
    id: u32,
    key: String,
}

impl Dispatch2<XdgActivationTokenV1, State<Notify>> for Action {
    fn event(
        &self,
        state: &mut State<Notify>,
        request: &XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &Connection,
        _: &QueueHandle<State<Notify>>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            request.destroy();
            let State { app, ui } = state;
            app.invoke(ui, self.id, &self.key, Some(token));
        }
    }
}

/// The manager has no events.
struct Manager;

impl Dispatch2<XdgActivationV1, State<Notify>> for Manager {
    fn event(
        &self,
        _: &mut State<Notify>,
        _: &XdgActivationV1,
        _: xdg_activation_v1::Event,
        _: &Connection,
        _: &QueueHandle<State<Notify>>,
    ) {
    }
}
