//! The charge of the battery, from UPower.

use std::io;

use chick_ui::Span;
use chick_ui::client::protocol::wl_output::WlOutput;
use zbus::message::Type;
use zbus::{Connection, MatchRule};

use super::{Item, Look, Module, Slot, plain};
use crate::bus::{self, Bus, Values, Watcher, get};
use crate::config;

const SERVICE: &str = "org.freedesktop.UPower";
/// All batteries together, without those of mice and so on.
const PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const INTERFACE: &str = "org.freedesktop.UPower.Device";

const LEVELS: [char; 10] = ['󰁺', '󰁻', '󰁼', '󰁽', '󰁾', '󰁿', '󰂀', '󰂁', '󰂂', '󰁹'];
const CHARGING: char = '󰂄';

pub struct Battery {
    limits: config::Battery,
    charge: Option<Charge>,
    _watcher: Watcher,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Charge {
    percent: u8,
    state: Power,
    /// In seconds, until it is full or empty.
    left: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Power {
    Charging,
    /// Plugged in, but not charging.
    Plugged,
    Battery,
}

impl Battery {
    pub fn start(slot: Slot<Self>, config: &config::Battery) -> io::Result<Self> {
        let charges = slot.receive(|battery: &mut Self, charge| battery.charge = charge)?;
        let signals = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(SERVICE)
            .path(PATH)
            .build()
            .map_err(io::Error::other)?;
        Ok(Self {
            limits: config.clone(),
            charge: None,
            _watcher: bus::watch(Bus::System, SERVICE, signals, charges, read)?,
        })
    }
}

async fn read(connection: &Connection) -> zbus::Result<Option<Charge>> {
    // Unlike for other services, asking may start it, because nothing else does.
    let proxy = zbus::Proxy::new(connection, SERVICE, PATH, "org.freedesktop.DBus.Properties");
    let values: Values = proxy.await?.call("GetAll", &(INTERFACE,)).await?;
    Ok(parse(&values))
}

fn parse(values: &Values) -> Option<Charge> {
    const BATTERY: u32 = 2;
    if get::<bool>(values, "IsPresent") != Some(true) || get::<u32>(values, "Type") != Some(BATTERY)
    {
        return None;
    }
    let state = match get::<u32>(values, "State")? {
        1 => Power::Charging,
        4 | 5 => Power::Plugged,
        _ => Power::Battery,
    };
    let left = match state {
        Power::Charging => get::<i64>(values, "TimeToFull"),
        Power::Battery => get::<i64>(values, "TimeToEmpty"),
        Power::Plugged => None,
    };
    Some(Charge {
        percent: get::<f64>(values, "Percentage")?.round().clamp(0.0, 100.0) as u8,
        state,
        // Zero means that it is not known yet.
        left: left.filter(|&seconds| seconds > 0),
    })
}

impl Module for Battery {
    fn view(&self, _: &WlOutput) -> Vec<Item> {
        let show = |charge| Item::new(show(charge)).look(look(charge, &self.limits));
        self.charge.map(show).into_iter().collect()
    }

    fn tooltip(&self, _: u32) -> Option<Vec<Span>> {
        self.charge.map(|charge| plain(explain(charge)))
    }
}

fn show(charge: Charge) -> String {
    let icon = match charge.state {
        Power::Charging => CHARGING,
        _ => LEVELS[usize::from(charge.percent / 10).min(LEVELS.len() - 1)],
    };
    format!("{}% {icon}", charge.percent)
}

fn look(charge: Charge, limits: &config::Battery) -> Look {
    if charge.state != Power::Battery {
        Look::Normal
    } else if charge.percent <= limits.critical {
        Look::Urgent
    } else if charge.percent <= limits.warning {
        Look::Warning
    } else {
        Look::Normal
    }
}

fn explain(charge: Charge) -> String {
    let left = charge.left.map(|seconds| {
        let minutes = seconds / 60;
        format!("{} h {:02} min", minutes / 60, minutes % 60)
    });
    match (charge.state, left) {
        (Power::Charging, Some(left)) => format!("Full in {left}"),
        (Power::Charging, None) => "Charging".into(),
        (Power::Plugged, _) if charge.percent >= 99 => "Full".into(),
        (Power::Plugged, _) => "Plugged in, not charging".into(),
        (Power::Battery, Some(left)) => format!("{left} left"),
        (Power::Battery, None) => "On battery".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::{OwnedVariant, Variant};

    fn values(state: u32, percent: f64) -> Values {
        let values = [
            ("IsPresent", Variant::from(true)),
            ("Type", Variant::from(2u32)),
            ("State", Variant::from(state)),
            ("Percentage", Variant::from(percent)),
            ("TimeToEmpty", Variant::from(5400i64)),
            ("TimeToFull", Variant::from(0i64)),
        ];
        let own = |(name, value): (&str, Variant<'static>)| {
            (name.to_owned(), OwnedVariant::try_from(value).unwrap())
        };
        values.map(own).into()
    }

    #[test]
    fn reads_and_explains() {
        let charge = parse(&values(2, 79.4)).unwrap();
        assert_eq!(show(charge), "79% 󰂁");
        assert_eq!(explain(charge), "1 h 30 min left");
        let charge = parse(&values(1, 100.0)).unwrap();
        assert_eq!(show(charge), "100% 󰂄");
        assert_eq!(explain(charge), "Charging");
        let charge = parse(&values(5, 79.0)).unwrap();
        assert_eq!(explain(charge), "Plugged in, not charging");
        assert_eq!(
            show(Charge {
                percent: 0,
                ..charge
            }),
            "0% 󰁺"
        );
    }

    #[test]
    fn hides_without_a_battery() {
        assert_eq!(parse(&Values::new()), None);
        let mut values = values(2, 50.0);
        values.insert("IsPresent".into(), OwnedVariant::from(false));
        assert_eq!(parse(&values), None);
    }

    #[test]
    fn warns_only_on_battery() {
        let limits = config::Battery::default();
        let look = |state, percent| look(parse(&values(state, percent)).unwrap(), &limits);
        assert_eq!(look(2, 31.0), Look::Normal);
        assert_eq!(look(2, 30.0), Look::Warning);
        assert_eq!(look(2, 15.0), Look::Urgent);
        assert_eq!(look(1, 5.0), Look::Normal);
    }
}
