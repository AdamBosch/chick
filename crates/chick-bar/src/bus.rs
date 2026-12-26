//! Follows D-Bus services, each on a thread of its own.

use std::collections::HashMap;
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::Poll;
use std::time::Duration;

use chick_ui::calloop::channel::Sender;
use futures_core::Stream;
use zbus::message::Type;
use zbus::proxy::MethodFlags;
use zbus::{Connection, MatchRule, MessageStream, OwnedVariant, Proxy, connection};

/// For services that do not answer.
const TIMEOUT: Duration = Duration::from_secs(5);

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

pub type Values = HashMap<String, OwnedVariant>;

#[derive(Debug, Clone, Copy)]
pub enum Bus {
    System,
    Session,
}

/// Stops following when it is dropped.
pub struct Watcher(Arc<Shared>);

#[derive(Default)]
struct Shared {
    connection: OnceLock<Connection>,
    /// The watcher is gone, maybe before there was a connection.
    ended: AtomicBool,
}

/// Sends what `read` finds: at the start, after every signal that fits
/// `signals`, and when a service called `name`, or with a name below it,
/// starts or stops. Sends `None` if `read` fails.
pub fn watch<T, R>(
    bus: Bus,
    name: impl Into<String>,
    signals: MatchRule<'static>,
    states: Sender<Option<T>>,
    read: R,
) -> io::Result<Watcher>
where
    T: Send + 'static,
    R: AsyncFn(&Connection) -> zbus::Result<Option<T>> + Send + 'static,
{
    let name = name.into();
    let thread = std::thread::Builder::new().name(name.clone());
    let watcher = Arc::new(Shared::default());
    let shared = watcher.clone();
    let run = move || {
        let result = zbus::block_on(async {
            let builder = match bus {
                Bus::System => connection::Builder::system(),
                Bus::Session => connection::Builder::session(),
            };
            let connection = builder.method_timeout(TIMEOUT).build().await?;
            let _ = shared.connection.set(connection.clone());
            if shared.ended.load(Ordering::SeqCst) {
                return Ok(());
            }
            follow(&connection, &name, signals, &states, read).await
        });
        if let Err(error) = result {
            tracing::error!("cannot follow {name}: {error}");
            // Rather nothing than something old.
            let _ = states.send(None);
        }
    };
    thread.spawn(run)?;
    Ok(Watcher(watcher))
}

/// Runs until the connection or the receiver is gone.
async fn follow<T, R>(
    connection: &Connection,
    name: &str,
    signals: MatchRule<'static>,
    states: &Sender<Option<T>>,
    read: R,
) -> zbus::Result<()>
where
    R: AsyncFn(&Connection) -> zbus::Result<Option<T>>,
{
    let owners = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg0ns(name.to_owned())
        .build()?;
    let mut streams = [
        MessageStream::for_match_rule(signals, connection, None).await?,
        MessageStream::for_match_rule(owners, connection, None).await?,
    ];
    loop {
        let state = read(connection).await.unwrap_or_else(|error| {
            // Normal if the service is not running.
            tracing::debug!("cannot ask {name}: {error}");
            None
        });
        if states.send(state).is_err() || !any_message(&mut streams).await {
            return Ok(());
        }
    }
}

/// Waits for a message, and takes all that are there. Returns `false` if the
/// connection is lost.
async fn any_message(streams: &mut [MessageStream]) -> bool {
    poll_fn(|context| {
        let mut any = false;
        for stream in &mut *streams {
            loop {
                match Pin::new(&mut *stream).poll_next(context) {
                    Poll::Ready(Some(_)) => any = true,
                    Poll::Ready(None) => return Poll::Ready(false),
                    Poll::Pending => break,
                }
            }
        }
        if any {
            Poll::Ready(true)
        } else {
            Poll::Pending
        }
    })
    .await
}

impl Watcher {
    /// Calls a method. Does not wait for the answer.
    pub fn call<B>(&self, place: Place, method: &'static str, body: B)
    where
        B: serde::Serialize + zbus::DynamicType + Send + 'static,
    {
        self.call_then(place, method, body, move |result| {
            if let Err(error) = result {
                tracing::warn!("{method} failed: {error}");
            }
        });
    }

    /// Like [`call`](Self::call). `then` gets the result, on another thread.
    pub fn call_then<B>(
        &self,
        (service, path, interface): Place,
        method: &'static str,
        body: B,
        then: impl FnOnce(zbus::Result<()>) + Send + 'static,
    ) where
        B: serde::Serialize + zbus::DynamicType + Send + 'static,
    {
        let Some(connection) = self.0.connection.get().cloned() else {
            return;
        };
        in_background(move || {
            let call = async {
                let proxy = Proxy::new(&connection, service, path, interface).await?;
                proxy.call_method(method, &body).await.map(drop)
            };
            then(zbus::block_on(call));
        });
    }
}

/// A service, a path and an interface.
pub type Place = (String, String, &'static str);

impl Drop for Watcher {
    fn drop(&mut self) {
        self.0.ended.store(true, Ordering::SeqCst);
        if let Some(connection) = self.0.connection.get().cloned() {
            // This ends the streams, and with them the thread.
            in_background(move || {
                let _ = zbus::block_on(connection.close());
            });
        }
    }
}

pub fn in_background(work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().spawn(work) {
        tracing::error!("cannot start a thread: {error}");
    }
}

/// Calls a method, without starting the service if it is not running.
pub async fn ask<B, T>(
    connection: &Connection,
    (service, path, interface): (&str, &str, &str),
    method: &str,
    body: &B,
) -> zbus::Result<T>
where
    B: serde::Serialize + zbus::DynamicType,
    T: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
{
    let proxy = Proxy::new(connection, service, path, interface).await?;
    let flags = MethodFlags::NO_AUTO_START;
    let answer = proxy.call_with_flags(method, flags, body).await?;
    answer.ok_or_else(|| zbus::Error::Failure("no answer".into()))
}

/// All properties of an interface.
pub async fn properties(
    connection: &Connection,
    service: &str,
    path: &str,
    interface: &str,
) -> zbus::Result<Values> {
    let place = (service, path, PROPERTIES);
    ask(connection, place, "GetAll", &(interface,)).await
}

/// A property, if it is there and has the right type.
pub fn get<T: TryFrom<OwnedVariant>>(values: &Values, name: &str) -> Option<T> {
    T::try_from(values.get(name)?.try_clone().ok()?).ok()
}
