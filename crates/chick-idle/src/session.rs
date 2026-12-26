//! Decides when to lock and when the machine may sleep. Does neither itself.

/// Something that happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The user, or a program, asked to lock.
    Lock,
    /// The machine wants to sleep, and waits for us.
    Sleep,
    /// The machine woke up, or did not sleep after all.
    Wake,
    /// The `before_sleep` command of this sleep ended.
    HookEnded(u32),
    Locker(u32, LockerEvent),
}

/// What a locker did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockerEvent {
    /// It wrote to its ready file descriptor.
    Ready,
    /// The command ended, successfully or not.
    Exited(bool),
    /// No process has the ready file descriptor any more.
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Start a locker, and report what it does with this number.
    StartLocker(u32),
    /// Run `before_sleep`, and report its end with this number.
    BeforeSleep(u32),
    AfterSleep,
    /// Let the machine sleep.
    Release,
}

#[derive(Debug, Default)]
pub struct Session {
    /// Used to number lockers and sleeps, so that late events of old ones are
    /// recognised.
    count: u32,
    locker: Option<Locker>,
    sleep: Option<Sleep>,
}

#[derive(Debug)]
struct Locker {
    id: u32,
    ready: Option<Ready>,
    /// The command has not ended.
    alive: bool,
    /// Some process has the ready file descriptor.
    open: bool,
}

#[derive(Debug, PartialEq)]
enum Ready {
    /// It wrote to the file descriptor. It runs as long as its command.
    Told,
    /// The command ended with success, like `swaylock -f`, which leaves the
    /// real locker behind. That one still has the file descriptor.
    Exited,
}

impl Locker {
    fn is_running(&self) -> bool {
        self.alive || (self.open && self.ready == Some(Ready::Exited))
    }

    fn is_starting(&self) -> bool {
        self.alive && self.ready.is_none()
    }
}

#[derive(Debug)]
struct Sleep {
    id: u32,
    hook_running: bool,
    /// The locker was already there when the sleep began.
    old_locker: bool,
    released: bool,
}

impl Session {
    /// Whether the machine is about to sleep, but may not yet.
    pub fn holds_sleep(&self) -> bool {
        self.sleep.as_ref().is_some_and(|sleep| !sleep.released)
    }

    pub fn handle(&mut self, event: Event) -> Vec<Action> {
        let mut actions = Vec::new();
        match event {
            Event::Lock => self.lock(&mut actions),
            Event::Sleep => {
                let id = self.next_id();
                self.sleep = Some(Sleep {
                    id,
                    hook_running: true,
                    old_locker: self.locker.is_some(),
                    released: false,
                });
                self.lock(&mut actions);
                actions.push(Action::BeforeSleep(id));
            }
            Event::Wake => {
                self.sleep = None;
                actions.extend([Action::Release, Action::AfterSleep]);
            }
            Event::HookEnded(id) => {
                if let Some(sleep) = self.sleep.as_mut().filter(|sleep| sleep.id == id) {
                    sleep.hook_running = false;
                }
            }
            Event::Locker(id, event) => self.locker_did(id, event, &mut actions),
        }

        let starting = self.locker.as_ref().is_some_and(Locker::is_starting);
        if let Some(sleep) = &mut self.sleep
            && !(sleep.released || sleep.hook_running || starting)
        {
            sleep.released = true;
            actions.push(Action::Release);
        }
        actions
    }

    fn next_id(&mut self) -> u32 {
        self.count = self.count.wrapping_add(1);
        self.count
    }

    /// Does nothing if a locker is running.
    fn lock(&mut self, actions: &mut Vec<Action>) {
        if self.locker.is_none() {
            let id = self.next_id();
            self.locker = Some(Locker {
                id,
                ready: None,
                alive: true,
                open: true,
            });
            actions.push(Action::StartLocker(id));
        }
    }

    fn locker_did(&mut self, id: u32, event: LockerEvent, actions: &mut Vec<Action>) {
        let Some(locker) = self.locker.as_mut().filter(|locker| locker.id == id) else {
            return;
        };
        match event {
            LockerEvent::Ready => locker.ready = Some(Ready::Told),
            LockerEvent::Exited(success) => {
                locker.alive = false;
                if success && locker.ready.is_none() {
                    locker.ready = Some(Ready::Exited);
                }
            }
            LockerEvent::Closed => locker.open = false,
        }
        if locker.is_running() {
            return;
        }
        self.locker = None;
        // It was unlocked just when the machine went to sleep. Only once, or a
        // locker that ends at once would be started forever.
        if let Some(sleep) = &mut self.sleep
            && std::mem::take(&mut sleep.old_locker)
        {
            self.lock(actions);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Action::*;
    use super::LockerEvent::*;
    use super::*;

    /// Handles all events, and returns the actions of the last one.
    fn after(session: &mut Session, events: &[Event]) -> Vec<Action> {
        let mut actions = Vec::new();
        for &event in events {
            actions = session.handle(event);
        }
        actions
    }

    #[test]
    fn sleep_waits_for_the_locker_and_the_command() {
        for order in [[0, 1], [1, 0]] {
            let mut session = Session::default();
            let actions = session.handle(Event::Sleep);
            assert_eq!(actions, [StartLocker(2), BeforeSleep(1)]);
            let events = [Event::HookEnded(1), Event::Locker(2, Ready)];
            assert_eq!(session.handle(events[order[0]]), []);
            assert!(session.holds_sleep());
            assert_eq!(session.handle(events[order[1]]), [Release]);
            assert!(!session.holds_sleep());
            assert_eq!(session.handle(Event::Wake), [Release, AfterSleep]);
        }
    }

    #[test]
    fn a_failed_locker_does_not_hold_sleep() {
        let mut session = Session::default();
        let start = [Event::Sleep, Event::HookEnded(1)];
        assert_eq!(after(&mut session, &start), []);
        let failed = Event::Locker(2, Exited(false));
        assert_eq!(session.handle(failed), [Release]);
        // Later ones may work.
        assert_eq!(session.handle(Event::Lock), [StartLocker(3)]);
    }

    #[test]
    fn never_starts_a_second_locker() {
        let mut session = Session::default();
        assert_eq!(session.handle(Event::Lock), [StartLocker(1)]);
        assert_eq!(session.handle(Event::Lock), []);
        session.handle(Event::Locker(1, Ready));
        assert_eq!(session.handle(Event::Lock), []);
        assert_eq!(session.handle(Event::Sleep), [BeforeSleep(2)]);
        assert_eq!(session.handle(Event::HookEnded(2)), [Release]);
        session.handle(Event::Wake);
        session.handle(Event::Locker(1, Exited(true)));
        assert_eq!(session.handle(Event::Lock), [StartLocker(3)]);
        // Something it left behind had the file descriptor of the first one.
        assert_eq!(session.handle(Event::Locker(1, Closed)), []);
        assert_eq!(session.handle(Event::Lock), []);
    }

    #[test]
    fn follows_a_locker_that_goes_to_the_background() {
        let mut session = Session::default();
        let start = [Event::Sleep, Event::HookEnded(1)];
        after(&mut session, &start);
        let exited = Event::Locker(2, Exited(true));
        assert_eq!(session.handle(exited), [Release]);
        let locked = [Event::Wake, Event::Lock];
        assert_eq!(after(&mut session, &locked), []);
        let unlocked = [Event::Locker(2, Closed), Event::Lock];
        assert_eq!(after(&mut session, &unlocked), [StartLocker(3)]);
    }

    #[test]
    fn locks_again_if_unlocked_while_going_to_sleep() {
        let mut session = Session::default();
        let start = [Event::Lock, Event::Locker(1, Ready), Event::Sleep];
        assert_eq!(after(&mut session, &start), [BeforeSleep(2)]);
        let exited = Event::Locker(1, Exited(true));
        assert_eq!(session.handle(exited), [StartLocker(3)]);
        assert_eq!(session.handle(Event::HookEnded(2)), []);
        // But not forever.
        let useless = [Event::Locker(3, Closed), Event::Locker(3, Exited(true))];
        assert_eq!(after(&mut session, &useless), [Release]);
    }

    #[test]
    fn ignores_the_command_of_an_earlier_sleep() {
        let mut session = Session::default();
        let start = [Event::Sleep, Event::Locker(2, Ready), Event::Wake];
        after(&mut session, &start);
        assert_eq!(session.handle(Event::Sleep), [BeforeSleep(3)]);
        assert_eq!(session.handle(Event::HookEnded(1)), []);
        assert_eq!(session.handle(Event::HookEnded(3)), [Release]);
    }
}
