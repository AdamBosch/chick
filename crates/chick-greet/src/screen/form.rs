//! What typing and clicking does, without anything about drawing.

use chick_common::password::Password;
use chick_greet::message::Login;
use chick_greet::sessions::Session;
use chick_ui::{Key, Keysym};

/// Longer than any real name, in bytes.
const LONGEST_USER: usize = 100;

/// What can have the focus, in the order of Tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    User,
    Password,
    Session,
    Reboot,
    PowerOff,
}

const FIELDS: [Field; 5] = [
    Field::User,
    Field::Password,
    Field::Session,
    Field::Reboot,
    Field::PowerOff,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Idle,
    /// The daemon has something to do, and this is what.
    Busy(&'static str),
    /// Something went wrong.
    Problem(String),
}

/// What to ask of the daemon.
pub enum Request {
    Login(Login),
    PowerOff,
    Reboot,
}

pub struct Form {
    pub user: String,
    password: Password,
    sessions: Vec<Session>,
    /// An index in `sessions`.
    chosen: usize,
    pub focus: Field,
    pub status: Status,
    pub caps_lock: bool,
    /// Position in the list of keyboard layouts, from 0.
    pub layout: u32,
    /// Counts the keys, to notice when there are no more.
    pub strokes: u32,
}

impl Form {
    pub fn new(sessions: Vec<Session>) -> Self {
        Self {
            user: String::new(),
            password: Password::new(),
            status: match sessions[..] {
                [] => Status::Problem("No desktop is installed".into()),
                _ => Status::Idle,
            },
            sessions,
            chosen: 0,
            focus: Field::User,
            caps_lock: false,
            layout: 0,
            strokes: 0,
        }
    }

    /// Fills in what is known from the last login.
    pub fn welcome(&mut self, user: String, session: &str, notice: String) {
        self.user = user;
        if !self.user.is_empty() {
            self.focus = Field::Password;
        }
        let last = self.sessions.iter().position(|s| s.id == session);
        self.chosen = last.unwrap_or(0);
        if !notice.is_empty() {
            self.status = Status::Problem(notice);
        }
    }

    /// The name of the chosen session.
    pub fn session(&self) -> Option<&str> {
        Some(&self.sessions.get(self.chosen)?.name)
    }

    pub fn password_length(&self) -> usize {
        // It only gets whole characters.
        str::from_utf8(self.password.as_bytes()).map_or(0, |text| text.chars().count())
    }

    /// The daemon did not agree.
    pub fn refused(&mut self, reason: String) {
        self.status = Status::Problem(reason);
        self.password.clear();
        if self.focus == Field::Session {
            self.focus = Field::Password;
        }
    }

    /// Forgets a password that was typed and left there.
    pub fn abandon(&mut self) {
        self.password.clear();
    }

    pub fn key(&mut self, key: &Key, repeated: bool) -> Option<Request> {
        self.strokes = self.strokes.wrapping_add(1);
        let modifiers = &key.modifiers;
        match key.keysym {
            Keysym::Tab if !modifiers.shift => self.move_focus(1),
            Keysym::Tab | Keysym::ISO_Left_Tab => self.move_focus(FIELDS.len() - 1),
            // Holding it must not use up all attempts.
            Keysym::Return | Keysym::KP_Enter if !repeated => return self.confirm(),
            Keysym::space if self.is_button() && !repeated => return self.confirm(),
            Keysym::Left | Keysym::Right if self.is_button() => {
                self.focus = match self.focus {
                    Field::Reboot => Field::PowerOff,
                    _ => Field::Reboot,
                };
            }
            // The password must not change while it is being checked.
            _ if self.is_busy() => {}
            Keysym::Up => self.choose(false),
            Keysym::Down => self.choose(true),
            Keysym::Left if self.focus == Field::Session => self.choose(false),
            Keysym::Right | Keysym::space if self.focus == Field::Session => self.choose(true),
            Keysym::Escape => {
                self.password.clear();
                self.focus = Field::Password;
            }
            Keysym::BackSpace => self.delete(modifiers.ctrl),
            Keysym::u | Keysym::U if modifiers.ctrl => self.delete(true),
            _ if modifiers.ctrl || modifiers.alt || modifiers.logo => {}
            _ => {
                if let Some(text) = &key.text {
                    self.insert(text);
                }
            }
        }
        None
    }

    /// A click on a field, or on a button.
    pub fn click(&mut self, field: Field) -> Option<Request> {
        self.focus = field;
        if self.is_button() {
            return self.confirm();
        }
        None
    }

    /// The next session, or the one before.
    pub fn choose(&mut self, forward: bool) {
        let count = self.sessions.len();
        if count > 0 && !self.is_busy() {
            let step = if forward { 1 } else { count - 1 };
            self.chosen = (self.chosen + step) % count;
        }
    }

    fn is_button(&self) -> bool {
        matches!(self.focus, Field::Reboot | Field::PowerOff)
    }

    fn is_busy(&self) -> bool {
        matches!(self.status, Status::Busy(_))
    }

    fn move_focus(&mut self, step: usize) {
        let index = FIELDS.iter().position(|&field| field == self.focus);
        self.focus = FIELDS[(index.unwrap_or(0) + step) % FIELDS.len()];
    }

    fn insert(&mut self, text: &str) {
        match self.focus {
            Field::User if self.user.len() + text.len() <= LONGEST_USER => {
                self.user.push_str(text);
            }
            Field::Password => {
                self.password.push(text);
            }
            _ => return,
        }
        self.forget_problem();
    }

    fn delete(&mut self, all: bool) {
        match (self.focus, all) {
            (Field::User, false) => {
                self.user.pop();
            }
            (Field::User, true) => self.user.clear(),
            (Field::Password, false) => self.password.pop(),
            (Field::Password, true) => self.password.clear(),
            _ => return,
        }
        self.forget_problem();
    }

    fn forget_problem(&mut self) {
        if !self.sessions.is_empty() {
            self.status = Status::Idle;
        }
    }

    /// Enter, or a click on a button.
    fn confirm(&mut self) -> Option<Request> {
        match self.focus {
            // Also while a password is being checked, in case that never ends.
            Field::PowerOff => {
                self.status = Status::Busy("Shutting down…");
                return Some(Request::PowerOff);
            }
            Field::Reboot => {
                self.status = Status::Busy("Restarting…");
                return Some(Request::Reboot);
            }
            _ if self.is_busy() => return None,
            _ => {}
        }
        if self.user.is_empty() {
            self.focus = Field::User;
            return None;
        }
        if self.password.is_empty() || self.focus == Field::User {
            // An empty one would use up an attempt.
            self.focus = Field::Password;
            return None;
        }
        let session = self.sessions.get(self.chosen)?.id.clone();
        self.status = Status::Busy("Checking…");
        Some(Request::Login(Login {
            user: self.user.clone(),
            password: self.password.take(),
            session,
        }))
    }
}

/// The name of the person who uses this computer, if there is only one. `accounts` is
/// `/etc/passwd`.
pub fn only_person(accounts: &str) -> Option<String> {
    let mut people = accounts.lines().filter_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, id, _, _, _, shell] = fields[..] else {
            return None;
        };
        let is_person = (1000..60000).contains(&id.parse::<u32>().ok()?);
        let logs_in = !shell.ends_with("/nologin") && !shell.ends_with("/false");
        (is_person && logs_in).then_some(name)
    });
    let person = people.next()?;
    people.next().is_none().then(|| person.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chick_ui::Modifiers;

    fn form(user: &str) -> Form {
        let session = |id: &str| Session {
            id: id.into(),
            name: id.to_uppercase(),
        };
        let mut form = Form::new(["chick", "mango", "x"].map(session).into());
        form.welcome(user.into(), "mango", String::new());
        form
    }

    fn key(keysym: Keysym) -> Key {
        Key {
            keysym,
            text: None,
            modifiers: Modifiers::default(),
        }
    }

    fn press(form: &mut Form, keysym: Keysym) -> Option<Request> {
        form.key(&key(keysym), false)
    }

    fn type_text(form: &mut Form, text: &str) {
        for character in text.chars() {
            let key = Key {
                text: Some(character.into()),
                ..key(Keysym::a)
            };
            assert!(form.key(&key, false).is_none());
        }
    }

    fn login(request: Option<Request>) -> Option<(String, Vec<u8>, String)> {
        match request? {
            Request::Login(login) => {
                let password = login.password.as_bytes().to_vec();
                Some((login.user, password, login.session))
            }
            _ => None,
        }
    }

    #[test]
    fn logs_in_again_with_only_the_password() {
        let mut form = form("anna");
        assert_eq!(form.session(), Some("MANGO"));
        type_text(&mut form, "påss");
        assert_eq!(form.password_length(), 4);
        let login = login(press(&mut form, Keysym::Return)).unwrap();
        assert_eq!(login, ("anna".into(), "påss".into(), "mango".into()));
        assert_eq!(form.status, Status::Busy("Checking…"));
        assert_eq!(form.password_length(), 0);
    }

    #[test]
    fn asks_for_the_name_first() {
        let mut form = form("");
        assert_eq!(form.focus, Field::User);
        assert!(press(&mut form, Keysym::Return).is_none());
        assert_eq!(form.focus, Field::User);
        type_text(&mut form, "bob");
        assert!(press(&mut form, Keysym::Return).is_none());
        assert_eq!(form.focus, Field::Password);
        // An empty password is no attempt.
        assert!(press(&mut form, Keysym::Return).is_none());
        type_text(&mut form, "x");
        assert_eq!(login(press(&mut form, Keysym::Return)).unwrap().0, "bob");
    }

    #[test]
    fn chooses_sessions_from_anywhere() {
        let mut form = form("anna");
        press(&mut form, Keysym::Down);
        assert_eq!(form.session(), Some("X"));
        press(&mut form, Keysym::Down);
        assert_eq!(form.session(), Some("CHICK"));
        press(&mut form, Keysym::Up);
        assert_eq!(form.session(), Some("X"));
        press(&mut form, Keysym::Tab);
        assert_eq!(form.focus, Field::Session);
        press(&mut form, Keysym::Left);
        assert_eq!(form.session(), Some("MANGO"));
        // Enter then goes on with the password.
        assert!(press(&mut form, Keysym::Return).is_none());
        assert_eq!(form.focus, Field::Password);
    }

    #[test]
    fn nothing_changes_during_a_check() {
        let mut form = form("anna");
        type_text(&mut form, "a");
        assert!(press(&mut form, Keysym::Return).is_some());
        type_text(&mut form, "b");
        press(&mut form, Keysym::Down);
        assert!(press(&mut form, Keysym::Return).is_none());
        assert_eq!((form.password_length(), form.session()), (0, Some("MANGO")));
        // But one can still give up.
        form.focus = Field::PowerOff;
        let request = press(&mut form, Keysym::Return);
        assert!(matches!(request, Some(Request::PowerOff)));
    }

    #[test]
    fn a_wrong_password_can_be_typed_again() {
        let mut form = form("anna");
        type_text(&mut form, "a");
        press(&mut form, Keysym::Return);
        form.refused("Wrong password".into());
        assert_eq!(form.status, Status::Problem("Wrong password".into()));
        assert_eq!(form.focus, Field::Password);
        type_text(&mut form, "b");
        assert_eq!(form.status, Status::Idle);
        assert!(press(&mut form, Keysym::Return).is_some());
    }

    #[test]
    fn holding_enter_does_nothing() {
        let mut form = form("anna");
        type_text(&mut form, "a");
        assert!(form.key(&key(Keysym::Return), true).is_none());
        form.focus = Field::PowerOff;
        assert!(form.key(&key(Keysym::Return), true).is_none());
        assert!(form.key(&key(Keysym::space), true).is_none());
    }

    #[test]
    fn deletes_and_clears() {
        let mut form = form("anna");
        type_text(&mut form, "abc");
        press(&mut form, Keysym::BackSpace);
        assert_eq!(form.password_length(), 2);
        press(&mut form, Keysym::Escape);
        assert_eq!(form.password_length(), 0);
        form.focus = Field::User;
        press(&mut form, Keysym::BackSpace);
        assert_eq!(form.user, "ann");
        let mut all = key(Keysym::u);
        all.modifiers.ctrl = true;
        form.key(&all, false);
        assert_eq!(form.user, "");
    }

    #[test]
    fn buttons_work_with_keys_and_clicks() {
        let mut form = form("anna");
        for _ in 0..3 {
            press(&mut form, Keysym::ISO_Left_Tab);
        }
        assert_eq!(form.focus, Field::Reboot);
        let request = press(&mut form, Keysym::space);
        assert!(matches!(request, Some(Request::Reboot)));
        form.refused("no".into());
        press(&mut form, Keysym::Right);
        assert_eq!(form.focus, Field::PowerOff);
        press(&mut form, Keysym::Left);
        assert_eq!(form.focus, Field::Reboot);
        let request = form.click(Field::PowerOff);
        assert!(matches!(request, Some(Request::PowerOff)));
        assert!(form.click(Field::User).is_none());
    }

    #[test]
    fn without_sessions_it_says_so() {
        let mut form = Form::new(Vec::new());
        form.welcome("anna".into(), "mango", String::new());
        let problem = Status::Problem("No desktop is installed".into());
        assert_eq!(form.status, problem);
        type_text(&mut form, "a");
        press(&mut form, Keysym::Down);
        assert!(press(&mut form, Keysym::Return).is_none());
        assert_eq!(form.status, problem);
    }

    #[test]
    fn finds_the_only_person() {
        let root = "root:x:0:0::/root:/bin/bash\nhttp:x:33:33::/:/usr/bin/nologin\n";
        let anna = "anna:x:1000:1000::/home/anna:/usr/bin/fish\n";
        let bob = "bob:x:1001:1001::/home/bob:/bin/bash\n";
        let robot = "robot:x:1002:1002::/:/usr/bin/nologin\n";
        let person = |parts: &[&str]| only_person(&parts.concat());
        assert_eq!(person(&[root, anna, robot]), Some("anna".into()));
        assert_eq!(person(&[root, anna, bob]), None);
        assert_eq!(person(&[root]), None);
        assert_eq!(person(&["broken\n::::::\n"]), None);
    }
}
