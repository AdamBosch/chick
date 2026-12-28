//! Whether Bluetooth is on, and what is connected, from BlueZ.

use std::io;

use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::{BTN_LEFT, Span, markup};
use zbus::fdo::ManagedObjects;
use zbus::message::Type;
use zbus::{Connection, MatchRule};

use super::{Item, Look, Module, Slot, plain};
use crate::bus::{self, Bus, Watcher, get};
use crate::{config, process};

const SERVICE: &str = "org.bluez";
const LONGEST_NAME: usize = 60;

pub struct Bluetooth {
    config: config::Command,
    state: Option<Radio>,
    _watcher: Watcher,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Radio {
    on: bool,
    /// Names of the connected devices, with their charge in percent.
    devices: Vec<(String, Option<u8>)>,
}

impl Bluetooth {
    pub fn start(slot: Slot<Self>, config: &config::Command) -> io::Result<Self> {
        let states = slot.receive(|bluetooth: &mut Self, state| bluetooth.state = state)?;
        let signals = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(SERVICE)
            .build()
            .map_err(io::Error::other)?;
        Ok(Self {
            config: config.clone(),
            state: None,
            _watcher: bus::watch(&slot.bus, Bus::System, SERVICE, signals, states, read)?,
        })
    }
}

async fn read(connection: &Connection) -> zbus::Result<Option<Radio>> {
    let place = (SERVICE, "/", "org.freedesktop.DBus.ObjectManager");
    let objects = bus::ask(connection, place, "GetManagedObjects", &()).await?;
    Ok(parse(&objects))
}

/// `None` without an adapter.
fn parse(objects: &ManagedObjects) -> Option<Radio> {
    let mut radio = None;
    let mut devices = Vec::new();
    for interfaces in objects.values() {
        let find = |name: &str| {
            let mut all = interfaces.iter();
            all.find_map(|(key, values)| (key.as_str() == name).then_some(values))
        };
        if let Some(adapter) = find("org.bluez.Adapter1") {
            let radio = radio.get_or_insert_with(Radio::default);
            radio.on |= get(adapter, "Powered").unwrap_or(false);
        }
        if let Some(device) = find("org.bluez.Device1")
            && get(device, "Connected") == Some(true)
        {
            let name: String = get(device, "Alias").unwrap_or_default();
            let charge = find("org.bluez.Battery1").and_then(|b| get(b, "Percentage"));
            devices.push((markup::clean(&name, LONGEST_NAME), charge));
        }
    }
    devices.sort();
    radio.map(|radio| Radio { devices, ..radio })
}

impl Module for Bluetooth {
    fn view(&self, _: &WlOutput) -> Vec<Item> {
        let show = |radio: &Radio| {
            let (icon, look) = match (radio.on, radio.devices.is_empty()) {
                (false, _) => ("󰂲", Look::Muted),
                (true, true) => ("󰂯", Look::Normal),
                (true, false) => ("󰂱", Look::Normal),
            };
            let clickable = !self.config.on_click.is_empty();
            Item::new(icon).look(look).clickable(clickable)
        };
        self.state.iter().map(show).collect()
    }

    fn tooltip(&self, _: u32) -> Option<Vec<Span>> {
        self.state.as_ref().map(|radio| plain(explain(radio)))
    }

    fn press(&mut self, _: u32, button: u32) {
        if button == BTN_LEFT {
            process::run(&self.config.on_click);
        }
    }
}

fn explain(radio: &Radio) -> String {
    if !radio.on {
        return "Bluetooth is off".into();
    }
    if radio.devices.is_empty() {
        return "No device connected".into();
    }
    let show = |(name, charge): &(String, Option<u8>)| match charge {
        Some(charge) => format!("{name} ({charge}%)"),
        None => name.clone(),
    };
    let lines: Vec<String> = radio.devices.iter().map(show).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::{OwnedVariant, Variant};

    type Property = (&'static str, Variant<'static>);

    fn objects(list: &[(&str, &str, &[Property])]) -> ManagedObjects {
        let mut objects = ManagedObjects::new();
        for (path, interface, values) in list {
            let own = |(name, value): &Property| {
                let value = OwnedVariant::try_from(value).unwrap();
                ((*name).to_owned(), value)
            };
            let object = objects.entry(path.parse().unwrap()).or_default();
            let values = values.iter().map(own).collect();
            object.insert(interface.parse().unwrap(), values);
        }
        objects
    }

    #[test]
    fn lists_connected_devices() {
        assert_eq!(parse(&objects(&[])), None);
        let yes = || Variant::from(true);
        let list = objects(&[
            ("/a", "org.bluez.Adapter1", &[("Powered", yes())]),
            (
                "/a/b",
                "org.bluez.Device1",
                &[("Connected", yes()), ("Alias", Variant::from("Phones"))],
            ),
            (
                "/a/b",
                "org.bluez.Battery1",
                &[("Percentage", Variant::from(80u8))],
            ),
            (
                "/a/c",
                "org.bluez.Device1",
                &[("Connected", Variant::from(false))],
            ),
        ]);
        let radio = parse(&list).unwrap();
        assert_eq!(explain(&radio), "Phones (80%)");
        let off = objects(&[("/a", "org.bluez.Adapter1", &[])]);
        assert_eq!(explain(&parse(&off).unwrap()), "Bluetooth is off");
    }
}
