//! Menus that other programs offer over D-Bus, as `com.canonical.dbusmenu`.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use chick_ui::calloop::channel::Sender;
use chick_ui::markup;
use zbus::message::Type;
use zbus::{Connection, MatchRule, OwnedVariant, Variant};

use crate::bus::{self, Bus, Place, Values, Watcher, Worker, get};

const INTERFACE: &str = "com.canonical.dbusmenu";
const LONGEST_LABEL: usize = 200;
/// In the whole menu.
const MOST_ENTRIES: usize = 1000;
const DEEPEST: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Separator,
    Action(Action),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Action {
    /// Chosen by the program.
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub mark: Option<Mark>,
    /// `None` if it does not open another menu.
    pub submenu: Option<Vec<Entry>>,
}

/// Whether something is on, for entries that can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Check(bool),
    Radio(bool),
}

/// Children as D-Bus has them: ID, properties and their own children.
type Node = (i32, Values, Vec<OwnedVariant>);

/// Sends the menu now, and whenever it changes.
pub fn follow(
    worker: &Worker,
    service: &str,
    path: &str,
    menus: Sender<Option<Vec<Entry>>>,
) -> io::Result<Watcher> {
    let signals = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(service.to_owned())
        .path(path.to_owned())
        .build()
        .map_err(io::Error::other)?;
    let place = (service.to_owned(), path.to_owned());
    let announced = AtomicBool::new(false);
    let read = async move |connection: &Connection| {
        let place = (place.0.as_str(), place.1.as_str(), INTERFACE);
        // Some programs only fill the menu then. Only once, because it can
        // make them send a signal.
        if !announced.swap(true, Ordering::Relaxed) {
            let result: zbus::Result<bool> =
                bus::ask(connection, place, "AboutToShow", &(0,)).await;
            if let Err(error) = result {
                tracing::debug!("a menu does not want to know: {error}");
            }
        }
        let all: Vec<&str> = Vec::new();
        let (_, root): (u32, Node) =
            bus::ask(connection, place, "GetLayout", &(0, -1, all)).await?;
        Ok(Some(parse(root)))
    };
    bus::watch(worker, Bus::Session, service, signals, menus, read)
}

/// Tells a program that something was chosen.
pub fn choose(watcher: &Watcher, service: &str, path: &str, id: i32) {
    let body = (id, "clicked", Variant::from(0), 0u32);
    watcher.call(place(service, path), "Event", body);
}

/// Tells a program that a submenu opens. It sends a signal if that changes it.
pub fn announce(watcher: &Watcher, service: &str, path: &str, id: i32) {
    // Not all programs know this, and it does not matter.
    watcher.call_then(place(service, path), "AboutToShow", (id,), drop);
}

fn place(service: &str, path: &str) -> Place {
    (service.into(), path.into(), INTERFACE)
}

fn parse((_, _, children): Node) -> Vec<Entry> {
    let mut left = MOST_ENTRIES;
    entries(children, 0, &mut left)
}

fn entries(children: Vec<OwnedVariant>, depth: usize, left: &mut usize) -> Vec<Entry> {
    let mut entries = Vec::new();
    for child in children {
        let Ok((id, values, children)) = Node::try_from(child) else {
            continue;
        };
        if get(&values, "visible") == Some(false) {
            continue;
        }
        if *left == 0 {
            break;
        }
        *left -= 1;
        let text = |name| get::<String>(&values, name).unwrap_or_default();
        if text("type") == "separator" {
            // None at the start, and never two in a row.
            if matches!(entries.last(), Some(Entry::Action(_))) {
                entries.push(Entry::Separator);
            }
            continue;
        }
        let is_on = get(&values, "toggle-state") == Some(1);
        let has_submenu = text("children-display") == "submenu" && depth < DEEPEST;
        entries.push(Entry::Action(Action {
            id,
            label: label(&text("label")),
            enabled: get(&values, "enabled").unwrap_or(true),
            mark: match text("toggle-type").as_str() {
                "checkmark" => Some(Mark::Check(is_on)),
                "radio" => Some(Mark::Radio(is_on)),
                _ => None,
            },
            submenu: has_submenu.then(|| self::entries(children, depth + 1, left)),
        }));
    }
    entries.pop_if(|entry| *entry == Entry::Separator);
    entries
}

/// Without the underscores that mark access keys. Two stand for a real one.
fn label(text: &str) -> String {
    let mut label = String::new();
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match character {
            '_' => label.extend(characters.next()),
            _ => label.push(character),
        }
    }
    markup::clean(&label, LONGEST_LABEL).replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: i32, values: &[(&str, Variant<'static>)], children: Vec<Variant<'_>>) -> Node {
        let own = |value: &Variant| OwnedVariant::try_from(value).unwrap();
        let values = values.iter().map(|(name, v)| ((*name).into(), own(v)));
        (id, values.collect(), children.iter().map(own).collect())
    }

    fn child(
        id: i32,
        values: &[(&str, Variant<'static>)],
        children: Vec<Variant<'static>>,
    ) -> Variant<'static> {
        Variant::from(node(id, values, children))
    }

    fn separator() -> Variant<'static> {
        child(9, &[("type", "separator".into())], vec![])
    }

    #[test]
    fn reads_a_menu() {
        let submenu = [
            ("label", "More".into()),
            ("children-display", "submenu".into()),
        ];
        let checked = [
            ("label", "_On".into()),
            ("toggle-type", "checkmark".into()),
            ("toggle-state", 1.into()),
            ("enabled", false.into()),
        ];
        let hidden = [("visible", false.into())];
        let children = vec![
            separator(),
            child(1, &checked, vec![]),
            separator(),
            child(2, &hidden, vec![]),
            separator(),
            child(3, &submenu, vec![child(4, &[], vec![])]),
            Variant::from("nonsense"),
            separator(),
        ];
        let plain = Action {
            enabled: true,
            ..Action::default()
        };
        let on = Action {
            id: 1,
            label: "On".into(),
            mark: Some(Mark::Check(true)),
            ..Action::default()
        };
        let more = Action {
            id: 3,
            label: "More".into(),
            submenu: Some(vec![Entry::Action(Action {
                id: 4,
                ..plain.clone()
            })]),
            ..plain
        };
        assert_eq!(
            parse(node(0, &[], children)),
            [Entry::Action(on), Entry::Separator, Entry::Action(more)]
        );
    }

    #[test]
    fn huge_menus_are_cut_off() {
        let many = (0..2000).map(|id| child(id, &[], vec![])).collect();
        assert_eq!(parse(node(0, &[], many)).len(), MOST_ENTRIES);
    }

    #[test]
    fn labels_lose_their_access_keys() {
        assert_eq!(label("_Quit"), "Quit");
        assert_eq!(label("snake__case_"), "snake_case");
        assert_eq!(label(" a\nb "), "a b");
    }
}
