//! The config file, `chick-wm.toml`.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Deserializer, de};

use crate::input::binds::{Binds, Chord, Modifier};
use crate::layout::{LayoutKind, ModeRequest, Options};
use crate::rules::{Pattern, Rule};
use chick_ipc::{Action, ActionError, DEFAULT_MODE};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// What `mod` means in the key bindings, when not nested.
    #[serde(rename = "mod")]
    pub modifier: Modifier,
    /// The same, when running in a window. The compositor around it usually
    /// takes the bindings with `super`.
    pub nested_mod: Modifier,
    /// Whether X11 programs work, if Xwayland is installed.
    pub xwayland: bool,
    /// Commands to run after logging in, so only with `--session`.
    pub autostart: Vec<String>,
    pub input: Input,
    pub layout: Layout,
    pub overview: Overview,
    pub animations: Animations,
    pub blur: Blur,
    pub workspaces: Workspaces,
    /// By connector, such as `eDP-1`.
    pub outputs: HashMap<String, Output>,
    /// On top of the ones that are built in.
    pub binds: HashMap<Chord, Bind>,
    /// These also work while the screen is locked, and can only run commands.
    #[serde(deserialize_with = "only_commands")]
    pub locked_binds: HashMap<Chord, Bind>,
    /// Other sets of key bindings, by the name that `mode` uses.
    #[serde(deserialize_with = "modes")]
    pub modes: HashMap<String, HashMap<Chord, Bind>>,
    pub scratchpads: HashMap<String, Scratchpad>,
    pub rules: Vec<Rule>,
    /// From the command line: there are no key bindings, whatever the file says.
    #[serde(skip)]
    pub kiosk: bool,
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
    pub mouse: Mouse,
    pub touchpad: Touchpad,
}

/// Mice, and everything else that moves the pointer and is not a touchpad.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Mouse {
    /// From -1 to 1.
    #[serde(deserialize_with = "speed")]
    pub speed: f64,
    pub acceleration: Acceleration,
    pub natural_scroll: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Touchpad {
    /// From -1 to 1.
    #[serde(deserialize_with = "speed")]
    pub speed: f64,
    pub acceleration: Acceleration,
    pub natural_scroll: bool,
    pub tap: bool,
    pub tap_and_drag: bool,
    /// Lifting the finger for a moment does not end a drag.
    pub drag_lock: bool,
    pub disable_while_typing: bool,
    /// How far three fingers go to change the workspace. 0 turns it off.
    pub swipe_distance: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Acceleration {
    /// Faster movements go further.
    #[default]
    Adaptive,
    Flat,
}

/// Only for real outputs. A window has its own size and scale.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Output {
    pub enabled: bool,
    /// Otherwise what the monitor likes best.
    pub mode: Option<ModeRequest>,
    /// Of the top left corner, in logical pixels. Otherwise it goes to the right of
    /// the others.
    pub position: Option<(i32, i32)>,
    #[serde(deserialize_with = "scale")]
    pub scale: f64,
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

/// All windows of an output at once.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Overview {
    /// Between windows.
    pub inner_gap: u16,
    /// At the edges of the screen.
    pub outer_gap: u16,
}

impl Default for Overview {
    fn default() -> Self {
        Self {
            inner_gap: 5,
            outer_gap: 30,
        }
    }
}

/// The wallpaper behind windows that let something through.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Blur {
    pub enabled: bool,
    /// Each one doubles how far it goes.
    #[serde(deserialize_with = "passes")]
    pub passes: u8,
    /// How far each pass goes, in pixels.
    #[serde(deserialize_with = "amount")]
    pub radius: f32,
    /// For these three, 1 changes nothing.
    #[serde(deserialize_with = "amount")]
    pub brightness: f32,
    #[serde(deserialize_with = "amount")]
    pub contrast: f32,
    #[serde(deserialize_with = "amount")]
    pub saturation: f32,
    #[serde(deserialize_with = "amount")]
    pub noise: f32,
}

impl Default for Blur {
    fn default() -> Self {
        Self {
            enabled: true,
            passes: 2,
            radius: 2.0,
            brightness: 0.9,
            contrast: 0.9,
            saturation: 1.2,
            noise: 0.02,
        }
    }
}

fn passes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    let passes = u8::deserialize(deserializer)?;
    match passes {
        1..=6 => Ok(passes),
        _ => Err(de::Error::custom("must be from 1 to 6")),
    }
}

fn amount<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
    let amount = f32::deserialize(deserializer)?;
    match amount {
        0.0..=20.0 => Ok(amount),
        _ => Err(de::Error::custom("must be from 0 to 20")),
    }
}

/// How long they take, in milliseconds. 0 turns one off.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Animations {
    pub open: u16,
    pub close: u16,
    /// Windows that move or change their size.
    #[serde(rename = "move")]
    pub slide: u16,
    /// Going to another workspace.
    pub workspace: u16,
    /// Opening and closing the overview.
    pub overview: u16,
}

impl Default for Animations {
    fn default() -> Self {
        Self {
            open: 150,
            close: 100,
            slide: 150,
            workspace: 200,
            overview: 300,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Workspaces {
    #[serde(deserialize_with = "count")]
    pub count: usize,
    /// The layout of some workspaces, by their number.
    #[serde(deserialize_with = "by_number")]
    pub layouts: BTreeMap<usize, LayoutKind>,
    /// The output that some belong to, by their number.
    #[serde(deserialize_with = "by_number")]
    pub outputs: BTreeMap<usize, String>,
    /// Whether `move-to-workspace` also goes there.
    pub follow_window: bool,
}

/// A scratchpad with a name, for one program.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scratchpad {
    /// Starts it, if it is not running.
    pub command: String,
    /// The first window of this program goes there.
    pub app_id: Option<Pattern>,
    pub size: Option<(u16, u16)>,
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
            xwayland: true,
            autostart: Vec::new(),
            input: Input::default(),
            layout: Layout::default(),
            overview: Overview::default(),
            animations: Animations::default(),
            blur: Blur::default(),
            workspaces: Workspaces::default(),
            outputs: HashMap::new(),
            binds: HashMap::new(),
            locked_binds: HashMap::new(),
            modes: HashMap::new(),
            scratchpads: HashMap::new(),
            rules: Vec::new(),
            kiosk: false,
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
            mouse: Mouse::default(),
            touchpad: Touchpad::default(),
        }
    }
}

impl Default for Touchpad {
    fn default() -> Self {
        Self {
            speed: 0.0,
            acceleration: Acceleration::Adaptive,
            natural_scroll: true,
            tap: true,
            tap_and_drag: true,
            drag_lock: true,
            disable_while_typing: true,
            swipe_distance: 100,
        }
    }
}

impl Default for Output {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: None,
            position: None,
            scale: 1.0,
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
            outputs: BTreeMap::new(),
            follow_window: false,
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

    /// The output every workspace belongs to, in order.
    pub fn workspace_homes(&self) -> Vec<Option<String>> {
        let home = |number| self.workspaces.outputs.get(&number).cloned();
        (1..=self.workspaces.count).map(home).collect()
    }

    /// All sets of key bindings, including the normal one.
    pub fn key_modes(&self, nested: bool) -> HashMap<String, Binds> {
        let modifier = if nested {
            self.nested_mod
        } else {
            self.modifier
        };
        if self.kiosk {
            return HashMap::from([(DEFAULT_MODE.to_owned(), Binds::empty(modifier))]);
        }
        let mut modes = HashMap::from([(DEFAULT_MODE.to_owned(), self.binds(modifier))]);
        for (name, own) in &self.modes {
            let mut binds = Binds::empty(modifier);
            if let Ok(chord) = "Escape".parse() {
                // Or it could be impossible to leave it.
                binds.set(&chord, Action::Mode(DEFAULT_MODE.to_owned()));
            }
            change(&mut binds, own);
            modes.insert(name.clone(), binds);
        }
        modes
    }

    /// The key bindings that always work.
    pub fn always_binds(&self, nested: bool) -> Binds {
        let modifier = if nested {
            self.nested_mod
        } else {
            self.modifier
        };
        let mut binds = Binds::empty(modifier);
        if !self.kiosk {
            change(&mut binds, &self.locked_binds);
        }
        binds
    }

    fn binds(&self, modifier: Modifier) -> Binds {
        let mut binds = Binds::built_in(modifier);
        change(&mut binds, &self.binds);
        binds
    }
}

fn change(binds: &mut Binds, changes: &HashMap<Chord, Bind>) {
    for (chord, bind) in changes {
        match bind {
            Bind::Remove => binds.remove(chord),
            Bind::Action(action) => binds.set(chord, action.clone()),
        }
    }
}

fn only_commands<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<Chord, Bind>, D::Error> {
    let binds = HashMap::<Chord, Bind>::deserialize(deserializer)?;
    let is_command = |bind: &Bind| matches!(bind, Bind::Action(Action::Spawn(_)));
    match binds.values().all(is_command) {
        true => Ok(binds),
        false => Err(de::Error::custom("only `spawn` works while locked")),
    }
}

type Modes = HashMap<String, HashMap<Chord, Bind>>;

fn modes<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Modes, D::Error> {
    let modes = Modes::deserialize(deserializer)?;
    for name in modes.keys() {
        if name == DEFAULT_MODE {
            return Err(de::Error::custom("the keys of this mode go into [binds]"));
        }
        check_name(name)?;
    }
    Ok(modes)
}

/// Actions have to be able to use it.
fn check_name<E: de::Error>(name: &str) -> Result<(), E> {
    match name.is_empty() || name.contains(char::is_whitespace) {
        true => Err(E::custom(format!("expected a single word, not {name:?}"))),
        false => Ok(()),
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

fn speed<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let speed = f64::deserialize(deserializer)?;
    if (-1.0..=1.0).contains(&speed) {
        Ok(speed)
    } else {
        Err(de::Error::custom("expected a number from -1.0 to 1.0"))
    }
}

fn scale<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let scale = f64::deserialize(deserializer)?;
    if (0.5..=4.0).contains(&scale) {
        Ok(scale)
    } else {
        Err(de::Error::custom("expected a number from 0.5 to 4.0"))
    }
}

/// TOML keys are always text.
fn by_number<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<BTreeMap<usize, T>, D::Error> {
    let values = BTreeMap::<String, T>::deserialize(deserializer)?;
    let numbered = values.into_iter().map(|(key, value)| match key.parse() {
        Ok(number @ 1..=99) => Ok((number, value)),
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
    fn outputs_have_settings() {
        let text = "[workspaces]\ncount = 2\noutputs = { 1 = \"HDMI-A-1\" }\n\
                    [outputs.HDMI-A-1]\nmode = \"1920x1080@60\"\nposition = [1920, 0]";
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.workspace_homes(), [Some("HDMI-A-1".into()), None]);
        let expected = Output {
            mode: Some("1920x1080@60".parse().unwrap()),
            position: Some((1920, 0)),
            ..Default::default()
        };
        assert_eq!(config.outputs["HDMI-A-1"], expected);
    }

    #[test]
    fn binds_replace_and_remove_built_in_ones() {
        let text = "[binds]\n\"mod+q\" = \"quit\"\n\"mod+m\" = \"none\"";
        let config: Config = toml::from_str(text).unwrap();
        let binds = &config.key_modes(true)[DEFAULT_MODE];
        let alt = ModifiersState {
            alt: true,
            ..Default::default()
        };
        assert_eq!(binds.get(&alt, Keysym::q), Some(&Action::Quit));
        assert_eq!(binds.get(&alt, Keysym::m), None);
        assert!(binds.get(&alt, Keysym::n).is_some());
    }

    /// Nobody has logged in there, so a key that starts a program would be a way in.
    #[test]
    fn a_kiosk_has_no_binds() {
        let text = "[binds]\n\"mod+x\" = \"spawn a\"\n[locked_binds]\n\"mod+y\" = \"spawn b\"\n\
                    [modes.more]\nz = \"spawn c\"";
        let config = Config {
            kiosk: true,
            ..toml::from_str(text).unwrap()
        };
        let modes = config.key_modes(false);
        assert_eq!(modes.len(), 1);
        assert!(modes[DEFAULT_MODE].is_empty());
        assert!(config.always_binds(false).is_empty());
        // Not something that a file can turn off or on.
        assert!(toml::from_str::<Config>("kiosk = true").is_err());
    }

    #[test]
    fn modes_only_have_their_own_binds() {
        let text = "[modes.resize]\nh = \"resize -10 0\"";
        let config: Config = toml::from_str(text).unwrap();
        let resize = &config.key_modes(false)["resize"];
        let none = ModifiersState::default();
        assert_eq!(resize.get(&none, Keysym::h), Some(&Action::Resize(-10, 0)));
        let back = Action::Mode(DEFAULT_MODE.into());
        assert_eq!(resize.get(&none, Keysym::Escape), Some(&back));
        let logo = ModifiersState {
            logo: true,
            ..Default::default()
        };
        assert_eq!(resize.get(&logo, Keysym::q), None);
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
            ("[outputs.A]\nmode = \"4k\"", "expected a mode"),
            ("[outputs.A]\nscale = 0", "from 0.5 to 4.0"),
            ("[input.mouse]\nspeed = 2.0", "from -1.0 to 1.0"),
            ("nested_mod = \"hyper\"", "hyper"),
            ("[locked_binds]\nq = \"close\"", "only `spawn`"),
            ("[modes.default]\nh = \"quit\"", "go into [binds]"),
            ("[modes.\"a b\"]\nh = \"quit\"", "single word"),
        ] {
            let error = toml::from_str::<Config>(text).unwrap_err().to_string();
            assert!(error.contains(expected), "{text}: {error}");
        }
    }
}
