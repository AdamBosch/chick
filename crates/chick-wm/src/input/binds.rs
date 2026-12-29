//! Key bindings.

use std::collections::HashMap;
use std::str::FromStr;

use serde::Deserialize;
use smithay::input::keyboard::{Keysym, ModifiersState, keysyms, xkb};

use chick_ipc::Action;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modifier {
    Super,
    Alt,
    Ctrl,
    Shift,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Modifiers {
    logo: bool,
    alt: bool,
    ctrl: bool,
    shift: bool,
}

impl Modifiers {
    fn add(&mut self, modifier: Modifier) {
        match modifier {
            Modifier::Super => self.logo = true,
            Modifier::Alt => self.alt = true,
            Modifier::Ctrl => self.ctrl = true,
            Modifier::Shift => self.shift = true,
        }
    }
}

impl From<&ModifiersState> for Modifiers {
    fn from(state: &ModifiersState) -> Self {
        Self {
            logo: state.logo,
            alt: state.alt,
            ctrl: state.ctrl,
            shift: state.shift,
        }
    }
}

/// Keys pressed together, such as `mod+shift+q`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct Chord {
    /// Whether it has `mod`, which gets its meaning later.
    main: bool,
    modifiers: Modifiers,
    key: Keysym,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChordError {
    #[error("unknown modifier {0:?}, expected mod, super, alt, ctrl or shift")]
    Modifier(String),
    #[error("unknown key {0:?}, `xkbcli interactive-wayland` shows the names")]
    Key(String),
}

impl FromStr for Chord {
    type Err = ChordError;

    fn from_str(text: &str) -> Result<Self, ChordError> {
        let (before, name) = text.rsplit_once('+').unwrap_or(("", text));
        let name = name.trim();
        let mut main = false;
        let mut modifiers = Modifiers::default();
        for word in before.split('+').map(str::trim).filter(|w| !w.is_empty()) {
            match word.to_lowercase().as_str() {
                "mod" => main = true,
                "super" => modifiers.add(Modifier::Super),
                "alt" => modifiers.add(Modifier::Alt),
                "ctrl" => modifiers.add(Modifier::Ctrl),
                "shift" => modifiers.add(Modifier::Shift),
                _ => return Err(ChordError::Modifier(word.to_owned())),
            }
        }
        // The C library stops at a null character, and Rust panics on it.
        let key = match name.contains('\0') {
            true => Keysym::NoSymbol,
            false => xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE),
        };
        if key.raw() == keysyms::KEY_NoSymbol {
            return Err(ChordError::Key(name.to_owned()));
        }
        Ok(Self {
            main,
            modifiers,
            key,
        })
    }
}

impl TryFrom<String> for Chord {
    type Error = ChordError;

    fn try_from(text: String) -> Result<Self, ChordError> {
        text.parse()
    }
}

/// Always works, even if the config has no way to quit.
const QUIT: (Modifiers, Keysym) = (
    Modifiers {
        logo: false,
        alt: true,
        ctrl: true,
        shift: true,
    },
    Keysym::q,
);

const BUILT_IN: &[(&str, &str)] = &[
    ("mod+Return", "spawn kitty"),
    ("mod+d", "spawn chick-launch"),
    ("mod+q", "close"),
    ("mod+m", "quit"),
    ("mod+h", "focus left"),
    ("mod+j", "focus down"),
    ("mod+k", "focus up"),
    ("mod+l", "focus right"),
    ("mod+shift+Tab", "focus next"),
    ("mod+shift+h", "move left"),
    ("mod+shift+j", "move down"),
    ("mod+shift+k", "move up"),
    ("mod+shift+l", "move right"),
    ("mod+shift+Left", "move left"),
    ("mod+shift+Down", "move down"),
    ("mod+shift+Up", "move up"),
    ("mod+shift+Right", "move right"),
    ("mod+Left", "resize -10 0"),
    ("mod+Right", "resize 10 0"),
    ("mod+Up", "resize 0 -50"),
    ("mod+Down", "resize 0 50"),
    ("mod+shift+r", "reload"),
    ("mod+z", "toggle-scratchpad"),
    ("mod+shift+z", "move-to-scratchpad"),
    // Minimizing is the same.
    ("mod+shift+i", "move-to-scratchpad"),
    ("mod+i", "restore-from-scratchpad"),
    ("mod+v", "toggle-floating"),
    ("mod+f", "toggle-maximized"),
    ("mod+shift+f", "toggle-fullscreen"),
    ("mod+n", "layout next"),
    ("mod+Tab", "workspace last"),
    ("mod+ctrl+Left", "workspace previous"),
    ("mod+ctrl+Right", "workspace next"),
    ("mod+comma", "focus-output previous"),
    ("mod+period", "focus-output next"),
    ("mod+shift+comma", "move-to-output previous"),
    ("mod+shift+period", "move-to-output next"),
    // After `mod+Tab`, because in a window `mod` is `alt` as well.
    ("alt+Tab", "toggle-overview"),
    ("alt+z", "toggle-scratchpad"),
];

#[derive(Debug, Clone)]
pub struct Binds {
    /// What `mod` means.
    main: Modifier,
    binds: HashMap<(Modifiers, Keysym), Action>,
}

impl Binds {
    /// Only the one that always quits.
    pub fn empty(main: Modifier) -> Self {
        Self {
            main,
            binds: HashMap::new(),
        }
    }

    /// The ones that exist without a config.
    pub fn built_in(main: Modifier) -> Self {
        let mut binds = Self::empty(main);
        let numbers = (1..=9).flat_map(|number| {
            [
                (format!("mod+{number}"), format!("workspace {number}")),
                (
                    format!("mod+shift+{number}"),
                    format!("move-to-workspace {number}"),
                ),
            ]
        });
        let others = BUILT_IN
            .iter()
            .map(|&(chord, action)| (chord.to_owned(), action.to_owned()));
        for (chord, action) in others.chain(numbers) {
            // A test checks that all of them are valid.
            if let (Ok(chord), Ok(action)) = (chord.parse(), action.parse()) {
                binds.set(&chord, action);
            }
        }
        binds
    }

    /// Apart from the one that always quits.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.binds.is_empty()
    }

    fn resolve(&self, chord: &Chord) -> (Modifiers, Keysym) {
        let mut modifiers = chord.modifiers;
        if chord.main {
            modifiers.add(self.main);
        }
        (modifiers, chord.key)
    }

    pub fn set(&mut self, chord: &Chord, action: Action) {
        self.binds.insert(self.resolve(chord), action);
    }

    pub fn remove(&mut self, chord: &Chord) {
        self.binds.remove(&self.resolve(chord));
    }

    /// Whether `mod` is down, and no other modifier.
    pub fn is_main(&self, modifiers: &ModifiersState) -> bool {
        let mut main = Modifiers::default();
        main.add(self.main);
        Modifiers::from(modifiers) == main
    }

    /// Like [`Self::get`], without the one that always quits.
    pub fn get_own(&self, modifiers: &ModifiersState, key: Keysym) -> Option<&Action> {
        self.binds.get(&(Modifiers::from(modifiers), key))
    }

    /// `key` is what the key gives without modifiers.
    pub fn get(&self, modifiers: &ModifiersState, key: Keysym) -> Option<&Action> {
        let pressed = (Modifiers::from(modifiers), key);
        if pressed == QUIT {
            return Some(&Action::Quit);
        }
        self.binds.get(&pressed)
    }
}

/// The number of the virtual terminal that a key switches to. The keyboard layout
/// has these on `ctrl+alt` and the function keys.
pub fn terminal(key: Keysym) -> Option<i32> {
    let first = keysyms::KEY_XF86Switch_VT_1;
    let index = key.raw().checked_sub(first).filter(|&index| index < 12)?;
    i32::try_from(index + 1).ok()
}

/// Whether to do it again and again while the key is held.
/// Whether this is a key such as for the volume, where holding it makes sense.
pub fn is_step(key: Keysym) -> bool {
    matches!(
        key,
        Keysym::XF86_AudioRaiseVolume
            | Keysym::XF86_AudioLowerVolume
            | Keysym::XF86_MonBrightnessUp
            | Keysym::XF86_MonBrightnessDown
            | Keysym::XF86_KbdBrightnessUp
            | Keysym::XF86_KbdBrightnessDown
    )
}

pub fn repeats(action: &Action) -> bool {
    matches!(
        action,
        Action::Resize(..) | Action::Focus(_) | Action::Move(_)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> Chord {
        text.parse().unwrap()
    }

    #[test]
    fn built_in_binds_are_valid() {
        let binds = Binds::built_in(Modifier::Super);
        // None is invalid, and none replaces another.
        assert_eq!(binds.binds.len(), BUILT_IN.len() + 18);
    }

    #[test]
    fn parses_chords() {
        assert_eq!(chord("mod+shift+q"), chord("Shift + MOD + Q"));
        assert_eq!(chord("Print").modifiers, Modifiers::default());
        assert_eq!(chord("super+Return").key, Keysym::Return);
        assert_ne!(chord("super+q"), chord("mod+q"));
        assert_eq!(
            "hyper+q".parse::<Chord>(),
            Err(ChordError::Modifier("hyper".into()))
        );
        for bad in ["", "mod+", "mod+\0", "mod+nokey"] {
            assert!(bad.parse::<Chord>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn needs_exactly_the_right_modifiers() {
        let binds = Binds::built_in(Modifier::Super);
        let mut state = ModifiersState {
            logo: true,
            caps_lock: true,
            ..Default::default()
        };
        assert_eq!(binds.get(&state, Keysym::q), Some(&Action::Close));
        assert!(binds.is_main(&state));
        state.ctrl = true;
        assert!(!binds.is_main(&state));
        assert_eq!(binds.get(&state, Keysym::q), None);
    }

    #[test]
    fn some_keys_switch_the_terminal() {
        assert_eq!(terminal(Keysym::XF86_Switch_VT_1), Some(1));
        assert_eq!(terminal(Keysym::XF86_Switch_VT_12), Some(12));
        assert_eq!(terminal(Keysym::F1), None);
        assert_eq!(terminal(Keysym::q), None);
    }

    #[test]
    fn can_always_quit() {
        let mut binds = Binds::built_in(Modifier::Super);
        binds.set(&chord("ctrl+alt+shift+q"), Action::Close);
        let state = ModifiersState {
            ctrl: true,
            alt: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(binds.get(&state, Keysym::q), Some(&Action::Quit));
    }

    #[test]
    fn alt_tab_is_the_overview_whatever_mod_is() {
        for main in [Modifier::Super, Modifier::Alt] {
            let binds = Binds::built_in(main);
            let alt = ModifiersState {
                alt: true,
                ..Default::default()
            };
            assert_eq!(binds.get(&alt, Keysym::Tab), Some(&Action::ToggleOverview));
        }
    }
}
