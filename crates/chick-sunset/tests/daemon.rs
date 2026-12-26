//! Runs the program against a fake compositor, because a headless one has no
//! gamma tables and on a real one another program may be using them.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use rustix::process::{Pid, Signal, kill_process};
use wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_manager_v1::{
    self, ZwlrGammaControlManagerV1,
};
use wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_v1::{
    self, ZwlrGammaControlV1,
};
use wayland_server::backend::{ClientData, ClientId, GlobalId};
use wayland_server::protocol::{wl_compositor, wl_output, wl_shm};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource,
};

const SIZE: usize = 256;

#[derive(Default)]
struct Screens {
    /// The last table of each controlled output. Empty until it is set.
    tables: BTreeMap<u32, Vec<u16>>,
    tables_received: usize,
    /// Whether another program has all outputs.
    taken: bool,
}

struct Compositor {
    display: Display<Screens>,
    socket: ListeningSocket,
    screens: Screens,
    directory: PathBuf,
    program: Option<Child>,
}

struct NoData;
impl ClientData for NoData {}

impl Compositor {
    fn new(test: &str) -> Self {
        let name = format!("chick-sunset-{test}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        fs::create_dir(&directory).unwrap();
        let display = Display::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Screens, wl_compositor::WlCompositor, _>(4, ());
        handle.create_global::<Screens, wl_shm::WlShm, _>(1, ());
        handle.create_global::<Screens, ZwlrGammaControlManagerV1, _>(1, ());
        Self {
            socket: ListeningSocket::bind_absolute(directory.join("wayland-test")).unwrap(),
            display,
            screens: Screens::default(),
            directory,
            program: None,
        }
    }

    fn plug_in(&self, output: u32) -> GlobalId {
        let handle = self.display.handle();
        handle.create_global::<Screens, wl_output::WlOutput, _>(4, output)
    }

    fn write_config(&self, text: &str) {
        fs::write(self.directory.join("config.toml"), text).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chick-sunset"));
        command
            .env_remove("WAYLAND_SOCKET")
            .env("XDG_RUNTIME_DIR", &self.directory)
            .env("WAYLAND_DISPLAY", "wayland-test")
            .stderr(Stdio::piped());
        command
    }

    /// Starts the program, with its local time `before` 21:00.
    fn start(&mut self, before: Duration) {
        const DAY: u64 = 24 * 60 * 60;
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let wanted = 21 * 60 * 60 + DAY - before.as_secs();
        let offset = (wanted + DAY - now.unwrap().as_secs() % DAY) % DAY;
        // In this format, places east of Greenwich have a minus.
        let zone = format!(
            "TEST-{:02}:{:02}:{:02}",
            offset / 3600,
            offset / 60 % 60,
            offset % 60
        );
        let mut command = self.command();
        command.env("TZ", zone).arg("--config");
        command.arg(self.directory.join("config.toml"));
        self.program = Some(command.spawn().unwrap());
    }

    /// Acts as a compositor until something is the case.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Screens) -> bool) {
        let start = Instant::now();
        while !done(&self.screens) {
            assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
            self.serve();
        }
    }

    fn serve_for(&mut self, duration: Duration) {
        let start = Instant::now();
        while start.elapsed() < duration {
            self.serve();
        }
    }

    fn serve(&mut self) {
        if let Some(stream) = self.socket.accept().unwrap() {
            let mut handle = self.display.handle();
            handle.insert_client(stream, Arc::new(NoData)).unwrap();
        }
        self.display.dispatch_clients(&mut self.screens).unwrap();
        self.display.flush_clients().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }

    fn set(&self, value: &str) {
        let status = self.command().args(["set", value]).status().unwrap();
        assert!(status.success());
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
        let mut text = String::new();
        let mut stderr = program.stderr.take().unwrap();
        stderr.read_to_string(&mut text).unwrap();
        (status.success(), text)
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        if let Some(program) = &mut self.program {
            let _ = program.kill();
            let _ = program.wait();
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// How much of the blue is left, from 0 to 1.
fn blue(table: &[u16]) -> f64 {
    table
        .last()
        .map_or(-1.0, |&value| f64::from(value) / 65535.0)
}

fn is_normal(table: &[u16]) -> bool {
    blue(table) == 1.0
}

/// 4000 K leaves about 65% of the blue.
fn is_night(table: &[u16]) -> bool {
    (0.62..0.68).contains(&blue(table))
}

#[test]
fn switches_on_time_and_restores_on_exit() {
    let mut compositor = Compositor::new("schedule");
    compositor.plug_in(1);
    compositor.write_config("transition = 1");
    compositor.start(Duration::from_secs(3));
    compositor.wait_until("normal colours", |s| {
        s.tables.get(&1).is_some_and(|t| is_normal(t))
    });
    compositor.wait_until("night colours", |s| is_night(&s.tables[&1]));
    // The last step looks almost the same as the one before.
    compositor.serve_for(Duration::from_millis(300));
    let received = compositor.screens.tables_received;
    // Nearly 10 steps of 100 ms, plus the first one.
    assert!((8..=13).contains(&received), "{received} tables");

    compositor.serve_for(Duration::from_millis(500));
    assert_eq!(compositor.screens.tables_received, received, "not idle");

    compositor.signal(Signal::TERM);
    assert_eq!(compositor.finish(), (true, String::new()));
    compositor.wait_until("restored colours", |s| s.tables.is_empty());
    let left = compositor.directory.join("chick");
    assert_eq!(fs::read_dir(left).unwrap().count(), 0);
}

#[test]
fn can_be_overridden_and_reloaded() {
    let mut compositor = Compositor::new("override");
    compositor.plug_in(1);
    compositor.write_config("");
    // Two hours after 21:00.
    compositor.start(Duration::from_secs(22 * 60 * 60));
    compositor.wait_until("night colours", |s| {
        s.tables.get(&1).is_some_and(|t| is_night(t))
    });

    compositor.set("off");
    compositor.wait_until("normal colours", |s| is_normal(&s.tables[&1]));
    compositor.set("2000");
    compositor.wait_until("warm colours", |s| blue(&s.tables[&1]) < 0.2);
    compositor.set("auto");
    compositor.wait_until("night colours", |s| is_night(&s.tables[&1]));

    compositor.write_config("[[profiles]]\ntime = \"12:00\"\ntemperature = 2000");
    compositor.signal(Signal::HUP);
    compositor.wait_until("the new config", |s| blue(&s.tables[&1]) < 0.2);
    let received = compositor.screens.tables_received;
    compositor.write_config("profiles = 1");
    compositor.signal(Signal::HUP);
    compositor.serve_for(Duration::from_millis(300));
    assert_eq!(compositor.screens.tables_received, received);

    let second = compositor.command().output();
    let second = String::from_utf8(second.unwrap().stderr).unwrap();
    assert!(second.contains("already running"), "{second}");
}

#[test]
fn follows_outputs() {
    let mut compositor = Compositor::new("outputs");
    compositor.write_config("");
    let first = compositor.plug_in(1);
    compositor.start(Duration::from_secs(22 * 60 * 60));
    compositor.wait_until("the first output", |s| {
        s.tables.get(&1).is_some_and(|t| is_night(t))
    });
    compositor.plug_in(2);
    compositor.wait_until("the second output", |s| {
        s.tables.get(&2).is_some_and(|t| is_night(t))
    });
    compositor.display.handle().remove_global::<Screens>(first);
    compositor.wait_until("release", |s| !s.tables.contains_key(&1));
    compositor.plug_in(1);
    compositor.wait_until("the first output again", |s| {
        s.tables.get(&1).is_some_and(|t| is_night(t))
    });
}

#[test]
fn stops_when_another_program_has_the_outputs() {
    let mut compositor = Compositor::new("taken");
    compositor.write_config("");
    compositor.screens.taken = true;
    compositor.plug_in(1);
    compositor.plug_in(2);
    compositor.start(Duration::ZERO);
    let (success, text) = compositor.finish();
    assert!(!success);
    assert!(text.contains("another night light"), "{text}");
}

// The fake compositor.

impl GlobalDispatch<ZwlrGammaControlManagerV1, ()> for Screens {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
        _: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        data.init(resource, ());
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, ()> for Screens {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } = request {
            let output = *output.data::<u32>().unwrap();
            let control = data.init(id, output);
            if state.taken || state.tables.contains_key(&output) {
                control.failed();
            } else {
                state.tables.insert(output, Vec::new());
                control.gamma_size(SIZE as u32);
            }
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, u32> for Screens {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        output: &u32,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_gamma_control_v1::Request::SetGamma { fd } = request {
            let mut bytes = Vec::new();
            File::from(fd).read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes.len(), SIZE * 3 * 2);
            let values = bytes.chunks(2).map(|b| u16::from_ne_bytes([b[0], b[1]]));
            state.tables.insert(*output, values.collect());
            state.tables_received += 1;
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, _: &ZwlrGammaControlV1, output: &u32) {
        state.tables.remove(output);
    }
}

impl GlobalDispatch<wl_output::WlOutput, u32> for Screens {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<wl_output::WlOutput>,
        number: &u32,
        data: &mut DataInit<'_, Self>,
    ) {
        let output = data.init(resource, *number);
        output.name(format!("FAKE-{number}"));
        output.mode(wl_output::Mode::Current, 1920, 1080, 60_000);
        output.scale(1);
        output.done();
    }
}

/// Things the program needs to start, but does not use.
macro_rules! ignore_requests {
    ($($interface:ty, $request:ty, $data:ty;)*) => {$(
        impl Dispatch<$interface, $data> for Screens {
            fn request(
                _: &mut Self,
                _: &Client,
                _: &$interface,
                _: $request,
                _: &$data,
                _: &DisplayHandle,
                _: &mut DataInit<'_, Self>,
            ) {
            }
        }
    )*};
}

ignore_requests! {
    wl_output::WlOutput, wl_output::Request, u32;
    wl_compositor::WlCompositor, wl_compositor::Request, ();
    wl_shm::WlShm, wl_shm::Request, ();
}

macro_rules! plain_globals {
    ($($interface:ty)*) => {$(
        impl GlobalDispatch<$interface, ()> for Screens {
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

plain_globals! { wl_compositor::WlCompositor wl_shm::WlShm }
