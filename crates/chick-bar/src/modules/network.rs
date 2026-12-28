//! The connection to the network: interfaces from the kernel, and the name and
//! strength of the Wi-Fi from iwd.

use std::fs;
use std::io;
use std::net::UdpSocket;
use std::os::fd::OwnedFd;
use std::path::Path;

use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::{BTN_LEFT, Span, markup};
use rustix::io::Errno;
use rustix::net::netlink::SocketAddrNetlink;
use rustix::net::{AddressFamily, RecvFlags, SocketFlags, SocketType, bind, recv, socket_with};
use zbus::fdo::ManagedObjects;
use zbus::message::Type;
use zbus::{Connection, MatchRule, OwnedObjectPath, interface};

use super::{Item, Look, Module, Slot, plain};
use crate::bus::{self, Bus, Watcher, get};
use crate::{config, process};

const LINKS: &str = "/sys/class/net";
const SERVICE: &str = "net.connman.iwd";
const AGENT_PATH: &str = "/org/chick/Bar/Signal";

/// iwd reports when the signal passes one of these, in dBm.
const LIMITS: [i16; 4] = [-55, -65, -72, -80];
/// One more than there are limits, strongest first.
const STRENGTHS: [(&str, &str); LIMITS.len() + 1] = [
    ("󰤨", "excellent"),
    ("󰤥", "good"),
    ("󰤢", "fair"),
    ("󰤟", "weak"),
    ("󰤯", "very weak"),
];

pub struct Network {
    config: config::Command,
    links: Vec<Link>,
    wifi: Option<Wifi>,
    /// An index of [`STRENGTHS`]. `None` if iwd did not tell.
    strength: Option<usize>,
    _watcher: Watcher,
}

/// A network interface that is backed by a device.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Link {
    name: String,
    wireless: bool,
    up: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Wifi {
    network: String,
}

impl Network {
    pub fn start(slot: Slot<Self>, config: &config::Command) -> io::Result<Self> {
        slot.readable(link_events()?, |network, events| {
            drain(events)?;
            network.links = read_links(Path::new(LINKS));
            Ok(())
        })?;
        let strengths = slot.receive(|network: &mut Self, level: u8| {
            network.strength = Some(usize::from(level).min(STRENGTHS.len() - 1));
        })?;
        let wifi = slot.receive(|network: &mut Self, wifi: Option<Wifi>| {
            if wifi.is_none() {
                network.strength = None;
            }
            network.wifi = wifi;
        })?;
        let signals = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(SERVICE)
            .build()
            .map_err(io::Error::other)?;
        let read = async move |connection: &Connection| {
            let agent = Agent(strengths.clone());
            // Does nothing if it is there already.
            connection.object_server().at(AGENT_PATH, agent).await?;
            read_wifi(connection).await
        };
        Ok(Self {
            config: config.clone(),
            links: read_links(Path::new(LINKS)),
            wifi: None,
            strength: None,
            _watcher: bus::watch(&slot.bus, Bus::System, SERVICE, signals, wifi, read)?,
        })
    }

    /// The one to show. A cable is better than Wi-Fi.
    fn link(&self) -> Option<&Link> {
        let up = self.links.iter().filter(|link| link.up);
        up.min_by_key(|link| link.wireless)
    }
}

/// Readable when an interface changes.
fn link_events() -> io::Result<OwnedFd> {
    /// `RTMGRP_LINK` in the kernel.
    const LINK_GROUP: u32 = 1;
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    let socket = socket_with(AddressFamily::NETLINK, SocketType::RAW, flags, None)?;
    bind(&socket, &SocketAddrNetlink::new(0, LINK_GROUP))?;
    Ok(socket)
}

/// Only that something happened matters, not what.
fn drain(events: &OwnedFd) -> io::Result<()> {
    loop {
        match recv(events, &mut [0u8; 4096][..], RecvFlags::empty()) {
            // `NOBUFS` means that some were lost.
            Ok(_) | Err(Errno::INTR | Errno::NOBUFS) => {}
            Err(Errno::AGAIN) => return Ok(()),
            Err(error) => return Err(error.into()),
        }
    }
}

fn read_links(directory: &Path) -> Vec<Link> {
    let mut links: Vec<Link> = (fs::read_dir(directory).into_iter().flatten().flatten())
        .map(|entry| entry.path())
        // Leaves out bridges, tunnels and so on.
        .filter(|path| path.join("device").exists())
        .filter_map(|path| {
            let state = fs::read_to_string(path.join("operstate")).unwrap_or_default();
            Some(Link {
                name: path.file_name()?.to_str()?.into(),
                wireless: path.join("phy80211").exists() || path.join("wireless").exists(),
                up: state.trim() == "up",
            })
        })
        .collect();
    links.sort_by(|a, b| a.name.cmp(&b.name));
    links
}

async fn read_wifi(connection: &Connection) -> zbus::Result<Option<Wifi>> {
    let place = (SERVICE, "/", "org.freedesktop.DBus.ObjectManager");
    let objects = bus::ask(connection, place, "GetManagedObjects", &()).await?;
    let Some((station, wifi)) = parse(&objects) else {
        return Ok(None);
    };
    // Fails if it is registered already, or if another program has done so.
    let place = (SERVICE, station.as_str(), "net.connman.iwd.Station");
    let agent = OwnedObjectPath::try_from(AGENT_PATH)?;
    let body = (agent, LIMITS.to_vec());
    let registered: zbus::Result<()> =
        bus::ask(connection, place, "RegisterSignalLevelAgent", &body).await;
    if let Err(error) = registered {
        tracing::debug!("cannot follow the Wi-Fi signal: {error}");
    }
    Ok(Some(wifi))
}

/// The station that is connected, and to what.
fn parse(objects: &ManagedObjects) -> Option<(&OwnedObjectPath, Wifi)> {
    let find = |path: &str, name: &str| {
        let mut all = objects.iter().filter(|(key, _)| key.as_str() == path);
        let mut interfaces = all.next()?.1.iter();
        interfaces.find_map(|(key, values)| (key.as_str() == name).then_some(values))
    };
    objects.keys().find_map(|path| {
        let station = find(path.as_str(), "net.connman.iwd.Station")?;
        let network: OwnedObjectPath = get(station, "ConnectedNetwork")?;
        let network = find(network.as_str(), "net.connman.iwd.Network")?;
        let name = get::<String>(network, "Name")?;
        let network = markup::clean(&name, 60);
        Some((path, Wifi { network }))
    })
}

/// iwd calls this when the strength of the signal changes, and once after it
/// was registered.
struct Agent(chick_ui::calloop::channel::Sender<u8>);

#[interface(name = "net.connman.iwd.SignalLevelAgent")]
impl Agent {
    fn changed(&self, _device: OwnedObjectPath, level: u8) {
        // Fails when the program is ending.
        let _ = self.0.send(level);
    }

    fn release(&self, _device: OwnedObjectPath) {}
}

impl Module for Network {
    fn view(&self, _: &WlOutput) -> Vec<Item> {
        // Nothing to say on machines without a network.
        if self.links.is_empty() {
            return Vec::new();
        }
        let item = match self.link() {
            None => Item::new("󰤮").look(Look::Muted),
            Some(link) if link.wireless => Item::new(STRENGTHS[self.strength.unwrap_or(0)].0),
            Some(_) => Item::new("󰈀"),
        };
        vec![item.clickable(!self.config.on_click.is_empty())]
    }

    fn tooltip(&self, _: u32) -> Option<Vec<Span>> {
        let Some(link) = self.link() else {
            return Some(plain("Not connected"));
        };
        let mut lines = Vec::new();
        if link.wireless {
            lines.extend(self.wifi.as_ref().map(|wifi| wifi.network.clone()));
            let strength = self.strength.map(|level| STRENGTHS[level].1);
            lines.extend(strength.map(|strength| format!("Signal: {strength}")));
        } else {
            lines.push("Ethernet".into());
        }
        lines.push(format!("Interface: {}", link.name));
        lines.extend(address().map(|address| format!("Address: {address}")));
        Some(plain(lines.join("\n")))
    }

    fn press(&mut self, _: u32, button: u32) {
        if button == BTN_LEFT {
            process::run(&self.config.on_click);
        }
    }
}

/// The address this machine uses towards the internet.
fn address() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // This only looks up the route. Nothing is sent. The address is one that is
    // reserved for documentation.
    socket.connect("192.0.2.1:9").ok()?;
    Some(socket.local_addr().ok()?.ip().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::{OwnedVariant, Variant};

    #[test]
    fn reads_interfaces() {
        let name = format!("chick-bar-links-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        for (name, parts, state) in [
            ("eth0", &["device"][..], "down"),
            ("lo", &[], "unknown"),
            ("wlan0", &["device", "phy80211"], "up"),
        ] {
            let link = directory.join(name);
            fs::create_dir_all(&link).unwrap();
            for part in parts {
                fs::create_dir_all(link.join(part)).unwrap();
            }
            fs::write(link.join("operstate"), format!("{state}\n")).unwrap();
        }
        let links = read_links(&directory);
        let _ = fs::remove_dir_all(&directory);
        let link = |name: &str, wireless, up| Link {
            name: name.into(),
            wireless,
            up,
        };
        let expected = [link("eth0", false, false), link("wlan0", true, true)];
        assert_eq!(links, expected);
        assert!(read_links(&directory).is_empty());
    }

    #[test]
    fn finds_the_connected_network() {
        let mut objects = ManagedObjects::new();
        assert!(parse(&objects).is_none());
        let mut add = |path: &str, interface: &str, name: &str, value: Variant<'static>| {
            let value = OwnedVariant::try_from(value).unwrap();
            let values = [(name.to_owned(), value)].into();
            let object = objects.entry(path.parse().unwrap()).or_default();
            object.insert(interface.parse().unwrap(), values);
        };
        let path = zbus::ObjectPath::try_from("/0/3/x").unwrap();
        let station = "net.connman.iwd.Station";
        add("/0/3", station, "ConnectedNetwork", Variant::from(path));
        let home = Variant::from("Home");
        add("/0/3/x", "net.connman.iwd.Network", "Name", home);
        let (station, wifi) = parse(&objects).unwrap();
        assert_eq!((station.as_str(), wifi.network.as_str()), ("/0/3", "Home"));
    }
}
