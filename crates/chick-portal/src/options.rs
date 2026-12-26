//! What programs ask for, as it arrives over D-Bus, and what is remembered for
//! them.

use std::collections::HashMap;

use zbus::{Structure, Variant};

/// Kinds of sources, as bits.
pub const MONITOR: u32 = 1;
pub const WINDOW: u32 = 2;

/// Ways to show the pointer, as bits.
pub const HIDDEN: u32 = 1;
pub const EMBEDDED: u32 = 2;

/// Targets of a screenshot, as bits.
pub const TARGET_SCREEN: u32 = 1;
pub const TARGET_WINDOW: u32 = 2;
pub const TARGET_AREA: u32 = 4;

/// Marks remembered data as our own. The number has to grow if its form changes.
const VENDOR: &str = "chick";
const VERSION: u32 = 1;

pub type Options<'a> = HashMap<String, Variant<'a>>;

/// Something to share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Output {
        name: String,
        /// Tells apart monitors that use the same connector at different times.
        description: String,
    },
    Window {
        identifier: String,
        app_id: String,
    },
}

/// How long a program may share the same thing again without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Persist {
    No = 0,
    /// Until the program ends.
    Running = 1,
    Always = 2,
}

/// What a program wants to share.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub types: u32,
    pub pointer: bool,
    pub persist: Persist,
    /// What the user agreed to before.
    pub restore: Option<Source>,
}

impl Selection {
    pub fn read(options: &Options) -> Result<Self, String> {
        let types = number(options, "types").unwrap_or(MONITOR);
        let cursor = number(options, "cursor_mode").unwrap_or(HIDDEN);
        if cursor != HIDDEN && cursor != EMBEDDED {
            return Err(format!("the cursor mode {cursor} is not supported"));
        }
        Ok(Self {
            types,
            pointer: cursor == EMBEDDED,
            persist: match number(options, "persist_mode") {
                Some(1) => Persist::Running,
                Some(2) => Persist::Always,
                _ => Persist::No,
            },
            restore: options.get("restore_data").and_then(Source::from_data),
        })
    }
}

impl Source {
    /// For the portal, which keeps it and hands it back.
    pub fn to_data(&self) -> Structure<'static> {
        let (kind, name, detail) = match self {
            Self::Output { name, description } => ("output", name, description),
            Self::Window { identifier, app_id } => ("window", identifier, app_id),
        };
        let data = Variant::from((kind, name.clone(), detail.clone()));
        Structure::from((VENDOR, VERSION, data))
    }

    /// `None` if it is from another portal, or not understood.
    fn from_data(data: &Variant) -> Option<Self> {
        let Variant::Structure(data) = data else {
            return None;
        };
        let [
            Variant::Str(vendor),
            Variant::U32(VERSION),
            Variant::Variant(data),
        ] = data.fields()
        else {
            return None;
        };
        let Variant::Structure(data) = &**data else {
            return None;
        };
        let [Variant::Str(kind), Variant::Str(name), Variant::Str(detail)] = data.fields() else {
            return None;
        };
        let (name, detail) = (name.as_str().to_owned(), detail.as_str().to_owned());
        match (vendor.as_str(), kind.as_str()) {
            (VENDOR, "output") => Some(Self::Output {
                name,
                description: detail,
            }),
            (VENDOR, "window") => Some(Self::Window {
                identifier: name,
                app_id: detail,
            }),
            _ => None,
        }
    }

    pub fn kind(&self) -> u32 {
        match self {
            Self::Output { .. } => MONITOR,
            Self::Window { .. } => WINDOW,
        }
    }
}

/// How to take a screenshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shot {
    /// The user already agreed.
    Everything,
    /// The user has to choose, from these targets.
    Ask(u32),
    /// The user draws a region, which is also how to agree or not.
    Area,
}

impl Shot {
    pub fn read(options: &Options) -> Result<Self, String> {
        let allowed = is_set(options, "permission_store_checked");
        let ask = is_set(options, "interactive") || !allowed;
        match number(options, "target") {
            None if ask => Ok(Self::Ask(TARGET_SCREEN | TARGET_WINDOW | TARGET_AREA)),
            Some(TARGET_SCREEN) if ask => Ok(Self::Ask(TARGET_SCREEN)),
            None | Some(TARGET_SCREEN) => Ok(Self::Everything),
            Some(TARGET_WINDOW) => Ok(Self::Ask(TARGET_WINDOW)),
            Some(TARGET_AREA) => Ok(Self::Area),
            Some(target) => Err(format!("the target {target} is not supported")),
        }
    }
}

fn number(options: &Options, name: &str) -> Option<u32> {
    match options.get(name) {
        Some(Variant::U32(value)) => Some(*value),
        _ => None,
    }
}

fn is_set(options: &Options, name: &str) -> bool {
    matches!(options.get(name), Some(Variant::Bool(true)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options<const N: usize>(values: [(&str, Variant<'static>); N]) -> Options<'static> {
        values.map(|(name, value)| (name.into(), value)).into()
    }

    #[test]
    fn shares_an_output_without_the_pointer_by_default() {
        let selection = Selection::read(&options([])).unwrap();
        let expected = Selection {
            types: MONITOR,
            pointer: false,
            persist: Persist::No,
            restore: None,
        };
        assert_eq!(selection, expected);
        assert!(Selection::read(&options([("cursor_mode", Variant::U32(4))])).is_err());
    }

    #[test]
    fn remembers_sources() {
        let output = Source::Output {
            name: "eDP-1".into(),
            description: "A panel".into(),
        };
        let window = Source::Window {
            identifier: "abc".into(),
            app_id: "kitty".into(),
        };
        for source in [output, window] {
            let selection = Selection::read(&options([
                ("types", Variant::U32(3)),
                ("cursor_mode", Variant::U32(2)),
                ("persist_mode", Variant::U32(2)),
                ("restore_data", Variant::Structure(source.to_data())),
            ]))
            .unwrap();
            assert!(selection.pointer);
            assert_eq!(selection.persist, Persist::Always);
            assert_eq!(selection.restore, Some(source));
        }
    }

    #[test]
    fn ignores_what_others_remembered() {
        let inner = || Variant::from(("output", "a", "b"));
        for data in [
            Variant::from("text"),
            Variant::from(("GNOME", 1u32, inner())),
            Variant::from(("chick", 2u32, inner())),
            Variant::from(("chick", 1u32, Variant::from(3u32))),
            Variant::from(("chick", 1u32, Variant::from(("planet", "a", "b")))),
        ] {
            let selection = Selection::read(&options([("restore_data", data)])).unwrap();
            assert_eq!(selection.restore, None);
        }
    }

    #[test]
    fn asks_before_screenshots_unless_allowed() {
        let read = |interactive, checked, target: Option<u32>| {
            let mut options = options([
                ("interactive", Variant::Bool(interactive)),
                ("permission_store_checked", Variant::Bool(checked)),
            ]);
            if let Some(target) = target {
                options.insert("target".into(), Variant::U32(target));
            }
            Shot::read(&options)
        };
        assert_eq!(Shot::read(&options([])), Ok(Shot::Ask(7)));
        assert_eq!(read(false, false, None), Ok(Shot::Ask(7)));
        assert_eq!(read(true, true, None), Ok(Shot::Ask(7)));
        assert_eq!(read(false, true, None), Ok(Shot::Everything));
        assert_eq!(read(false, true, Some(1)), Ok(Shot::Everything));
        assert_eq!(read(false, false, Some(1)), Ok(Shot::Ask(1)));
        // There is no way to know which window is meant without asking.
        assert_eq!(read(false, true, Some(2)), Ok(Shot::Ask(2)));
        assert_eq!(read(false, true, Some(4)), Ok(Shot::Area));
        assert!(read(false, true, Some(8)).is_err());
    }
}
