//! The notifications and what happens to them. Knows nothing about D-Bus or
//! drawing: both change it and then look at the result.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chick_ui::Span;
use chick_ui::icon::Picture;

/// The action for a click on the notification itself.
pub const DEFAULT_ACTION: &str = "default";

/// More than this only happens when a program goes wrong.
const MOST_ACTIVE: usize = 100;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
    Low,
    #[default]
    Normal,
    Critical,
}

/// When a notification goes away by itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Timeout {
    /// The user's choice for its urgency.
    #[default]
    Default,
    Never,
    After(Duration),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Notification {
    pub app_name: String,
    pub summary: String,
    pub body: Vec<Span>,
    /// Key and label.
    pub actions: Vec<(String, String)>,
    pub urgency: Urgency,
    pub icon: Option<Arc<Picture>>,
    /// In percent.
    pub progress: Option<u8>,
    pub timeout: Timeout,
    /// Stays when an action is used.
    pub resident: bool,
    /// Is not kept in the history.
    pub transient: bool,
    /// A new notification replaces the one from the same program with the same
    /// tag.
    pub tag: Option<String>,
}

impl Notification {
    pub fn has_action(&self, key: &str) -> bool {
        self.actions.iter().any(|(known, _)| known == key)
    }
}

#[derive(Debug, Clone)]
pub struct Active {
    pub id: u32,
    /// Another allocation means other content.
    pub content: Arc<Notification>,
    deadline: Option<Instant>,
}

/// The numbers are those of the specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Expired = 1,
    Dismissed = 2,
    /// By the program that sent it.
    Closed = 3,
}

/// Something to tell the programs that sent the notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    Closed(u32, Reason),
    /// Lets the program take the focus. Comes before its action.
    Token(u32, String),
    Action(u32, String),
}

/// The parts of the config that matter here.
#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    /// For low, normal and critical urgency. `None` is never.
    pub timeouts: [Option<Duration>; 3],
    /// How many to remember.
    pub history: usize,
}

pub struct Store {
    rules: Rules,
    /// Oldest first.
    active: Vec<Active>,
    /// Oldest first.
    history: VecDeque<(u32, Arc<Notification>)>,
    last_id: u32,
    pub do_not_disturb: bool,
    signals: Vec<Signal>,
}

impl Store {
    pub fn new(rules: Rules) -> Self {
        Self {
            rules,
            active: Vec::new(),
            history: VecDeque::new(),
            last_id: 0,
            do_not_disturb: false,
            signals: Vec::new(),
        }
    }

    /// Timeouts that are already running stay as they are.
    pub fn set_rules(&mut self, rules: Rules) {
        self.rules = rules;
        self.trim_history();
    }

    /// Adds a notification, or replaces the one with the ID `replaces` unless
    /// that is 0. Returns its ID.
    pub fn notify(&mut self, content: Notification, replaces: u32, now: Instant) -> u32 {
        let same_tag = |active: &&Active| {
            content.tag.is_some()
                && active.content.tag == content.tag
                && active.content.app_name == content.app_name
        };
        let id = match replaces {
            0 => match self.active.iter().find(same_tag) {
                Some(active) => active.id,
                None => self.new_id(),
            },
            // Also if it is gone or never existed. The specification asks for
            // it, and scripts use it with numbers of their own.
            id => id,
        };
        self.show(id, Arc::new(content), now);
        id
    }

    fn show(&mut self, id: u32, content: Arc<Notification>, now: Instant) {
        let timeout = match content.timeout {
            Timeout::Default => self.rules.timeouts[content.urgency as usize],
            Timeout::Never => None,
            Timeout::After(time) => Some(time),
        };
        let new = Active {
            id,
            content,
            deadline: timeout.and_then(|timeout| now.checked_add(timeout)),
        };
        match self.active.iter_mut().find(|active| active.id == id) {
            Some(active) => *active = new,
            None => self.active.push(new),
        }
        if self.active.len() > MOST_ACTIVE {
            let oldest = self.active[0].id;
            self.close(oldest, Reason::Expired);
        }
    }

    fn new_id(&mut self) -> u32 {
        loop {
            self.last_id = self.last_id.wrapping_add(1);
            let id = self.last_id;
            let used = self.active.iter().any(|active| active.id == id)
                || self.history.iter().any(|(old, _)| *old == id);
            // 0 means "none" in the protocol.
            if id != 0 && !used {
                return id;
            }
        }
    }

    pub fn has_action(&self, id: u32, key: &str) -> bool {
        let mut active = self.active.iter();
        active.any(|active| active.id == id && active.content.has_action(key))
    }

    pub fn close(&mut self, id: u32, reason: Reason) {
        let Some(index) = self.active.iter().position(|active| active.id == id) else {
            return;
        };
        let content = self.active.remove(index).content;
        self.signals.push(Signal::Closed(id, reason));
        // What its program takes back is no longer of interest.
        if !content.transient && reason != Reason::Closed {
            self.history.retain(|(old, _)| *old != id);
            self.history.push_back((id, content));
            self.trim_history();
        }
    }

    fn trim_history(&mut self) {
        let extra = self.history.len().saturating_sub(self.rules.history);
        self.history.drain(..extra);
    }

    /// Tells the program that an action was chosen, with a token to take the
    /// focus if there is one. Returns `false` if there is no such action.
    pub fn invoke(&mut self, id: u32, key: &str, token: Option<String>) -> bool {
        let mut active = self.active.iter();
        let Some(active) = active.find(|a| a.id == id && a.content.has_action(key)) else {
            return false;
        };
        let resident = active.content.resident;
        if let Some(token) = token {
            self.signals.push(Signal::Token(id, token));
        }
        self.signals.push(Signal::Action(id, key.into()));
        if !resident {
            self.close(id, Reason::Dismissed);
        }
        true
    }

    /// Also those that are not visible.
    pub fn dismiss_all(&mut self) {
        let ids: Vec<u32> = self.active.iter().map(|active| active.id).collect();
        for id in ids {
            self.close(id, Reason::Dismissed);
        }
    }

    /// Shows the last one from the history again. Returns `false` if there is
    /// none.
    pub fn restore(&mut self, now: Instant) -> bool {
        // A program may have used the ID of an old one again.
        while let Some((id, content)) = self.history.pop_back() {
            if self.active.iter().all(|active| active.id != id) {
                self.show(id, content, now);
                return true;
            }
        }
        false
    }

    /// Newest first.
    pub fn history(&self) -> impl Iterator<Item = (u32, &Notification)> {
        (self.history.iter().rev()).map(|(id, content)| (*id, &**content))
    }

    /// Closes those whose time is over.
    pub fn expire(&mut self, now: Instant) {
        let over = |active: &&Active| active.deadline.is_some_and(|time| time <= now);
        let ids: Vec<u32> = (self.active.iter().filter(over)).map(|a| a.id).collect();
        for id in ids {
            self.close(id, Reason::Expired);
        }
    }

    /// When to call [`expire`](Self::expire).
    pub fn next_deadline(&self) -> Option<Instant> {
        self.active.iter().filter_map(|a| a.deadline).min()
    }

    /// What to show, the most important first: critical ones, then the newest.
    pub fn visible(&self) -> Vec<Active> {
        let is_critical = |active: &Active| active.content.urgency == Urgency::Critical;
        let shown = |active: &&Active| !self.do_not_disturb || is_critical(active);
        let mut visible: Vec<_> = (self.active.iter().rev()).filter(shown).cloned().collect();
        // Stable, so the rest of the order stays.
        visible.sort_by_key(|active| !is_critical(active));
        visible
    }

    /// The signals to send since the last call.
    pub fn take_signals(&mut self) -> Vec<Signal> {
        std::mem::take(&mut self.signals)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn store() -> Store {
        Store::new(Rules {
            timeouts: [Some(SECOND), Some(5 * SECOND), None],
            history: 3,
        })
    }

    fn note(summary: &str) -> Notification {
        Notification {
            app_name: "test".into(),
            summary: summary.into(),
            ..Notification::default()
        }
    }

    fn with_urgency(urgency: Urgency) -> Notification {
        Notification {
            urgency,
            ..note("x")
        }
    }

    fn visible(store: &Store) -> Vec<u32> {
        store.visible().iter().map(|active| active.id).collect()
    }

    fn history(store: &Store) -> Vec<u32> {
        store.history().map(|(id, _)| id).collect()
    }

    #[test]
    fn newest_first_but_critical_before() {
        let (mut store, now) = (store(), Instant::now());
        store.notify(note("a"), 0, now);
        store.notify(with_urgency(Urgency::Critical), 0, now);
        store.notify(note("c"), 0, now);
        assert_eq!(visible(&store), [2, 3, 1]);
    }

    #[test]
    fn replaces_by_id() {
        let (mut store, now) = (store(), Instant::now());
        store.notify(note("a"), 0, now);
        store.notify(note("b"), 0, now);
        assert_eq!(store.notify(note("c"), 1, now + SECOND), 1);
        assert_eq!(visible(&store), [2, 1]);
        assert_eq!(store.visible()[1].content.summary, "c");
        assert!(store.take_signals().is_empty());
        // The time starts again.
        store.expire(now + 5 * SECOND);
        assert_eq!(visible(&store), [1]);
    }

    #[test]
    fn unknown_ids_are_kept_and_not_given_out() {
        let (mut store, now) = (store(), Instant::now());
        assert_eq!(store.notify(note("a"), 2, now), 2);
        assert_eq!(store.notify(note("b"), 0, now), 1);
        assert_eq!(store.notify(note("c"), 0, now), 3);
        store.last_id = u32::MAX;
        assert_eq!(store.notify(note("d"), 0, now), 4);
    }

    #[test]
    fn replaces_by_tag_of_the_same_program() {
        let (mut store, now) = (store(), Instant::now());
        let volume = Notification {
            tag: Some("volume".into()),
            ..note("50%")
        };
        let other = Notification {
            app_name: "other".into(),
            ..volume.clone()
        };
        assert_eq!(store.notify(volume.clone(), 0, now), 1);
        assert_eq!(store.notify(volume, 0, now), 1);
        assert_eq!(store.notify(other, 0, now), 2);
        assert_eq!(store.notify(note("no tag"), 0, now), 3);
        assert_eq!(store.notify(note("no tag"), 0, now), 4);
    }

    #[test]
    fn timeouts_follow_urgency_and_request() {
        let (mut store, now) = (store(), Instant::now());
        store.notify(with_urgency(Urgency::Low), 0, now);
        store.notify(with_urgency(Urgency::Normal), 0, now);
        store.notify(with_urgency(Urgency::Critical), 0, now);
        for timeout in [Timeout::Never, Timeout::After(2 * SECOND)] {
            let note = Notification {
                timeout,
                ..note("x")
            };
            store.notify(note, 0, now);
        }
        assert_eq!(store.next_deadline(), Some(now + SECOND));
        store.expire(now + SECOND);
        assert_eq!(store.take_signals(), [Signal::Closed(1, Reason::Expired)]);
        store.expire(now + 2 * SECOND);
        assert_eq!(store.take_signals(), [Signal::Closed(5, Reason::Expired)]);
        store.expire(now + 1000 * SECOND);
        assert_eq!(visible(&store), [3, 4]);
        assert_eq!(store.next_deadline(), None);
    }

    #[test]
    fn huge_timeouts_do_not_panic() {
        let mut store = store();
        let forever = Notification {
            timeout: Timeout::After(Duration::MAX),
            ..note("x")
        };
        store.notify(forever, 0, Instant::now());
        assert_eq!(store.next_deadline(), None);
    }

    #[test]
    fn actions_close_unless_resident() {
        let (mut store, now) = (store(), Instant::now());
        let actions = vec![(DEFAULT_ACTION.into(), "Open".into())];
        let open = Notification {
            actions,
            ..note("x")
        };
        let resident = Notification {
            resident: true,
            ..open.clone()
        };
        store.notify(open, 0, now);
        store.notify(note("y"), 0, now);
        store.notify(resident, 0, now);
        assert!(store.invoke(1, DEFAULT_ACTION, Some("abc".into())));
        let action = |id| Signal::Action(id, DEFAULT_ACTION.into());
        let expected = [
            Signal::Token(1, "abc".into()),
            action(1),
            Signal::Closed(1, Reason::Dismissed),
        ];
        assert_eq!(store.take_signals(), expected);
        assert!(!store.invoke(2, DEFAULT_ACTION, Some("abc".into())));
        assert!(store.take_signals().is_empty());
        assert!(store.invoke(3, DEFAULT_ACTION, None));
        assert_eq!(store.take_signals(), [action(3)]);
        assert_eq!(visible(&store), [3, 2]);
        assert!(!store.invoke(3, "nope", None));
        assert!(!store.invoke(9, DEFAULT_ACTION, None));
    }

    #[test]
    fn history_remembers_what_was_seen() {
        let (mut store, now) = (store(), Instant::now());
        for _ in 0..5 {
            store.notify(note("x"), 0, now);
        }
        let transient = Notification {
            transient: true,
            ..note("x")
        };
        store.notify(transient, 0, now);
        store.close(5, Reason::Closed);
        store.dismiss_all();
        assert_eq!(history(&store), [4, 3, 2]);

        assert!(store.restore(now));
        assert_eq!((visible(&store), history(&store)), (vec![4], vec![3, 2]));
        // Its ID was used again.
        store.notify(note("new"), 3, now);
        assert!(store.restore(now));
        assert_eq!(visible(&store), [2, 3, 4]);
        assert!(!store.restore(now));

        store.dismiss_all();
        let rules = Rules {
            history: 0,
            ..store.rules.clone()
        };
        store.set_rules(rules);
        assert!(history(&store).is_empty());
    }

    #[test]
    fn do_not_disturb_hides_all_but_critical() {
        let (mut store, now) = (store(), Instant::now());
        store.do_not_disturb = true;
        store.notify(note("a"), 0, now);
        store.notify(with_urgency(Urgency::Critical), 0, now);
        assert_eq!(visible(&store), [2]);
        store.do_not_disturb = false;
        assert_eq!(visible(&store), [2, 1]);
        // The time also runs while hidden.
        store.do_not_disturb = true;
        store.expire(now + 5 * SECOND);
        assert_eq!(history(&store), [1]);
    }

    #[test]
    fn a_flood_is_limited() {
        let (mut store, now) = (store(), Instant::now());
        for _ in 0..MOST_ACTIVE + 5 {
            store.notify(with_urgency(Urgency::Critical), 0, now);
        }
        assert_eq!(store.active.len(), MOST_ACTIVE);
        assert_eq!(store.active[0].id, 6);
    }
}
