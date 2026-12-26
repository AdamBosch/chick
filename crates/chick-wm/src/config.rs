//! The config file, `chick-wm.toml`.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Deserializer, de};

use crate::input::binds::{Binds, Chord, Modifier};
use crate::layout::{LayoutKind, Options};
use chick_ipc::{Action, ActionError};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// What `mod` means in the key bindings, when not nested.
    #[serde(rename = "mod")]
    pub modifier: Modifier,
    /// The same, when running in a window. The compositor around it usually
    /// takes the bindings with `super`.
    pub nested_mod: Modifier,
    pub input: Input,
    pub layout: Layout,
    pub workspaces: Workspaces,
    /// On top of the ones that are built in.
    pub binds: HashMap<Chord, Bind>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Input {
    /// Keyboard layouts, separated by commas. Empty means the system default.
    pub keyboard_layout: String,
    pub keyboard_variant: String,
    /// Such as `grp:alt_shift_toggle`.
    pub keyboard_options: String,
    /// Per second.
    pub repeat_rate: u16,
    /// In milliseconds.
    pub repeat_delay: u16,
    pub focus_follows_mouse: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Layout {
    pub default: LayoutKind,
    /// Horizontal and vertical, between windows.
    pub inner_gap: (u16, u16),
    /// Horizontal and vertical, at the edges of the screen.
    pub outer_gap: (u16, u16),
    #[serde(deserialize_with = "ratio")]
    pub master_ratio: f64,
    pub new_is_master: bool,
    #[serde(deserialize_with = "ratio")]
    pub column_width: f64,
    pub peek: u16,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Workspaces {
    #[serde(deserialize_with = "count")]
    pub count: usize,
    /// The layout of some workspaces, by their number.
    #[serde(deserialize_with = "by_number")]
    pub layouts: BTreeMap<usize, LayoutKind>,
}

/// What a key binding in the config is set to.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "String")]
pub enum Bind {
    /// `none`: removes a built-in binding.
    Remove,
    Action(Action),
}

impl TryFrom<String> for Bind {
    type Error = ActionError;

    fn try_from(text: String) -> Result<Self, ActionError> {
        match text.as_str() {
            "none" => Ok(Self::Remove),
            _ => text.parse().map(Self::Action),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            modifier: Modifier::Super,
            nested_mod: Modifier::Alt,
            input: Input::default(),
            layout: Layout::default(),
            workspaces: Workspaces::default(),
            binds: HashMap::new(),
        }
    }
}

impl Default for Input {
    fn default() -> Self {
        Self {
            keyboard_layout: String::new(),
            keyboard_variant: String::new(),
            keyboard_options: String::new(),
            repeat_rate: 50,
            repeat_delay: 300,
            focus_follows_mouse: true,
        }
    }
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            default: LayoutKind::Tile,
            inner_gap: (7, 5),
            outer_gap: (5, 3),
            master_ratio: 0.55,
            new_is_master: true,
            column_width: 0.8,
            peek: 20,
        }
    }
}

impl Default for Workspaces {
    fn default() -> Self {
        Self {
            count: 9,
            layouts: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn options(&self) -> Options {
        let pair = |(x, y): (u16, u16)| (i32::from(x), i32::from(y));
        Options {
            inner_gap: pair(self.layout.inner_gap),
            outer_gap: pair(self.layout.outer_gap),
            master_ratio: self.layout.master_ratio,
            new_is_master: self.layout.new_is_master,
            column_width: self.layout.column_width,
            peek: i32::from(self.layout.peek),
        }
    }

    /// The layout of every workspace, in order.
    pub fn workspace_layouts(&self) -> Vec<LayoutKind> {
        let layout = |number| self.workspaces.layouts.get(&number).copied();
        (1..=self.workspaces.count)
            .map(|number| layout(number).unwrap_or(self.layout.default))
            .collect()
    }

    pub fn binds(&self, nested: bool) -> Binds {
        let modifier = if nested {
            self.nested_mod
        } else {
            self.modifier
        };
        let mut binds = Binds::built_in(modifier);
        for (chord, bind) in &self.binds {
            match bind {
                Bind::Remove => binds.remove(chord),
                Bind::Action(action) => binds.set(chord, action.clone()),
            }
        }
        binds
    }
}

fn ratio<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let ratio = f64::deserialize(deserializer)?;
    if (0.05..=1.0).contains(&ratio) {
        Ok(ratio)
    } else {
        Err(de::Error::custom("expected a number from 0.05 to 1.0"))
    }
}

fn count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    match usize::deserialize(deserializer)? {
        count @ 1..=99 => Ok(count),
        _ => Err(de::Error::custom("expected a number from 1 to 99")),
    }
}

/// TOML keys are always text.
fn by_number<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<usize, LayoutKind>, D::Error> {
    let layouts = BTreeMap::<String, LayoutKind>::deserialize(deserializer)?;
    let numbered = layouts.into_iter().map(|(key, kind)| match key.parse() {
        Ok(number @ 1..=99) => Ok((number, kind)),
        _ => Err(de::Error::custom(format!(
            "expected the number of a workspace, not {key:?}"
        ))),
    });
    numbered.collect()
}

#[cfg(test)]
mod tests {
    use smithay::input::keyboard::{Keysym, ModifiersState};

    use super::*;

    #[test]
    fn example_has_the_defaults() {
        let example: Config = toml::from_str(include_str!("../example.toml")).unwrap();
        assert_eq!(example, Config::default());
    }

    #[test]
    fn workspaces_can_have_their_own_layout() {
        let text = "[layout]\ndefault = \"scroller\"\n\
                    [workspaces]\ncount = 3\nlayouts = { 2 = \"vertical-tile\" }";
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(
            config.workspace_layouts(),
            [
                LayoutKind::Scroller,
                LayoutKind::VerticalTile,
                LayoutKind::Scroller
            ]
        );
    }

    #[test]
    fn binds_replace_and_remove_built_in_ones() {
        let text = "[binds]\n\"mod+q\" = \"quit\"\n\"mod+m\" = \"none\"";
        let config: Config = toml::from_str(text).unwrap();
        let binds = config.binds(true);
        let alt = ModifiersState {
            alt: true,
            ..Default::default()
        };
        assert_eq!(binds.get(&alt, Keysym::q), Some(&Action::Quit));
        assert_eq!(binds.get(&alt, Keysym::m), None);
        assert!(binds.get(&alt, Keysym::n).is_some());
    }

    #[test]
    fn mistakes_are_reported() {
        for (text, expected) in [
            ("[layout]\ndefault = \"spiral\"", "unknown layout"),
            ("[layout]\nmaster_ratio = 1.5", "from 0.05 to 1.0"),
            ("[layout]\ninner_gap = [-1, 0]", "integer"),
            ("[workspaces]\ncount = 0", "from 1 to 99"),
            (
                "[workspaces]\nlayouts = { one = \"tile\" }",
                "number of a workspace",
            ),
            ("[binds]\n\"mod+q\" = \"fly\"", "unknown action"),
            ("[binds]\n\"mod+nokey\" = \"quit\"", "unknown key"),
            ("nested_mod = \"hyper\"", "hyper"),
        ] {
            let error = toml::from_str::<Config>(text).unwrap_err().to_string();
            assert!(error.contains(expected), "{text}: {error}");
        }
    }
}
