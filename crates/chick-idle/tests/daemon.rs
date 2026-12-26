//! Runs the program against a fake compositor and a fake logind, because the
//! real ones would lock the screen and suspend the machine. Needs `dbus-daemon`.

use std::fs;
use std::io::{PipeReader, Read, pipe};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, kill_process};
use wayland_protocols::ext::idle_notify::v1::server::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::server::ext_idle_notifier_v1::{
    self, ExtIdleNotifierV1,
};
use wayland_server::backend::{ClientData, ClientId};
use wayland_server::protocol::{wl_compositor, wl_seat, wl_shm};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource,
};
use zbus::{Connection, OwnedObjectPath, connection, interface};

const SESSION: &str = "/org/freedesktop/login1/session/_33";

/// The notifications the program asked for, with their timeouts in ms.
#[derive(Default)]
struct Seat {
    notifications: Vec<(u32, ExtIdleNotificationV1)>,
}

struct Desktop {
    display: Display<Seat>,
    socket: ListeningSocket,
    seat: Seat,
    directory: PathBuf,
    bus: Option<Child>,
    logind: Option<Connection>,
    /// The reading ends of the inhibitors handed out.
    inhibitors: Arc<Mutex<Vec<PipeReader>>>,
    program: Option<Child>,
}

struct NoData;
impl ClientData for NoData {}

struct Logind(Arc<Mutex<Vec<PipeReader>>>);

#[interface(name = "org.freedesktop.login1.Manager")]
impl Logind {
    fn get_session(&self, id: &str) -> OwnedObjectPath {
        assert_eq!(id, "auto");
        SESSION.parse().unwrap()
    }

    fn inhibit(&self, what: &str, _who: &str, _why: &str, mode: &str) -> zbus::OwnedFd {
        assert_eq!((what, mode), ("sleep", "delay"));
        let (reader, writer) = pipe().unwrap();
        self.0.lock().unwrap().push(reader);
        OwnedFd::from(writer).into()
    }
}

impl Desktop {
    fn new(test: &str) -> Self {
        let name = format!("chick-idle-{test}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        fs::create_dir(&directory).unwrap();
        let display = Display::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Seat, wl_compositor::WlCompositor, _>(4, ());
        handle.create_global::<Seat, wl_shm::WlShm, _>(1, ());
        handle.create_global::<Seat, wl_seat::WlSeat, _>(5, ());
        handle.create_global::<Seat, ExtIdleNotifierV1, _>(1, ());
        Self {
            socket: ListeningSocket::bind_absolute(directory.join("wayland-test")).unwrap(),
            display,
            seat: Seat::default(),
            directory,
            bus: None,
            logind: None,
            inhibitors: Arc::default(),
            program: None,
        }
    }

    fn bus_address(&self) -> String {
        format!("unix:path={}", self.directory.join("bus").display())
    }

    fn start_logind(&mut self) {
        let address = self.bus_address();
        let config = self.directory.join("bus.conf");
        let text = format!(
            "<busconfig><type>system</type><listen>{address}</listen>\
             <policy context=\"default\"><allow user=\"*\"/><allow own=\"*\"/>\
             <allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/></policy></busconfig>"
        );
        fs::write(&config, text).unwrap();
        let mut command = Command::new("dbus-daemon");
        command.arg("--nofork").arg("--config-file").arg(&config);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        let daemon = command
            .spawn()
            .expect("dbus-daemon is needed for this test");
        // Stored at once, so that it is stopped also if the rest fails.
        let daemon = self.bus.insert(daemon);
        let start = Instant::now();
        while !self.directory.join("bus").exists() {
            assert!(daemon.try_wait().unwrap().is_none(), "dbus-daemon ended");
            assert!(start.elapsed() < Duration::from_secs(10), "no bus");
            std::thread::sleep(Duration::from_millis(5));
        }
        let logind = Logind(self.inhibitors.clone());
        let connection = connection::Builder::address(address.as_str())
            .serve_at("/org/freedesktop/login1", logind)
            .name("org.freedesktop.login1")
            .build();
        self.logind = Some(zbus::block_on(connection).unwrap());
    }

    fn write_config(&self, text: &str) {
        fs::write(self.directory.join("config.toml"), text).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chick-idle"));
        command
            .current_dir(&self.directory)
            .args(["--config", "config.toml"])
            .env_remove("WAYLAND_SOCKET")
            .env("XDG_RUNTIME_DIR", &self.directory)
            .env("WAYLAND_DISPLAY", "wayland-test")
            .env("DBUS_SYSTEM_BUS_ADDRESS", self.bus_address())
            .stderr(Stdio::piped());
        command
    }

    fn start(&mut self) {
        self.program = Some(self.command().spawn().unwrap());
    }

    /// Acts as a compositor until something is the case.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no {what}, only {:?}",
                self.log()
            );
            self.serve();
        }
    }

    /// Long enough for the program to do something it should not.
    fn settle(&mut self) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            self.serve();
        }
    }

    fn serve(&mut self) {
        if let Some(stream) = self.socket.accept().unwrap() {
            let mut handle = self.display.handle();
            handle.insert_client(stream, Arc::new(NoData)).unwrap();
        }
        self.display.dispatch_clients(&mut self.seat).unwrap();
        self.display.flush_clients().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }

    /// What the commands wrote, one word each.
    fn log(&self) -> Vec<String> {
        let text = fs::read_to_string(self.directory.join("log")).unwrap_or_default();
        text.split_whitespace().map(Into::into).collect()
    }

    fn wait_for_log(&mut self, expected: &[&str]) {
        self.wait_until(&format!("{expected:?}"), |d| {
            d.log().len() >= expected.len()
        });
        assert_eq!(self.log(), expected);
    }

    fn touch(&self, name: &str) {
        fs::write(self.directory.join(name), "").unwrap();
    }

    fn timeouts(&self) -> Vec<u32> {
        self.seat.notifications.iter().map(|(ms, _)| *ms).collect()
    }

    fn inhibitor_count(&self) -> usize {
        self.inhibitors.lock().unwrap().len()
    }

    /// Whether the program still has the newest inhibitor.
    fn is_inhibited(&self) -> bool {
        let inhibitors = self.inhibitors.lock().unwrap();
        let Some(last) = inhibitors.last() else {
            return false;
        };
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut fds = [PollFd::new(last, PollFlags::IN)];
        poll(&mut fds, Some(&now)).unwrap();
        !fds[0].revents().contains(PollFlags::HUP)
    }

    fn emit(&self, path: &str, interface: &str, member: &str, value: Option<bool>) {
        let bus = self.logind.as_ref().unwrap();
        let interface = format!("org.freedesktop.login1.{interface}");
        let to = None::<&str>;
        let sent = match value {
            Some(value) => zbus::block_on(bus.emit_signal(to, path, interface, member, &value)),
            None => zbus::block_on(bus.emit_signal(to, path, interface, member, &())),
        };
        sent.unwrap();
    }

    fn prepare_for_sleep(&self, start: bool) {
        let path = "/org/freedesktop/login1";
        self.emit(path, "Manager", "PrepareForSleep", Some(start));
    }

    fn signal(&self, signal: Signal) {
        let id = Pid::from_child(self.program.as_ref().unwrap());
        kill_process(id, signal).unwrap();
    }

    /// Waits for the program to end by itself. Returns if it succeeded, and
    /// what it wrote.
    fn finish(&mut self) -> (bool, String) {
        let mut program = self.program.take().unwrap();
        let start = Instant::now();
        let status = loop {
            if let Some(status) = program.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > Duration::from_secs(10) {
                let _ = program.kill();
                panic!("still running");
            }
            self.serve();
        };
        // Commands that still run may have it open too, so do not wait for the
        // end of the file.
        let mut stderr = program.stderr.take().unwrap();
        rustix::io::ioctl_fionbio(&stderr, true).unwrap();
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        (status.success(), String::from_utf8(text).unwrap())
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // Ends the lockers.
        self.touch("unlock");
        for mut child in self.program.take().into_iter().chain(self.bus.take()) {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// A locker that is ready when the file `ready` appears, and unlocked when
/// `unlock` does.
const LOCKER: &str = r#"
lock = '''
echo lock >> log
until [ -e ready ]; do sleep 0.01; done
echo > /proc/self/fd/$READY_FD
until [ -e unlock ]; do sleep 0.01; done
echo unlock >> log
'''
"#;

#[test]
fn runs_commands_when_idle() {
    let mut desktop = Desktop::new("timeouts");
    // Also shows that it works without logind.
    desktop.write_config(
        "[[listeners]]\ntimeout = 5\non_timeout = 'echo dim >> log'\non_resume = 'echo undim >> log'\n\
         [[listeners]]\ntimeout = 60\non_timeout = 'echo off >> log'",
    );
    desktop.start();
    desktop.wait_until("notifications", |d| d.timeouts() == [5000, 60000]);
    let (first, second) = (
        desktop.seat.notifications[0].1.clone(),
        desktop.seat.notifications[1].1.clone(),
    );
    first.idled();
    desktop.wait_for_log(&["dim"]);
    second.idled();
    desktop.wait_for_log(&["dim", "off"]);
    first.resumed();
    second.resumed();
    desktop.wait_for_log(&["dim", "off", "undim"]);

    let other = String::from_utf8(desktop.command().output().unwrap().stderr).unwrap();
    assert!(other.contains("already running"), "{other}");

    // A mistake changes nothing.
    desktop.write_config("listeners = 1");
    desktop.signal(Signal::HUP);
    desktop.settle();
    assert_eq!(desktop.timeouts(), [5000, 60000]);

    // What was done is undone before the new config starts, and on exit.
    first.idled();
    desktop.wait_for_log(&["dim", "off", "undim", "dim"]);
    desktop.write_config("[[listeners]]\ntimeout = 7\non_resume = 'echo bye >> log'");
    desktop.signal(Signal::HUP);
    desktop.wait_until("the new config", |d| d.timeouts() == [7000]);
    desktop.wait_for_log(&["dim", "off", "undim", "dim", "undim"]);
    desktop.seat.notifications[0].1.idled();
    desktop.settle();
    desktop.signal(Signal::TERM);
    let (success, text) = desktop.finish();
    assert!(success, "{text}");
    assert!(text.contains("systemd-logind"), "{text}");
    desktop.wait_for_log(&["dim", "off", "undim", "dim", "undim", "bye"]);
}

#[test]
fn locks_before_sleep() {
    let mut desktop = Desktop::new("sleep");
    desktop.start_logind();
    desktop.write_config(&format!("{LOCKER}\nafter_sleep = 'echo awake >> log'"));
    desktop.start();
    desktop.wait_until("inhibitor", |d| d.is_inhibited());

    desktop.prepare_for_sleep(true);
    desktop.wait_for_log(&["lock"]);
    desktop.settle();
    assert!(desktop.is_inhibited(), "slept before the lock was ready");
    desktop.touch("ready");
    desktop.wait_until("release", |d| !d.is_inhibited());

    desktop.prepare_for_sleep(false);
    desktop.wait_until("new inhibitor", |d| d.inhibitor_count() == 2);
    desktop.wait_for_log(&["lock", "awake"]);
    assert!(desktop.is_inhibited());

    // Still locked, so there is nothing to wait for.
    desktop.prepare_for_sleep(true);
    desktop.wait_until("release", |d| !d.is_inhibited());
    desktop.prepare_for_sleep(false);
    desktop.wait_until("new inhibitor", |d| d.inhibitor_count() == 3);
    desktop.wait_for_log(&["lock", "awake", "awake"]);

    // The locker outlives the program.
    desktop.signal(Signal::TERM);
    assert_eq!(desktop.finish(), (true, String::new()));
    desktop.touch("unlock");
    desktop.wait_for_log(&["lock", "awake", "awake", "unlock"]);
}

#[test]
fn locks_on_request_and_only_once() {
    let mut desktop = Desktop::new("request");
    desktop.start_logind();
    desktop.write_config(&format!("{LOCKER}\non_unlock = 'touch unlock'"));
    desktop.start();
    desktop.wait_until("inhibitor", |d| d.is_inhibited());
    desktop.touch("ready");
    desktop.emit(SESSION, "Session", "Lock", None);
    desktop.wait_for_log(&["lock"]);
    desktop.emit(SESSION, "Session", "Lock", None);
    desktop.emit(
        "/org/freedesktop/login1/session/_34",
        "Session",
        "Unlock",
        None,
    );
    desktop.settle();
    assert_eq!(desktop.log(), ["lock"]);
    desktop.emit(SESSION, "Session", "Unlock", None);
    desktop.wait_for_log(&["lock", "unlock"]);
    desktop.settle();
    desktop.emit(SESSION, "Session", "Lock", None);
    desktop.wait_for_log(&["lock", "unlock", "lock", "unlock"]);
}

#[test]
fn works_with_lockers_that_go_to_the_background() {
    let mut desktop = Desktop::new("background");
    desktop.start_logind();
    // Like `swaylock -f`: the command ends when the screen is locked.
    desktop.write_config(
        "lock = '''echo lock >> log\nuntil [ -e ready ]; do sleep 0.01; done\n\
         (until [ -e unlock ]; do sleep 0.01; done) &'''",
    );
    desktop.start();
    desktop.wait_until("inhibitor", |d| d.is_inhibited());
    desktop.prepare_for_sleep(true);
    desktop.wait_for_log(&["lock"]);
    desktop.settle();
    assert!(desktop.is_inhibited());
    desktop.touch("ready");
    desktop.wait_until("release", |d| !d.is_inhibited());
    desktop.prepare_for_sleep(false);
    desktop.emit(SESSION, "Session", "Lock", None);
    desktop.settle();
    assert_eq!(desktop.log(), ["lock"]);
    desktop.touch("unlock");
    desktop.settle();
    desktop.emit(SESSION, "Session", "Lock", None);
    desktop.wait_for_log(&["lock", "lock"]);
}

#[test]
fn a_broken_locker_does_not_hold_up_sleep() {
    let mut desktop = Desktop::new("broken");
    desktop.start_logind();
    desktop.write_config("lock = 'exit 3'\nbefore_sleep = 'sleep 0.5; echo slept >> log'");
    desktop.start();
    desktop.wait_until("inhibitor", |d| d.is_inhibited());
    desktop.prepare_for_sleep(true);
    desktop.settle();
    assert!(desktop.is_inhibited(), "did not wait for the command");
    desktop.wait_until("release", |d| !d.is_inhibited());
    assert_eq!(desktop.log(), ["slept"]);
    desktop.signal(Signal::TERM);
    let (success, text) = desktop.finish();
    assert!(success);
    assert!(text.contains("`exit 3` failed: exit status: 3"), "{text}");
}

// The fake compositor.

impl Dispatch<ExtIdleNotifierV1, ()> for Seat {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ExtIdleNotifierV1,
        request: ext_idle_notifier_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        if let ext_idle_notifier_v1::Request::GetIdleNotification { id, timeout, .. } = request {
            state.notifications.push((timeout, data.init(id, ())));
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for Seat {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtIdleNotificationV1,
        _: ext_idle_notification_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }

    fn destroyed(state: &mut Self, _: ClientId, gone: &ExtIdleNotificationV1, _: &()) {
        state
            .notifications
            .retain(|(_, known)| known.id() != gone.id());
    }
}

/// Things the program needs to start, but does not use.
macro_rules! ignore_requests {
    ($($interface:ty, $request:ty;)*) => {$(
        impl Dispatch<$interface, ()> for Seat {
            fn request(
                _: &mut Self,
                _: &Client,
                _: &$interface,
                _: $request,
                _: &(),
                _: &DisplayHandle,
                _: &mut DataInit<'_, Self>,
            ) {
            }
        }
    )*};
}

ignore_requests! {
    wl_compositor::WlCompositor, wl_compositor::Request;
    wl_shm::WlShm, wl_shm::Request;
    wl_seat::WlSeat, wl_seat::Request;
}

macro_rules! plain_globals {
    ($($interface:ty)*) => {$(
        impl GlobalDispatch<$interface, ()> for Seat {
            fn bind(
                _: &mut Self,
                _: &DisplayHandle,
                _: &Client,
                resource: New<$interface>,
                _: &(),
                data: &mut DataInit<'_, Self>,
            ) {
                data.init(resource, ());
            }
        }
    )*};
}

plain_globals! { wl_compositor::WlCompositor wl_shm::WlShm wl_seat::WlSeat ExtIdleNotifierV1 }
