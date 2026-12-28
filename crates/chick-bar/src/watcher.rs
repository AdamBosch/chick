//! The list of the programs that have tray icons.
//!
//! One program of the session keeps it, the StatusNotifierWatcher. If there is
//! none, this one does. Otherwise it waits in line for the name, reads the list
//! of the other, and goes on with it when that one ends.

use std::cell::RefCell;
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chick_ui::calloop::channel::Sender;
use futures_core::Stream;
use zbus::fdo::RequestNameFlags;
use zbus::message::{Header, Type};
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, MatchRule, MessageStream, ObjectPath, fdo, interface};

use crate::bus::{self, Bus, Tasks, Worker};

const NAME: &str = "org.kde.StatusNotifierWatcher";
const PATH: &str = "/StatusNotifierWatcher";
/// Where an icon is if the program only gives its name.
const ITEM_PATH: &str = "/StatusNotifierItem";
const DBUS: (&str, &str, &str) = (
    "org.freedesktop.DBus",
    "/org/freedesktop/DBus",
    "org.freedesktop.DBus",
);
/// More are ignored, since each one costs a connection.
pub const MOST_ITEMS: usize = 64;

/// Sends the addresses of all icons, whenever they change. An address is the
/// name of a service, with a path right after it.
pub fn follow(worker: &Worker, items: Sender<Option<Vec<String>>>) -> io::Result<bus::Watcher> {
    let signals = MatchRule::builder()
        .msg_type(Type::Signal)
        .path(PATH)
        .interface(NAME)
        .build()
        .map_err(io::Error::other)?;
    let host = Host {
        name: RefCell::default(),
        owner: RefCell::default(),
        last: RefCell::default(),
        own: List {
            addresses: Arc::default(),
            tasks: worker.tasks()?.clone(),
        },
    };
    let read = async move |connection: &Connection| host.read(connection).await;
    bus::watch(worker, Bus::Session, NAME, signals, items, read)
}

/// The side that shows the icons.
struct Host {
    /// Its name on the bus, once it has one.
    name: RefCell<Option<String>>,
    /// Who keeps the list.
    owner: RefCell<String>,
    /// The last list, to go on with it.
    last: RefCell<Vec<String>>,
    own: List,
}

impl Host {
    async fn read(&self, connection: &Connection) -> zbus::Result<Option<Vec<String>>> {
        if self.name.borrow().is_none() {
            let name = self.start(connection).await;
            let name = name.inspect_err(|error| tracing::error!("no tray: {error}"))?;
            self.name.replace(Some(name));
        }
        let owner: String = bus::ask(connection, DBUS, "GetNameOwner", &(NAME,)).await?;
        let is_own = connection
            .unique_name()
            .is_some_and(|n| n.as_str() == owner);
        if self.owner.replace(owner.clone()) != owner {
            tracing::debug!("the list of tray icons is kept by {owner}");
            if is_own {
                // Many programs do not notice that the other one has ended.
                for address in self.last.take() {
                    self.own.add(connection, address).await?;
                }
            } else {
                let name = self.name.borrow().clone();
                let place = (owner.as_str(), PATH, NAME);
                let method = "RegisterStatusNotifierHost";
                let result: zbus::Result<()> =
                    bus::ask(connection, place, method, &(name.unwrap_or_default(),)).await;
                if let Err(error) = result {
                    tracing::warn!("cannot join the tray of another program: {error}");
                }
            }
        }
        let list = if is_own {
            self.own.lock().clone()
        } else {
            let values = bus::properties(connection, &owner, PATH, NAME).await?;
            bus::get(&values, "RegisteredStatusNotifierItems").unwrap_or_default()
        };
        self.last.replace(list.clone());
        Ok(Some(list))
    }

    /// Returns its name.
    async fn start(&self, connection: &Connection) -> zbus::Result<String> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let watcher = Watcher(self.own.clone());
        connection.object_server().at(PATH, watcher).await?;
        // Neither takes it from another program, nor lets one take it.
        let flags = RequestNameFlags::empty();
        connection.request_name_with_flags(NAME, flags).await?;
        // After a reload, the old one may still be there.
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("org.kde.StatusNotifierHost-{}-{count}", std::process::id());
        connection.request_name(name.as_str()).await?;
        Ok(name)
    }
}

/// Addresses that were registered here, oldest first.
#[derive(Clone)]
struct List {
    addresses: Arc<Mutex<Vec<String>>>,
    tasks: Tasks,
}

impl List {
    fn lock(&self) -> MutexGuard<'_, Vec<String>> {
        let list = self.addresses.lock();
        list.unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps an address until its service ends.
    async fn add(&self, connection: &Connection, address: String) -> zbus::Result<()> {
        {
            let mut list = self.lock();
            if list.contains(&address) || list.len() >= MOST_ITEMS {
                return Ok(());
            }
            list.push(address.clone());
        }
        let (list, connection) = (self.clone(), connection.clone());
        let emitter = SignalEmitter::new(&connection, PATH)?.into_owned();
        Watcher::status_notifier_item_registered(&emitter, &address).await?;
        self.tasks.add(move || async move {
            let result: zbus::Result<()> = async {
                if let Some((service, _)) = split(&address)
                    && !wait_for_end(&connection, service).await?
                {
                    return Ok(());
                }
                list.lock().retain(|known| *known != address);
                Watcher::status_notifier_item_unregistered(&emitter, &address).await
            }
            .await;
            if let Err(error) = result {
                tracing::debug!("cannot follow {address}: {error}");
            }
        });
        Ok(())
    }
}

/// Returns `false` if the connection is lost instead.
async fn wait_for_end(connection: &Connection, service: &str) -> zbus::Result<bool> {
    let ends = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .member("NameOwnerChanged")
        .arg(0, service.to_owned())
        .arg(2, "")
        .build()?;
    let mut ends = MessageStream::for_match_rule(ends, connection, None).await?;
    // It may have ended before this listened.
    while bus::has_owner(connection, service).await? {
        let next = poll_fn(|context| Pin::new(&mut ends).poll_next(context));
        if next.await.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The service and the path of an address. `None` if it is malformed.
pub fn split(address: &str) -> Option<(&str, &str)> {
    let (service, path) = match address.find('/') {
        Some(start) => address.split_at(start),
        None => (address, ITEM_PATH),
    };
    let valid = BusName::try_from(service).is_ok() && ObjectPath::try_from(path).is_ok();
    valid.then_some((service, path))
}

/// The address for what a program registers: a service, a path, or both.
fn address(sender: &str, registered: &str) -> Option<String> {
    let address = if registered.starts_with('/') {
        format!("{sender}{registered}")
    } else {
        registered.to_owned()
    };
    let (service, path) = split(&address)?;
    Some(format!("{service}{path}"))
}

/// The side that keeps the list.
struct Watcher(List);

#[interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        service: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        let sender = header.sender().map_or("", |name| name.as_str());
        let Some(address) = address(sender, &service) else {
            return Err(fdo::Error::InvalidArgs("not a service or a path".into()));
        };
        Ok(self.0.add(connection, address).await?)
    }

    /// Nothing to do, because this program itself is one that is always there.
    fn register_status_notifier_host(&self, _service: String) {}

    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.0.lock().clone()
    }

    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_programs_register() {
        let from = |registered| address(":1.5", registered);
        assert_eq!(from("/a/b").unwrap(), ":1.5/a/b");
        assert_eq!(from(":1.7").unwrap(), ":1.7/StatusNotifierItem");
        assert_eq!(from("org.a-1-2").unwrap(), "org.a-1-2/StatusNotifierItem");
        assert_eq!(from("org.a/b").unwrap(), "org.a/b");
        for wrong in ["", "a", "org.a//b", "org a/b", "//"] {
            assert_eq!(from(wrong), None, "{wrong:?}");
        }
        assert_eq!(split(":1.5/a/b"), Some((":1.5", "/a/b")));
    }
}
