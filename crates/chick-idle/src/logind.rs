//! Hears from systemd-logind about sleep and locking, on a thread of its own.

use std::future::poll_fn;
use std::os::fd::OwnedFd;
use std::pin::Pin;
use std::task::Poll;

use chick_ui::calloop::channel::{Channel, Sender, channel};
use futures_core::Stream;
use zbus::proxy::SignalStream;
use zbus::{Connection, Message, OwnedObjectPath, Proxy};

const SERVICE: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";

#[derive(Debug)]
pub enum Event {
    /// While this is open, logind waits before it lets the machine sleep.
    Inhibitor(OwnedFd),
    Sleep,
    Wake,
    Lock,
    Unlock,
}

/// The events arrive on the channel. If logind cannot be reached, that is
/// logged and the channel closes.
pub fn listen() -> std::io::Result<Channel<Event>> {
    let (sender, receiver) = channel();
    let run = move || {
        if let Err(error) = zbus::block_on(forward(&sender)) {
            tracing::error!("cannot lock before sleep or on request: systemd-logind: {error}");
        }
    };
    (std::thread::Builder::new().name("logind".into())).spawn(run)?;
    Ok(receiver)
}

/// Runs until the connection is lost.
async fn forward(events: &Sender<Event>) -> zbus::Result<()> {
    let connection = Connection::system().await?;
    let manager = Proxy::new(&connection, SERVICE, PATH, "org.freedesktop.login1.Manager").await?;
    let mut sleep = manager.receive_signal("PrepareForSleep").await?;
    let mut session = match session_signals(&connection, &manager).await {
        Ok(signals) => Some(signals),
        Err(error) => {
            tracing::warn!("`loginctl lock-session` will not work: {error}");
            None
        }
    };
    // Only now, so that no sleep is missed while it waits for us.
    inhibit(&manager, events).await;

    while let Some(message) = next(&mut sleep, session.as_mut()).await {
        let header = message.header();
        let event = match header.member().map(|member| member.as_str()) {
            Some("PrepareForSleep") => match message.body().deserialize::<bool>()? {
                true => Event::Sleep,
                false => Event::Wake,
            },
            Some("Lock") => Event::Lock,
            Some("Unlock") => Event::Unlock,
            _ => continue,
        };
        let woke = matches!(event, Event::Wake);
        // Fails when the program is ending.
        let _ = events.send(event);
        if woke {
            // An inhibitor is only good for one sleep.
            inhibit(&manager, events).await;
        }
    }
    Err(zbus::Error::Failure("lost the connection".into()))
}

/// The signals of the login session this program belongs to. As a user
/// service it is in none, and logind picks the graphical one of the user.
async fn session_signals(
    connection: &Connection,
    manager: &Proxy<'_>,
) -> zbus::Result<SignalStream<'static>> {
    let path: OwnedObjectPath = manager.call("GetSession", &("auto",)).await?;
    tracing::debug!("the session is {path}");
    let interface = "org.freedesktop.login1.Session";
    let session = Proxy::new_owned(connection.clone(), SERVICE, path, interface).await?;
    session.receive_all_signals().await
}

/// Failing is not fatal: the screen is still locked, but maybe too late.
async fn inhibit(manager: &Proxy<'_>, events: &Sender<Event>) {
    let arguments = ("sleep", "chick-idle", "Lock the screen first", "delay");
    match manager
        .call::<_, _, zbus::OwnedFd>("Inhibit", &arguments)
        .await
    {
        Ok(inhibitor) => {
            let _ = events.send(Event::Inhibitor(inhibitor.into()));
        }
        Err(error) => tracing::error!("cannot make sleep wait for the lock: {error}"),
    }
}

/// The next signal of either. `None` if the connection is lost.
async fn next(
    sleep: &mut SignalStream<'_>,
    mut session: Option<&mut SignalStream<'static>>,
) -> Option<Message> {
    poll_fn(|context| {
        if let Poll::Ready(message) = Pin::new(&mut *sleep).poll_next(context) {
            return Poll::Ready(message);
        }
        match &mut session {
            Some(session) => Pin::new(&mut **session).poll_next(context),
            None => Poll::Pending,
        }
    })
    .await
}
