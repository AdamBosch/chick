//! What typing does, and what is shown for it.

use chick_common::password::Password;
use chick_ui::{Key, Keysym};

/// How the password entry looks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Idle,
    /// Something was typed or deleted since the last attempt.
    Typing,
    /// Everything that was typed is deleted.
    Cleared,
    Checking,
    /// With the reason.
    Rejected(String),
}

pub struct Entry {
    password: Password,
    status: Status,
    /// Whether Enter works without a password.
    allow_empty: bool,
    pub caps_lock: bool,
    /// Counts the keys, so that each can be shown without giving away how many
    /// characters there are.
    pub strokes: u32,
    pub last_was_deletion: bool,
}

impl Entry {
    pub fn new(allow_empty: bool) -> Self {
        Self {
            password: Password::new(),
            status: Status::Idle,
            allow_empty,
            caps_lock: false,
            strokes: 0,
            last_was_deletion: false,
        }
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Handles a key. Returns the password if it should be checked now.
    ///
    /// Typing goes on during a check, for those who notice a mistake at once.
    /// But there is never more than one check at a time.
    pub fn key(&mut self, key: &Key, repeated: bool) -> Option<Password> {
        let ctrl = key.modifiers.ctrl;
        match key.keysym {
            Keysym::Return | Keysym::KP_Enter => {
                // Holding Enter must not use up all attempts.
                let empty = self.password.is_empty() && !self.allow_empty;
                if repeated || empty || self.status == Status::Checking {
                    return None;
                }
                self.status = Status::Checking;
                return Some(self.password.take());
            }
            Keysym::Escape => self.delete(true),
            Keysym::u | Keysym::U if ctrl => self.delete(true),
            Keysym::BackSpace => self.delete(ctrl),
            _ if ctrl || key.modifiers.alt || key.modifiers.logo => {}
            _ => {
                if let Some(text) = &key.text
                    && self.password.push(text)
                {
                    self.stroke(false);
                }
            }
        }
        None
    }

    fn delete(&mut self, all: bool) {
        if all {
            self.password.clear();
        } else {
            self.password.pop();
        }
        self.stroke(true);
    }

    fn stroke(&mut self, deletion: bool) {
        self.strokes = self.strokes.wrapping_add(1);
        self.last_was_deletion = deletion;
        if self.status != Status::Checking {
            self.status = if deletion && self.password.is_empty() {
                Status::Cleared
            } else {
                Status::Typing
            };
        }
    }

    /// The check has ended without success.
    pub fn rejected(&mut self, reason: String) {
        self.status = Status::Rejected(reason);
    }

    /// Forgets what was typed and left there.
    pub fn abandon(&mut self) {
        self.password.clear();
        if matches!(self.status, Status::Typing | Status::Cleared) {
            self.status = Status::Idle;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chick_ui::Modifiers;

    fn key(keysym: Keysym, text: Option<&str>) -> Key {
        Key {
            keysym,
            text: text.map(Into::into),
            modifiers: Modifiers::default(),
        }
    }

    fn with_ctrl(keysym: Keysym) -> Key {
        let mut key = key(keysym, None);
        key.modifiers.ctrl = true;
        key
    }

    fn type_text(entry: &mut Entry, text: &str) {
        for character in text.chars() {
            let key = key(Keysym::a, Some(&character.to_string()));
            assert!(entry.key(&key, false).is_none());
        }
    }

    fn enter(entry: &mut Entry) -> Option<Vec<u8>> {
        let password = entry.key(&key(Keysym::Return, None), false);
        password.map(|password| password.as_bytes().to_vec())
    }

    #[test]
    fn enter_submits_what_was_typed() {
        let mut entry = Entry::new(false);
        type_text(&mut entry, "påss");
        assert_eq!(*entry.status(), Status::Typing);
        assert_eq!(enter(&mut entry).unwrap(), "påss".as_bytes());
        assert_eq!(*entry.status(), Status::Checking);
        assert!(entry.password.is_empty());
    }

    #[test]
    fn empty_attempts_need_to_be_allowed() {
        assert_eq!(enter(&mut Entry::new(false)), None);
        assert_eq!(enter(&mut Entry::new(true)), Some(vec![]));
    }

    #[test]
    fn deletes_one_or_all() {
        let mut entry = Entry::new(false);
        type_text(&mut entry, "abc");
        entry.key(&key(Keysym::BackSpace, None), true);
        assert_eq!(entry.password.as_bytes(), b"ab");
        for clear in [
            key(Keysym::Escape, None),
            with_ctrl(Keysym::u),
            with_ctrl(Keysym::BackSpace),
        ] {
            type_text(&mut entry, "abc");
            entry.key(&clear, false);
            assert!(entry.password.is_empty());
        }
    }

    #[test]
    fn tells_when_nothing_is_left() {
        let mut entry = Entry::new(false);
        let backspace = key(Keysym::BackSpace, None);
        type_text(&mut entry, "på");
        entry.key(&backspace, false);
        assert_eq!(*entry.status(), Status::Typing);
        entry.key(&backspace, false);
        assert_eq!(*entry.status(), Status::Cleared);
        type_text(&mut entry, "a");
        assert_eq!(*entry.status(), Status::Typing);
        entry.key(&key(Keysym::Escape, None), false);
        assert_eq!(*entry.status(), Status::Cleared);
        entry.abandon();
        assert_eq!(*entry.status(), Status::Idle);

        // A check that is going on is more important.
        type_text(&mut entry, "a");
        enter(&mut entry);
        entry.key(&backspace, false);
        assert_eq!(*entry.status(), Status::Checking);
    }

    #[test]
    fn shortcuts_are_not_text() {
        let mut entry = Entry::new(false);
        for change in [
            |m: &mut Modifiers| m.ctrl = true,
            |m: &mut Modifiers| m.alt = true,
            |m: &mut Modifiers| m.logo = true,
        ] {
            let mut key = key(Keysym::a, Some("a"));
            change(&mut key.modifiers);
            entry.key(&key, false);
        }
        assert!(entry.password.is_empty());
        assert_eq!(*entry.status(), Status::Idle);
    }

    #[test]
    fn one_check_at_a_time() {
        let mut entry = Entry::new(true);
        type_text(&mut entry, "wrong");
        assert!(enter(&mut entry).is_some());
        type_text(&mut entry, "right");
        assert_eq!(*entry.status(), Status::Checking);
        assert!(enter(&mut entry).is_none());

        entry.rejected("no".into());
        assert_eq!(*entry.status(), Status::Rejected("no".into()));
        assert_eq!(enter(&mut entry).unwrap(), b"right");
    }

    #[test]
    fn holding_enter_does_not_submit() {
        let mut entry = Entry::new(true);
        type_text(&mut entry, "a");
        let enter = key(Keysym::Return, None);
        assert!(entry.key(&enter, true).is_none());
        assert!(entry.key(&enter, false).is_some());
    }

    #[test]
    fn abandoning_keeps_the_last_result() {
        let mut entry = Entry::new(false);
        type_text(&mut entry, "abc");
        entry.abandon();
        assert!(entry.password.is_empty());
        assert_eq!(*entry.status(), Status::Idle);
        entry.rejected("no".into());
        entry.abandon();
        assert_eq!(*entry.status(), Status::Rejected("no".into()));
    }
}
