//! Follows D-Bus services, all on one thread.

use std::cell::Cell;
use std::collections::HashMap;
use std::future::poll_fn;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use chick_ui::calloop::channel::Sender;
use futures_core::Stream;
use zbus::message::Type;
use zbus::zvariant::DynamicDeserialize;
use zbus::{Connection, MatchRule, MessageStream, OwnedVariant, connection};

/// For services that do not answer.
const TIMEOUT: Duration = Duration::from_secs(5);

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DBUS: &str = "org.freedesktop.DBus";

pub type Values = HashMap<String, OwnedVariant>;

#[derive(Debug, Clone, Copy)]
pub enum Bus {
    System,
    Session,
}

type Task = Pin<Box<dyn Future<Output = ()>>>;

/// The thread that talks to D-Bus. It starts with the first task. After this is
/// dropped, it ends with the last one.
#[derive(Default)]
pub struct Worker {
    tasks: Tasks,
    started: Cell<bool>,
}

/// For adding tasks to a [`Worker`], from any thread.
#[derive(Clone, Default)]
pub struct Tasks(Arc<Mutex<Queue>>);

#[derive(Default)]
struct Queue {
    /// Functions, because only the futures have to stay on one thread.
    new: Vec<Box<dyn FnOnce() -> Task + Send>>,
    /// Wakes the thread.
    waker: Option<Waker>,
    closing: bool,
}

impl Worker {
    /// Starts the thread if there is none yet.
    pub fn tasks(&self) -> io::Result<&Tasks> {
        if !self.started.get() {
            let tasks = self.tasks.clone();
            let run = move || {
                let mut running = Vec::new();
                zbus::block_on(poll_fn(|context| tasks.poll(&mut running, context)));
            };
            std::thread::Builder::new().name("bus".into()).spawn(run)?;
            self.started.set(true);
        }
        Ok(&self.tasks)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.tasks.change(|queue| queue.closing = true);
    }
}

impl Tasks {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut Queue)) {
        let mut queue = self.lock();
        change(&mut queue);
        let waker = queue.waker.take();
        drop(queue);
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Runs what `start` returns. It must not block, or all others wait too.
    pub fn add<F: Future<Output = ()> + 'static>(
        &self,
        start: impl FnOnce() -> F + Send + 'static,
    ) {
        self.change(|queue| queue.new.push(Box::new(|| Box::pin(start()))));
    }

    /// There are only a few tasks, so all of them get a look each time.
    fn poll(&self, running: &mut Vec<Task>, context: &mut Context) -> Poll<()> {
        let closing = {
            let mut queue = self.lock();
            queue.waker = Some(context.waker().clone());
            running.extend(queue.new.drain(..).map(|start| start()));
            queue.closing
        };
        running.retain_mut(|task| {
            // A mistake in one of them, such as with a broken icon, must not
            // stop the others.
            let poll = AssertUnwindSafe(|| task.as_mut().poll(context));
            matches!(catch_unwind(poll), Ok(Poll::Pending))
        });
        // A task that was added in between has woken this thread again.
        if closing && running.is_empty() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// Stops following when it is dropped.
pub struct Watcher {
    shared: Arc<Mutex<Shared>>,
    tasks: Tasks,
}

#[derive(Default)]
struct Shared {
    connection: Option<Connection>,
    /// The watcher is gone, maybe before there was a connection.
    ended: bool,
}

/// Sends what `read` finds: at the start, after every signal that fits
/// `signals`, and when a service called `name`, or with a name below it,
/// starts or stops. Sends `None` if `read` fails.
///
/// Each has a connection of its own, so that one that gets too many signals
/// does not hold up the others.
pub fn watch<T, R>(
    worker: &Worker,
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
    let tasks = worker.tasks()?.clone();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let watcher = Watcher {
        shared: shared.clone(),
        tasks: tasks.clone(),
    };
    let reader = Box::new(Reader { states, read });
    tasks.add(move || run(bus, name, signals, reader, shared));
    Ok(watcher)
}

/// What differs between the services. The rest is only compiled once.
trait Read {
    /// Asks the service, and passes on the answer. Returns `false` if nobody
    /// wants it any more.
    fn read<'a>(
        &'a self,
        connection: &'a Connection,
        name: &'a str,
    ) -> Pin<Box<dyn Future<Output = bool> + 'a>>;

    /// Rather nothing than something old.
    fn clear(&self);
}

struct Reader<T, R> {
    states: Sender<Option<T>>,
    read: R,
}

impl<T, R: AsyncFn(&Connection) -> zbus::Result<Option<T>>> Read for Reader<T, R> {
    fn read<'a>(
        &'a self,
        connection: &'a Connection,
        name: &'a str,
    ) -> Pin<Box<dyn Future<Output = bool> + 'a>> {
        Box::pin(async move {
            let state = (self.read)(connection).await.unwrap_or_else(|error| {
                // Normal if the service is not running.
                tracing::debug!("cannot ask {name}: {error}");
                None
            });
            self.states.send(state).is_ok()
        })
    }

    fn clear(&self) {
        let _ = self.states.send(None);
    }
}

async fn run(
    bus: Bus,
    name: String,
    signals: MatchRule<'static>,
    reader: Box<dyn Read>,
    shared: Arc<Mutex<Shared>>,
) {
    let mut follow = Box::pin(follow(bus, &name, signals, &*reader, &shared));
    // Until the watcher is dropped, which wakes the thread.
    let result = poll_fn(|context| {
        let ended = lock(&shared).ended;
        if ended {
            return Poll::Ready(Ok(()));
        }
        follow.as_mut().poll(context)
    });
    if let Err(error) = result.await {
        tracing::error!("cannot follow {name}: {error}");
        reader.clear();
    }
    drop(follow);
    let connection = lock(&shared).connection.take();
    if let Some(connection) = connection {
        let _ = connection.close().await;
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs until the connection or the receiver is gone.
async fn follow(
    bus: Bus,
    name: &str,
    signals: MatchRule<'static>,
    reader: &dyn Read,
    shared: &Mutex<Shared>,
) -> zbus::Result<()> {
    let builder = match bus {
        Bus::System => connection::Builder::system(),
        Bus::Session => connection::Builder::session(),
    };
    let connection = builder.method_timeout(TIMEOUT).build().await?;
    lock(shared).connection = Some(connection.clone());
    let owners = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(DBUS)
        .interface(DBUS)
        .member("NameOwnerChanged")
        .arg0ns(name.to_owned())
        .build()?;
    let mut streams = [
        MessageStream::for_match_rule(signals, &connection, None).await?,
        MessageStream::for_match_rule(owners, &connection, None).await?,
    ];
    while reader.read(&connection, name).await && any_message(&mut streams).await {}
    Ok(())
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
        let Some(connection) = lock(&self.shared).connection.clone() else {
            return;
        };
        self.tasks.add(move || async move {
            let place = (&*service, &*path, interface);
            then(call(&connection, place, method, &body).await);
        });
    }
}

/// A service, a path and an interface.
pub type Place = (String, String, &'static str);

impl Drop for Watcher {
    fn drop(&mut self) {
        lock(&self.shared).ended = true;
        self.tasks.change(|_| {});
    }
}

/// Calls a method. This may start the service.
pub async fn call<B, T>(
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

/// Like [`call`], without starting the service if it is not running.
pub async fn ask<B, T>(
    connection: &Connection,
    place: (&str, &str, &str),
    method: &str,
    body: &B,
) -> zbus::Result<T>
where
    B: serde::Serialize + zbus::DynamicType,
    T: for<'d> DynamicDeserialize<'d>,
{
    let service = place.0;
    // The others are there, or cannot be started.
    let can_start = service != DBUS && !service.starts_with(':');
    if can_start && !has_owner(connection, service).await? {
        return Err(zbus::Error::Failure(format!("{service} is not running")));
    }
    call(connection, place, method, body).await
}

/// Whether a service is running.
pub async fn has_owner(connection: &Connection, service: &str) -> zbus::Result<bool> {
    let place = (DBUS, "/org/freedesktop/DBus", DBUS);
    call(connection, place, "NameHasOwner", &(service,)).await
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
