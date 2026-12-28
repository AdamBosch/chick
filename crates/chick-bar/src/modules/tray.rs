//! Icons of other programs, as StatusNotifierItem.

use std::io;
use std::path::Path;
use std::sync::Arc;

use chick_ui::calloop::channel::Sender;
use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::icon::{Loader, Picture};
use chick_ui::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, Span, markup};
use image::RgbaImage;
use zbus::message::Type;
use zbus::{Connection, MatchRule, OwnedObjectPath, fdo};

use super::{Icon, Item, Look, Module, Slot, plain};
use crate::bus::{self, Bus, Values, Watcher, get};
use crate::dbusmenu::{self, Entry};
use crate::menu::Event;
use crate::{config, watcher};

const INTERFACE: &str = "org.kde.StatusNotifierItem";
const LONGEST_NAME: usize = 100;
const LONGEST_TOOLTIP: usize = 1000;
const LARGEST_SIDE: i32 = 1024;

pub struct Tray {
    config: config::Tray,
    slot: Slot<Self>,
    programs: Vec<Program>,
    menu: Option<Menu>,
    /// Never used twice, so that late answers are not mixed up.
    next_id: u32,
    /// Gets the items that can only open a menu.
    only_menu: Sender<u32>,
    _watcher: Watcher,
}

/// A program with an icon.
struct Program {
    id: u32,
    address: String,
    service: String,
    path: String,
    /// `None` until it answers.
    status: Option<Status>,
    watcher: Watcher,
}

struct Menu {
    id: u32,
    program: u32,
    path: String,
    /// `None` until the program answers.
    entries: Option<Vec<Entry>>,
    _watcher: Watcher,
}

/// What a program tells about its icon.
#[derive(Debug, Default, PartialEq)]
struct Status {
    kind: Kind,
    /// Shown if there is no icon.
    letter: String,
    icon: Option<Arc<Picture>>,
    tooltip: Vec<Span>,
    menu: Option<String>,
    /// A left click opens the menu too.
    is_menu: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Kind {
    Passive,
    #[default]
    Active,
    NeedsAttention,
}

impl Tray {
    pub fn start(slot: Slot<Self>, config: &config::Tray) -> io::Result<Self> {
        let addresses = slot.receive(|tray: &mut Self, list: Option<Vec<String>>| {
            tray.follow(&list.unwrap_or_default());
        })?;
        let only_menu = slot.receive(Self::open_menu)?;
        let watcher = watcher::follow(&slot.bus, addresses)?;
        Ok(Self {
            config: config.clone(),
            slot,
            programs: Vec::new(),
            menu: None,
            next_id: 0,
            only_menu,
            _watcher: watcher,
        })
    }

    fn new_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1);
        self.next_id
    }

    /// Keeps those programs that are in the list, and adds new ones.
    fn follow(&mut self, addresses: &[String]) {
        self.programs.retain(|p| addresses.contains(&p.address));
        for address in addresses.iter().take(watcher::MOST_ITEMS) {
            if self.programs.iter().any(|p| p.address == *address) {
                continue;
            }
            match self.add(address) {
                Ok(program) => self.programs.push(program),
                Err(error) => tracing::warn!("no icon for {address:?}: {error}"),
            }
        }
        // In the order of the list, which is the same for all bars.
        (self.programs).sort_by_key(|p| addresses.iter().position(|a| *a == p.address));
        self.close_orphan();
    }

    /// Closes the menu if its program is gone.
    fn close_orphan(&mut self) {
        let programs = &self.programs;
        self.menu.take_if(|menu| {
            let mut programs = programs.iter();
            !programs.any(|p| p.id == menu.program && p.status.is_some())
        });
    }

    fn add(&mut self, address: &str) -> io::Result<Program> {
        let split = watcher::split(address);
        let (service, path) = split.ok_or_else(|| io::Error::other("bad address"))?;
        let id = self.new_id();
        let statuses = self.slot.receive(move |tray: &mut Self, status| {
            if let Some(program) = tray.programs.iter_mut().find(|p| p.id == id) {
                program.status = status;
                tray.close_orphan();
            }
        })?;
        let signals = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(service.to_owned())
            .path(path.to_owned())
            .build()
            .map_err(io::Error::other)?;
        let place = (service.to_owned(), path.to_owned());
        let loader = Loader {
            size: self.config.icon_size.into(),
            theme: self.config.icon_theme.clone(),
        };
        let read = async move |connection: &Connection| {
            let values = bus::properties(connection, &place.0, &place.1, INTERFACE).await?;
            Ok(Some(parse(&values, &loader)))
        };
        Ok(Program {
            id,
            address: address.into(),
            service: service.into(),
            path: path.into(),
            status: None,
            watcher: bus::watch(
                &self.slot.bus,
                Bus::Session,
                service,
                signals,
                statuses,
                read,
            )?,
        })
    }

    fn program(&self, id: u32) -> Option<(&Program, &Status)> {
        let program = self.programs.iter().find(|program| program.id == id)?;
        Some((program, program.status.as_ref()?))
    }

    /// It shows once the program has sent it.
    fn open_menu(&mut self, item: u32) {
        let id = self.new_id();
        let Some((program, status)) = self.program(item) else {
            return;
        };
        let Some(path) = status.menu.clone() else {
            // The program may have a menu of its own, but cannot know where.
            program.call("ContextMenu", (0, 0));
            return;
        };
        let entries = self.slot.receive(move |tray: &mut Self, entries| {
            if let Some(menu) = tray.menu.as_mut().filter(|menu| menu.id == id) {
                menu.entries = entries;
                // It does not answer, or not any more.
                tray.menu.take_if(|menu| menu.entries.is_none());
            }
        });
        let watcher =
            entries.and_then(|e| dbusmenu::follow(&self.slot.bus, &program.service, &path, e));
        match watcher {
            Ok(watcher) => {
                self.menu = Some(Menu {
                    id,
                    program: item,
                    path,
                    entries: None,
                    _watcher: watcher,
                });
            }
            Err(error) => tracing::error!("cannot open a menu: {error}"),
        }
    }
}

impl Program {
    fn call<B>(&self, method: &'static str, body: B)
    where
        B: serde::Serialize + zbus::DynamicType + Send + 'static,
    {
        self.watcher.call(self.place(), method, body);
    }

    fn place(&self) -> bus::Place {
        (self.service.clone(), self.path.clone(), INTERFACE)
    }
}

impl Module for Tray {
    fn view(&self, _: &WlOutput) -> Vec<Item> {
        let show = |program: &Program| {
            let status = program.status.as_ref()?;
            if status.kind == Kind::Passive && !self.config.show_passive {
                return None;
            }
            let icon = status.icon.clone().map(|picture| Icon {
                picture,
                size: self.config.icon_size,
            });
            let text = match icon {
                Some(_) => Vec::new(),
                None => plain(&status.letter),
            };
            Some(Item {
                id: program.id,
                icon,
                text,
                look: match status.kind {
                    Kind::NeedsAttention => Look::Warning,
                    _ => Look::Normal,
                },
                clickable: true,
            })
        };
        self.programs.iter().filter_map(show).collect()
    }

    fn tooltip(&self, item: u32) -> Option<Vec<Span>> {
        let (_, status) = self.program(item)?;
        Some(status.tooltip.clone()).filter(|spans| !spans.is_empty())
    }

    fn press(&mut self, item: u32, button: u32) {
        let Some((program, status)) = self.program(item) else {
            return;
        };
        // The positions are for programs that open a window there, which
        // Wayland does not let them do.
        match button {
            BTN_LEFT if !status.is_menu => {
                let only_menu = self.only_menu.clone();
                let place = program.place();
                (program.watcher).call_then(
                    place,
                    "Activate",
                    (0, 0),
                    move |result| match result {
                        Err(error) if is_unknown(&error) => drop(only_menu.send(item)),
                        Err(error) => tracing::warn!("a program ignores a click: {error}"),
                        Ok(()) => {}
                    },
                );
            }
            BTN_LEFT | BTN_RIGHT => self.open_menu(item),
            BTN_MIDDLE => program.call("SecondaryActivate", (0, 0)),
            _ => {}
        }
    }

    fn scroll(&mut self, item: u32, steps: i32) {
        if let Some((program, _)) = self.program(item) {
            program.call("Scroll", (steps, "vertical"));
        }
    }

    fn menu(&self) -> Option<(u32, &[Entry])> {
        let menu = self.menu.as_ref()?;
        let entries = menu
            .entries
            .as_ref()
            .filter(|entries| !entries.is_empty())?;
        Some((menu.program, entries))
    }

    fn menu_event(&mut self, event: Event) {
        let Some(menu) = &self.menu else {
            return;
        };
        if let Some((program, _)) = self.program(menu.program) {
            let (watcher, service) = (&program.watcher, &program.service);
            match event {
                Event::Chosen(id) => dbusmenu::choose(watcher, service, &menu.path, id),
                Event::Opened(id) => {
                    dbusmenu::announce(watcher, service, &menu.path, id);
                    return;
                }
                Event::Closed => {}
            }
        }
        self.menu = None;
    }
}

/// Whether a program does not have a method at all.
fn is_unknown(error: &zbus::Error) -> bool {
    use fdo::Error::{NotSupported, UnknownInterface, UnknownMethod};
    matches!(error, zbus::Error::FDO(error) if matches!(
        **error,
        UnknownMethod(_) | UnknownInterface(_) | NotSupported(_)
    ))
}

/// Reads icons from files, so not for the thread that draws.
fn parse(values: &Values, loader: &Loader) -> Status {
    let text = |name| get::<String>(values, name).unwrap_or_default();
    let clean = |text: &str| markup::clean(text, LONGEST_NAME).replace('\n', " ");
    let kind = match text("Status").as_str() {
        "Passive" => Kind::Passive,
        "NeedsAttention" => Kind::NeedsAttention,
        _ => Kind::Active,
    };

    let directory = text("IconThemePath");
    let named = |name: String| {
        if name.is_empty() {
            None
        } else if directory.starts_with('/') {
            loader.named_in(Path::new(&directory), &name)
        } else {
            loader.named(&name)
        }
    };
    let find = |name, pixmaps| {
        named(text(name)).or_else(|| {
            let pixmaps = get(values, pixmaps).unwrap_or_default();
            decode(choose(pixmaps, loader.size)?, loader)
        })
    };
    let attention = (kind == Kind::NeedsAttention)
        .then(|| find("AttentionIconName", "AttentionIconPixmap"))
        .flatten();
    let icon = attention.or_else(|| find("IconName", "IconPixmap"));

    let id = clean(&text("Id"));
    let title = Some(clean(&text("Title"))).filter(|title| !title.is_empty());
    let name = title.unwrap_or_else(|| id.clone());
    let letter = name.chars().next().unwrap_or('?').to_uppercase().collect();
    let menu = get::<OwnedObjectPath>(values, "Menu").map(|path| path.to_string());
    Status {
        kind,
        letter,
        icon: icon.map(Arc::new),
        tooltip: tooltip(values, name),
        // Some programs without a menu have one of these.
        menu: menu.filter(|path| !["/", "/NO_DBUSMENU"].contains(&path.as_str())),
        // Those that do not say so are made with `libappindicator`, whose
        // icons only have a menu.
        is_menu: get(values, "ItemIsMenu").unwrap_or(true),
    }
}

/// Without one, this is `name`.
fn tooltip(values: &Values, name: String) -> Vec<Span> {
    type ToolTip = (String, Vec<Pixmap>, String, String);
    let (_, _, title, text) = get::<ToolTip>(values, "ToolTip").unwrap_or_default();
    let title = markup::clean(&title, LONGEST_TOOLTIP);
    let text = markup::parse(&markup::clean(&text, LONGEST_TOOLTIP));
    let mut spans = match (title.is_empty(), text.is_empty()) {
        (true, true) if name.is_empty() => return Vec::new(),
        (true, true) => return plain(name),
        (true, false) => return text,
        (false, _) => plain(title),
    };
    if !text.is_empty() {
        spans[0].bold = true;
        spans.extend(plain("\n"));
        spans.extend(text);
    }
    spans
}

/// Width, height, and the pixels as ARGB.
type Pixmap = (i32, i32, Vec<u8>);

/// The smallest that is sharp at a scale of 2, or else the largest.
fn choose(pixmaps: Vec<Pixmap>, size: u32) -> Option<Pixmap> {
    let wanted = i32::try_from(size.saturating_mul(2)).unwrap_or(i32::MAX);
    let is_valid = |(width, height, pixels): &Pixmap| {
        let sides = 1..=LARGEST_SIDE;
        sides.contains(width)
            && sides.contains(height)
            && pixels.len() == (width * height * 4) as usize
    };
    let badness = |(width, height, _): &Pixmap| {
        let side = *width.max(height);
        (side < wanted, side.abs_diff(wanted))
    };
    pixmaps.into_iter().filter(is_valid).min_by_key(badness)
}

fn decode((width, height, mut pixels): Pixmap, loader: &Loader) -> Option<Picture> {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.rotate_left(1);
    }
    let (width, height) = (width.try_into().ok()?, height.try_into().ok()?);
    Some(Picture {
        pixels: loader.shrink(RgbaImage::from_raw(width, height, pixels)?),
        symbolic: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::{ObjectPath, OwnedVariant, Variant};

    fn read(values: &[(&str, Variant<'static>)]) -> Status {
        let own = |(name, value): &(&str, Variant)| {
            let value = OwnedVariant::try_from(value).unwrap();
            ((*name).to_owned(), value)
        };
        let loader = Loader {
            size: 16,
            theme: "none".into(),
        };
        parse(&values.iter().map(own).collect(), &loader)
    }

    fn pixmap(side: i32, pixel: [u8; 4]) -> Pixmap {
        (side, side, pixel.repeat((side * side) as usize))
    }

    #[test]
    fn reads_what_programs_send() {
        let status = read(&[
            ("Status", "Passive".into()),
            ("Id", "discord".into()),
            ("ItemIsMenu", false.into()),
            ("Menu", ObjectPath::try_from("/menu").unwrap().into()),
            ("IconPixmap", vec![pixmap(2, [4, 1, 2, 3])].into()),
        ]);
        assert_eq!(status.kind, Kind::Passive);
        assert_eq!((status.letter.as_str(), status.is_menu), ("D", false));
        assert_eq!(status.menu.as_deref(), Some("/menu"));
        assert_eq!(status.tooltip, plain("discord"));
        let icon = status.icon.unwrap();
        assert_eq!(icon.pixels.get_pixel(1, 1).0, [1, 2, 3, 4]);
    }

    #[test]
    fn nothing_is_required() {
        let status = read(&[("Menu", ObjectPath::try_from("/").unwrap().into())]);
        assert_eq!(status.kind, Kind::Active);
        assert_eq!((status.menu, status.icon), (None, None));
        assert_eq!((status.letter.as_str(), status.is_menu), ("?", true));
        assert!(status.tooltip.is_empty());
    }

    #[test]
    fn attention_has_an_icon_of_its_own() {
        let icons = |status: &'static str| {
            let status = read(&[
                ("Status", status.into()),
                ("IconPixmap", vec![pixmap(1, [1; 4])].into()),
                ("AttentionIconPixmap", vec![pixmap(1, [2; 4])].into()),
            ]);
            status.icon.unwrap().pixels.as_raw()[0]
        };
        assert_eq!((icons("Active"), icons("NeedsAttention")), (1, 2));
    }

    #[test]
    fn tooltips_have_a_title_and_text() {
        let show = |title: &'static str, text: &'static str| {
            let none: Vec<Pixmap> = Vec::new();
            let status = read(&[
                ("Title", "name".into()),
                ("ToolTip", ("", none, title, text).into()),
            ]);
            (status.tooltip[0].bold, markup::plain(&status.tooltip))
        };
        assert_eq!(show("", ""), (false, "name".into()));
        assert_eq!(show("a", ""), (false, "a".into()));
        assert_eq!(show("a", "<i>b</i>"), (true, "a\nb".into()));
        assert_eq!(show("", "b"), (false, "b".into()));
    }

    #[test]
    fn chooses_the_best_pixmap() {
        let best = |sides: &[i32]| {
            let all = sides.iter().map(|&side| pixmap(side, [0; 4])).collect();
            choose(all, 16).map(|(side, _, _)| side)
        };
        assert_eq!(best(&[16, 256, 48, 22]), Some(48));
        assert_eq!(best(&[16, 24, 22]), Some(24));
        assert_eq!(best(&[]), None);
        let wrong = vec![(2, 2, vec![0; 15]), (-1, -1, vec![0; 4]), (0, 0, vec![])];
        assert_eq!(choose(wrong, 16), None);
    }
}
