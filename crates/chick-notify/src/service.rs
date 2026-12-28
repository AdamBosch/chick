//! The D-Bus side: the standard notification service, and an interface of our
//! own for the command line.

use std::collections::HashMap;
use std::error::Error;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use chick_ui::calloop::channel::{Channel, channel};
use chick_ui::calloop::ping::Ping;
use chick_ui::icon::{Loader, Picture};
use zbus::fdo::RequestNameFlags;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::DynamicDeserialize;
use zbus::{Connection, Structure, Variant, connection, interface};

use crate::icon::RawImage;
use crate::store::{Notification, Reason, Signal, Store, Timeout, Urgency};
use chick_ui::markup;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const CONTROL: &str = "org.chick.Notify";
const CONTROL_PATH: &str = "/org/chick/Notify";

/// In characters.
const LONGEST_NAME: usize = 200;
const LONGEST_SUMMARY: usize = 500;
const LONGEST_BODY: usize = 5000;
const LONGEST_LABEL: usize = 100;
const MOST_ACTIONS: usize = 20;

/// What the D-Bus thread and the one that draws both use.
pub struct Shared {
    store: Mutex<Store>,
    loader: Mutex<Loader>,
    /// Tells the drawing thread that the store changed.
    changed: Ping,
    /// Wakes the D-Bus thread.
    waker: Mutex<Option<Waker>>,
}

/// An entry of the history: ID, program, summary and body.
pub type Past = (u32, String, String, String);

impl Shared {
    pub fn new(store: Store, loader: Loader, changed: Ping) -> Self {
        Self {
            store: Mutex::new(store),
            loader: Mutex::new(loader),
            changed,
            waker: Mutex::default(),
        }
    }

    /// For the drawing thread, which looks at the result by itself.
    pub fn store(&self) -> MutexGuard<'_, Store> {
        // Every change leaves the store in order, also if a later one panics.
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn waker(&self) -> MutexGuard<'_, Option<Waker>> {
        self.waker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes the D-Bus thread send the signals that are in the store.
    pub fn send_signals(&self) {
        let waker = self.waker().take();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    pub fn set_loader(&self, loader: Loader) {
        *self.loader.lock().unwrap_or_else(PoisonError::into_inner) = loader;
    }

    fn loader(&self) -> Loader {
        let loader = self.loader.lock();
        loader.unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn change<T>(&self, change: impl FnOnce(&mut Store) -> T) -> T {
        let result = change(&mut self.store());
        self.changed.ping();
        result
    }
}

struct Notifications(Arc<Shared>);

// In order, so that the newest of two quick updates wins.
#[interface(name = "org.freedesktop.Notifications", spawn = false)]
impl Notifications {
    fn get_capabilities(&self) -> Vec<&'static str> {
        vec![
            "actions",
            "body",
            "body-markup",
            "icon-static",
            "x-canonical-private-synchronous",
            "x-dunst-stack-tag",
        ]
    }

    #[zbus(out_args("name", "vendor", "version", "spec_version"))]
    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("chick-notify", "chick", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, Variant<'_>>,
        expire_timeout: i32,
    ) -> u32 {
        let mut hints = Hints(hints);
        // Before the store is locked, because decoding takes a moment.
        let icon = find_icon(&self.0.loader(), &mut hints, &app_icon);
        let notification = Notification {
            app_name: markup::clean(&app_name, LONGEST_NAME),
            summary: markup::clean(&summary, LONGEST_SUMMARY),
            body: markup::parse(&markup::clean(&body, LONGEST_BODY)),
            actions: read_actions(&actions),
            urgency: match hints.integer("urgency") {
                Some(0) => Urgency::Low,
                Some(2) => Urgency::Critical,
                _ => Urgency::Normal,
            },
            icon: icon.map(Arc::new),
            progress: hints.integer("value").map(|v| v.clamp(0, 100) as u8),
            timeout: match u64::try_from(expire_timeout) {
                Ok(0) => Timeout::Never,
                Ok(time) => Timeout::After(Duration::from_millis(time)),
                Err(_) => Timeout::Default,
            },
            resident: hints.is_set("resident"),
            transient: hints.is_set("transient"),
            tag: (hints.text("x-canonical-private-synchronous"))
                .or_else(|| hints.text("x-dunst-stack-tag"))
                .filter(|tag| !tag.is_empty()),
        };
        // The text may be private, so it is not logged.
        tracing::debug!("notification from {:?}", notification.app_name);
        let now = Instant::now();
        (self.0).change(|store| store.notify(notification, replaces_id, now))
    }

    fn close_notification(&self, id: u32) {
        self.0.change(|store| store.close(id, Reason::Closed));
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn activation_token(
        emitter: &SignalEmitter<'_>,
        id: u32,
        activation_token: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// The extra values of a notification. Those of a wrong type are ignored.
struct Hints<'a>(HashMap<String, Variant<'a>>);

impl Hints<'_> {
    /// Scripts often use another integer type than they should.
    fn integer(&self, name: &str) -> Option<i64> {
        match *self.0.get(name)? {
            Variant::U8(value) => Some(value.into()),
            Variant::I16(value) => Some(value.into()),
            Variant::U16(value) => Some(value.into()),
            Variant::I32(value) => Some(value.into()),
            Variant::U32(value) => Some(value.into()),
            Variant::I64(value) => Some(value),
            Variant::U64(value) => i64::try_from(value).ok(),
            _ => None,
        }
    }

    fn is_set(&self, name: &str) -> bool {
        matches!(self.0.get(name), Some(Variant::Bool(true)))
            || self.integer(name).is_some_and(|value| value != 0)
    }

    fn text(&self, name: &str) -> Option<String> {
        match self.0.get(name)? {
            Variant::Str(text) => Some(text.as_str().to_owned()),
            _ => None,
        }
    }

    fn take_image(&mut self, name: &str) -> Option<RawImage> {
        match self.0.remove(name)? {
            Variant::Structure(image) => read_image(image),
            _ => None,
        }
    }
}

fn read_image(image: Structure<'_>) -> Option<RawImage> {
    let fields = <[Variant<'_>; 7]>::try_from(image.into_fields()).ok()?;
    let [
        Variant::I32(width),
        Variant::I32(height),
        Variant::I32(stride),
        Variant::Bool(has_alpha),
        Variant::I32(bits),
        Variant::I32(channels),
        Variant::Array(data),
    ] = fields
    else {
        return None;
    };
    Some(RawImage {
        width,
        height,
        stride,
        has_alpha,
        bits,
        channels,
        data: Vec::try_from(data).ok()?,
    })
}

/// In the order the specification asks for. Names with an underscore are from
/// older versions of it.
fn find_icon(loader: &Loader, hints: &mut Hints, app_icon: &str) -> Option<Picture> {
    let data = ["image-data", "image_data"];
    let data = data.iter().find_map(|name| hints.take_image(name));
    data.and_then(|image| image.load(loader))
        .or_else(|| {
            let paths = ["image-path", "image_path"];
            let path = paths.iter().find_map(|name| hints.text(name))?;
            loader.named(&path)
        })
        .or_else(|| loader.named(app_icon))
        .or_else(|| hints.take_image("icon_data")?.load(loader))
        .or_else(|| loader.named(&hints.text("desktop-entry")?))
}

/// They come as a flat list of keys and labels.
fn read_actions(actions: &[String]) -> Vec<(String, String)> {
    let pairs = actions.as_chunks().0.iter().take(MOST_ACTIONS);
    let pairs = pairs.map(|[key, label]| (key.clone(), markup::clean(label, LONGEST_LABEL)));
    pairs.collect()
}

struct Control(Arc<Shared>);

#[interface(name = "org.chick.Notify", spawn = false)]
impl Control {
    /// Closes the first visible notification, or all.
    fn dismiss(&self, all: bool) {
        self.0.change(|store| {
            if all {
                store.dismiss_all();
            } else if let Some(first) = store.visible().first() {
                store.close(first.id, Reason::Dismissed);
            }
        });
    }

    /// Uses an action of the first visible notification. Returns whether it
    /// has that action.
    fn invoke(&self, key: String) -> bool {
        self.0.change(|store| {
            let first = store.visible().first().map(|active| active.id);
            first.is_some_and(|id| store.invoke(id, &key, None))
        })
    }

    /// Returns whether there was one to restore.
    fn restore(&self) -> bool {
        self.0.change(|store| store.restore(Instant::now()))
    }

    /// Newest first.
    fn history(&self) -> Vec<Past> {
        let store = self.0.store();
        let past = store.history().map(|(id, content)| {
            let body = markup::plain(&content.body);
            (id, content.app_name.clone(), content.summary.clone(), body)
        });
        past.collect()
    }

    /// Takes `on`, `off` or `toggle`. Returns whether it is on now.
    #[zbus(name = "SetDoNotDisturb")]
    async fn change_do_not_disturb(
        &self,
        value: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<bool> {
        let on = self.0.change(|store| {
            store.do_not_disturb = match value.as_str() {
                "on" => true,
                "off" => false,
                "toggle" => !store.do_not_disturb,
                _ => return None,
            };
            Some(store.do_not_disturb)
        });
        let message = "expected on, off or toggle";
        let on = on.ok_or_else(|| zbus::fdo::Error::InvalidArgs(message.into()))?;
        self.do_not_disturb_changed(&emitter).await?;
        Ok(on)
    }

    /// For status bars, which can watch it.
    #[zbus(property)]
    fn do_not_disturb(&self) -> bool {
        self.0.store().do_not_disturb
    }
}

/// Becomes the notification service of this session, on a thread of its own. The
/// receiver is closed if the connection is lost.
pub fn start(shared: &Arc<Shared>) -> Result<Channel<()>, Box<dyn Error>> {
    let (lost, on_lost) = channel();
    let (started, result) = mpsc::channel();
    let shared = shared.clone();
    let run = move || {
        zbus::block_on(async {
            match connect(&shared).await {
                Ok(connection) => {
                    let _ = started.send(Ok(()));
                    send_signals(&connection, &shared).await;
                }
                Err(error) => {
                    let _ = started.send(Err(error));
                }
            }
        });
        // Dropping it is the message.
        drop(lost);
    };
    std::thread::Builder::new().name("bus".into()).spawn(run)?;
    result.recv()??;
    Ok(on_lost)
}

async fn connect(shared: &Arc<Shared>) -> Result<Connection, String> {
    let start = async {
        let connection = connection::Builder::session()
            .serve_at(PATH, Notifications(shared.clone()))
            .serve_at(CONTROL_PATH, Control(shared.clone()))
            .build()
            .await?;
        // Neither take the name from another program, nor let one take it.
        let flags = RequestNameFlags::DO_NOT_QUEUE;
        connection.request_name_with_flags(NAME, flags).await?;
        Ok(connection)
    };
    start.await.map_err(|error| match error {
        zbus::Error::NameTaken => "another notification daemon (such as mako, dunst or \
                                   chick-notify itself) is already running"
            .into(),
        error => format!("cannot offer notifications on the session D-Bus: {error}"),
    })
}

/// Sends the signals of the store, until the connection is lost.
async fn send_signals(connection: &Connection, shared: &Shared) {
    let mut closed = pin!(connection.closed());
    loop {
        let signals = poll_fn(|context| {
            if closed.as_mut().poll(context).is_ready() {
                return Poll::Ready(None);
            }
            // Before looking, so that nothing is missed in between.
            *shared.waker() = Some(context.waker().clone());
            let signals = shared.store().take_signals();
            if signals.is_empty() {
                Poll::Pending
            } else {
                Poll::Ready(Some(signals))
            }
        });
        let Some(signals) = signals.await else {
            return;
        };
        for signal in signals {
            if let Err(error) = send(connection, signal).await {
                tracing::warn!("cannot tell a program about its notification: {error}");
            }
        }
    }
}

async fn send(connection: &Connection, signal: Signal) -> zbus::Result<()> {
    let emitter = SignalEmitter::new(connection, PATH)?;
    match signal {
        Signal::Closed(id, reason) => {
            Notifications::notification_closed(&emitter, id, reason as u32).await
        }
        Signal::Token(id, token) => Notifications::activation_token(&emitter, id, &token).await,
        Signal::Action(id, key) => Notifications::action_invoked(&emitter, id, &key).await,
    }
}

/// A request from the command line to the running program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Dismiss { all: bool },
    Invoke(String),
    Restore,
    History,
    DoNotDisturb(Option<String>),
}

/// Returns what to print.
pub fn request(request: Request) -> Result<String, String> {
    use zbus::fdo::Error as Standard;
    let answer = zbus::block_on(call(request)).map_err(|error| {
        let absent = matches!(&error, zbus::Error::FDO(error) if matches!(
            **error,
            Standard::ServiceUnknown(_)
                | Standard::NameHasNoOwner(_)
                // These come from another notification daemon.
                | Standard::UnknownObject(_)
                | Standard::UnknownInterface(_)
                | Standard::UnknownMethod(_)
        ));
        if absent {
            "it is not running in this session".into()
        } else {
            format!("cannot reach the running program: {error}")
        }
    })?;
    answer.map_err(Into::into)
}

/// The inner error is for requests that arrived, but had nothing to act on.
async fn call(request: Request) -> zbus::Result<Result<String, &'static str>> {
    let connection = Connection::session().await?;
    // Or the bus may start another notification daemon.
    let bus = "org.freedesktop.DBus";
    let place = (bus, "/org/freedesktop/DBus", bus);
    let is_running: bool = ask(&connection, place, "NameHasOwner", &(NAME,)).await?;
    if !is_running {
        return Err(zbus::fdo::Error::ServiceUnknown(NAME.into()).into());
    }
    let place = (NAME, CONTROL_PATH, CONTROL);
    Ok(match request {
        Request::Dismiss { all } => {
            let () = ask(&connection, place, "Dismiss", &(all,)).await?;
            Ok(String::new())
        }
        Request::Invoke(key) => {
            let done: bool = ask(&connection, place, "Invoke", &(key,)).await?;
            let message = "there is no notification with this action";
            done.then(String::new).ok_or(message)
        }
        Request::Restore => {
            let done: bool = ask(&connection, place, "Restore", &()).await?;
            done.then(String::new).ok_or("the history is empty")
        }
        Request::History => {
            let past: Vec<Past> = ask(&connection, place, "History", &()).await?;
            Ok(past.iter().map(show_past).collect())
        }
        Request::DoNotDisturb(value) => {
            let on = match value {
                Some(value) => ask(&connection, place, "SetDoNotDisturb", &(value,)).await?,
                None => {
                    let place = (NAME, CONTROL_PATH, "org.freedesktop.DBus.Properties");
                    let property = (CONTROL, "DoNotDisturb");
                    let value: zbus::OwnedVariant =
                        ask(&connection, place, "Get", &property).await?;
                    matches!(*value, Variant::Bool(true))
                }
            };
            Ok(if on { "on\n" } else { "off\n" }.into())
        }
    })
}

/// Calls a method. A place is a service, a path and an interface.
async fn ask<B, T>(
    connection: &Connection,
    (service, path, interface): (&str, &str, &str),
    method: &str,
    body: &B,
) -> zbus::Result<T>
where
    B: serde::Serialize + zbus::DynamicType,
    T: for<'d> DynamicDeserialize<'d>,
{
    let answer = connection.call_method(Some(service), path, Some(interface), method, body);
    answer.await?.body().deserialize()
}

fn show_past((id, app, summary, body): &Past) -> String {
    let mut text = format!("{id} {app}: {}\n", summary.replace('\n', " "));
    for line in body.lines() {
        text.push_str(&format!("    {line}\n"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hints<const N: usize>(values: [(&str, Variant<'static>); N]) -> Hints<'static> {
        Hints(values.map(|(name, value)| (name.into(), value)).into())
    }

    #[test]
    fn hints_of_odd_types_are_tolerated() {
        let hints = hints([
            ("a", Variant::U8(2)),
            ("b", Variant::I32(-1)),
            ("c", Variant::from("text")),
            ("d", Variant::Bool(true)),
            ("e", Variant::U64(u64::MAX)),
        ]);
        assert_eq!(hints.integer("a"), Some(2));
        assert_eq!(hints.integer("b"), Some(-1));
        for name in ["c", "e", "missing"] {
            assert_eq!(hints.integer(name), None);
        }
        assert!(hints.is_set("a") && hints.is_set("d") && !hints.is_set("c"));
        assert_eq!(hints.text("c").as_deref(), Some("text"));
        assert_eq!(hints.text("a"), None);
    }

    #[test]
    fn reads_image_data() {
        let image = Structure::from((1, 1, 3, false, 8, 3, vec![1u8, 2, 3]));
        let mut hints = hints([
            ("image-data", Variant::Structure(image)),
            ("icon_data", Variant::Structure(Structure::from((1, 2)))),
        ]);
        let image = hints.take_image("image-data").unwrap();
        assert_eq!(
            (image.width, image.channels, image.has_alpha),
            (1, 3, false)
        );
        assert_eq!(image.data, [1, 2, 3]);
        assert!(hints.take_image("icon_data").is_none());
    }

    #[test]
    fn reads_pairs_of_actions() {
        let actions = ["default", "", "reply", "Re\nply", "odd"].map(String::from);
        let pairs = read_actions(&actions);
        assert_eq!(pairs[0], ("default".into(), "".into()));
        assert_eq!(pairs[1].0, "reply");
        assert_eq!(pairs.len(), 2);
    }

    #[test]
    fn shows_the_history() {
        let past = (3, "mail".into(), "Two\nlines".into(), "a\nb".into());
        assert_eq!(show_past(&past), "3 mail: Two lines\n    a\n    b\n");
    }
}
