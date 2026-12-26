//! Runs the program against a fake compositor, so that the real clipboard is
//! left alone, and other programs can be slow or stuck on purpose.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wayland_protocols::ext::data_control::v1::server::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::{self, ExtDataControlManagerV1},
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use wayland_server::backend::{ClientData, ClientId};
use wayland_server::protocol::wl_seat;
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource,
};

const HINT: &str = "x-kde-passwordManagerHint";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x07\x80\0\0\x04\x38\xff\0\n\r\n";

/// Who has the contents of a selection.
#[derive(Clone)]
enum Owner {
    /// `chick-clip`.
    Client(ExtDataControlSourceV1),
    /// An application that sends this for each type. `None` never answers.
    Fake(BTreeMap<String, Option<Vec<u8>>>),
}

#[derive(Default)]
struct Seat {
    has_primary: bool,
    devices: Vec<ExtDataControlDeviceV1>,
    /// The clipboard and the primary selection.
    owners: [Option<Owner>; 2],
    /// Which types were asked for.
    requests: Vec<String>,
    /// Pipes of applications that never answer.
    stuck: Vec<OwnedFd>,
}

type Mimes = Mutex<Vec<String>>;

impl Seat {
    fn announce(&self, handle: &DisplayHandle, device: &ExtDataControlDeviceV1, primary: usize) {
        let owner = self.owners[primary].as_ref();
        let offer = owner.map(|owner| {
            let client = device.client().unwrap();
            let offer = client
                .create_resource::<ExtDataControlOfferV1, _, Seat>(handle, 1, owner.clone())
                .unwrap();
            device.data_offer(&offer);
            let mimes: Vec<String> = match owner {
                Owner::Client(source) => {
                    let mimes = source.data::<Mimes>().unwrap();
                    mimes.lock().unwrap().clone()
                }
                Owner::Fake(contents) => contents.keys().cloned().collect(),
            };
            for mime in mimes {
                offer.offer(mime);
            }
            offer
        });
        match primary {
            0 => device.selection(offer.as_ref()),
            _ => device.primary_selection(offer.as_ref()),
        }
    }

    fn set(&mut self, handle: &DisplayHandle, primary: usize, owner: Option<Owner>) {
        let old = std::mem::replace(&mut self.owners[primary], owner);
        if let Some(Owner::Client(source)) = old
            && source.is_alive()
        {
            source.cancelled();
        }
        for device in &self.devices {
            self.announce(handle, device, primary);
        }
    }
}

struct NoData;
impl ClientData for NoData {}

struct Desktop {
    seat: Arc<Mutex<Seat>>,
    handle: DisplayHandle,
    directory: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    watcher: Option<Child>,
}

impl Desktop {
    fn new(test: &str) -> Self {
        Self::with(test, true, true)
    }

    fn with(test: &str, has_protocol: bool, has_primary: bool) -> Self {
        let name = format!("chick-clip-{test}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        fs::create_dir(&directory).unwrap();
        let socket = ListeningSocket::bind_absolute(directory.join("wayland-test")).unwrap();
        let mut display = Display::<Seat>::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Seat, wl_seat::WlSeat, _>(1, ());
        if has_protocol {
            handle.create_global::<Seat, ExtDataControlManagerV1, _>(1, ());
        }
        let seat = Arc::new(Mutex::new(Seat {
            has_primary,
            ..Seat::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));

        let (shared, stopped) = (seat.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                if let Some(stream) = socket.accept().unwrap() {
                    let mut handle = display.handle();
                    handle.insert_client(stream, Arc::new(NoData)).unwrap();
                }
                display
                    .dispatch_clients(&mut shared.lock().unwrap())
                    .unwrap();
                display.flush_clients().unwrap();
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            seat,
            handle,
            directory,
            stop,
            thread: Some(thread),
            watcher: None,
        }
    }

    fn seat(&self) -> MutexGuard<'_, Seat> {
        self.seat.lock().unwrap()
    }

    /// Another application copies something.
    fn app_copies(&self, contents: &[(&str, Option<&[u8]>)]) {
        let contents = contents
            .iter()
            .map(|&(mime, data)| (mime.to_owned(), data.map(Vec::from)));
        let owner = Owner::Fake(contents.collect());
        self.seat().set(&self.handle, 0, Some(owner));
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chick-clip"));
        command
            .args(args)
            .env_remove("WAYLAND_SOCKET")
            .env_remove("CHICK_LOG")
            .env("XDG_RUNTIME_DIR", &self.directory)
            .env("XDG_CONFIG_HOME", &self.directory)
            .env("XDG_STATE_HOME", self.directory.join("state"))
            .env("WAYLAND_DISPLAY", "wayland-test")
            .stdin(Stdio::null());
        command
    }

    /// Runs it to the end, which must come soon.
    fn run_with(&self, args: &[&str], input: &[u8]) -> Output {
        let mut command = self.command(args);
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let input = input.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || send.send(child.wait_with_output()));
        let output = receive.recv_timeout(Duration::from_secs(20));
        output.unwrap_or_else(|_| panic!("{args:?} hangs")).unwrap()
    }

    fn succeed(&self, args: &[&str], input: &[u8]) -> Vec<u8> {
        let output = self.run_with(args, input);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {error}");
        output.stdout
    }

    fn fail(&self, args: &[&str], input: &[u8]) -> String {
        let output = self.run_with(args, input);
        assert!(!output.status.success(), "{args:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn paste(&self, args: &[&str]) -> Vec<u8> {
        self.succeed(&[&["paste"], args].concat(), b"")
    }

    fn types(&self) -> Vec<String> {
        let types = String::from_utf8(self.paste(&["-l"])).unwrap();
        types.lines().map(String::from).collect()
    }

    /// Asks the program that holds the clipboard for its contents.
    fn request(&self, mime: &str) -> File {
        let (input, output) = std::io::pipe().unwrap();
        match &self.seat().owners[0] {
            Some(Owner::Client(source)) => source.send(mime.into(), output.as_fd()),
            _ => panic!("the clipboard is not held by a client"),
        }
        File::from(OwnedFd::from(input))
    }

    fn holds_clipboard(&self) -> bool {
        let seat = self.seat();
        matches!(&seat.owners[0], Some(Owner::Client(source)) if source.is_alive())
    }

    fn wait_until(&self, what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn watch(&mut self) {
        let mut command = self.command(&["watch"]);
        self.watcher = Some(command.spawn().unwrap());
        self.wait_until("watcher", || !self.seat().devices.is_empty());
    }

    /// The history without the numbers.
    fn history(&self) -> Vec<String> {
        let list = String::from_utf8(self.succeed(&["list"], b"")).unwrap();
        let lines = list.lines().map(|line| line.split_once('\t').unwrap().1);
        lines.map(String::from).collect()
    }

    fn wait_for_history(&self, expected: &[&str]) {
        let start = Instant::now();
        loop {
            let history = self.history();
            if history == expected {
                return;
            }
            let waited = start.elapsed() > Duration::from_secs(20);
            assert!(!waited, "{history:?} instead of {expected:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        if let Some(watcher) = &mut self.watcher {
            let _ = watcher.kill();
            let _ = watcher.wait();
        }
        // The programs in the background end when the compositor does.
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

#[test]
fn copies_and_pastes_text() {
    let desktop = Desktop::new("text");
    assert!(desktop.fail(&["paste"], b"").contains("nothing is copied"));

    // It returns, although it keeps serving.
    desktop.succeed(&["copy"], "héllo\n".as_bytes());
    assert!(desktop.holds_clipboard());
    for _ in 0..2 {
        assert_eq!(desktop.paste(&[]), "héllo\n".as_bytes());
    }
    assert_eq!(desktop.paste(&["-t", "STRING"]), "héllo\n".as_bytes());
    assert_eq!(desktop.types().len(), 5);
    let error = desktop.fail(&["paste", "-t", "image"], b"");
    assert!(
        error.contains("no image is copied, only text/plain"),
        "{error}"
    );

    desktop.succeed(&["copy", "-n"], b"line\n");
    assert_eq!(desktop.paste(&[]), b"line");
    desktop.succeed(&["copy", "two", "words"], b"");
    assert_eq!(desktop.paste(&[]), b"two words");

    // Nothing to copy, as after a cancelled screenshot.
    desktop.fail(&["copy"], b"");
    assert_eq!(desktop.paste(&[]), b"two words");
    desktop.succeed(&["copy", "--clear"], b"");
    assert!(!desktop.holds_clipboard());
    desktop.fail(&["paste"], b"");
}

#[test]
fn copies_and_pastes_images() {
    let desktop = Desktop::new("image");
    // Much more than fits in a pipe.
    let mut image = PNG.to_vec();
    image.extend((0..5_000_000u32).map(|n| (n * 7 / 3) as u8));
    desktop.succeed(&["copy"], &image);
    assert_eq!(desktop.types(), ["image/png"]);
    assert!(desktop.paste(&[]) == image);
    assert!(desktop.paste(&["-t", "image"]) == image);

    desktop.succeed(&["copy", "-t", "image/x-own"], b"abc");
    assert_eq!(desktop.types(), ["image/x-own"]);
}

#[test]
fn chooses_between_types() {
    let desktop = Desktop::new("types");
    desktop.app_copies(&[
        ("text/html", Some(b"<img>")),
        ("image/bmp", Some(b"BM")),
        ("image/png", Some(PNG)),
    ]);
    assert_eq!(desktop.paste(&[]), PNG);
    assert_eq!(desktop.paste(&["-t", "text"]), b"<img>");
    assert_eq!(desktop.paste(&["-t", "image/bmp"]), b"BM");
}

#[test]
fn primary_selection_is_separate() {
    let desktop = Desktop::new("primary");
    desktop.succeed(&["copy", "clipboard"], b"");
    desktop.succeed(&["copy", "--primary", "primary"], b"");
    assert_eq!(desktop.paste(&[]), b"clipboard");
    assert_eq!(desktop.paste(&["--primary"]), b"primary");
    desktop.succeed(&["copy", "--clear", "--primary"], b"");
    desktop.fail(&["paste", "--primary"], b"");
    assert_eq!(desktop.paste(&[]), b"clipboard");
}

#[test]
fn says_what_the_compositor_lacks() {
    let desktop = Desktop::with("no-primary", true, false);
    for args in [&["copy", "-p", "x"][..], &["paste", "-p"]] {
        let error = desktop.fail(args, b"");
        assert!(error.contains("no primary selection"), "{error}");
    }
    desktop.succeed(&["copy", "x"], b"");

    let desktop = Desktop::with("no-protocol", false, true);
    for args in [&["copy", "x"][..], &["paste"], &["watch"]] {
        let error = desktop.fail(args, b"");
        assert!(error.contains("ext-data-control-v1"), "{error}");
    }
}

#[test]
fn copy_ends_when_replaced() {
    let desktop = Desktop::new("replaced");
    let mut command = desktop.command(&["copy", "--foreground", "old"]);
    let mut first = command.spawn().unwrap();
    desktop.wait_until("contents", || desktop.holds_clipboard());
    assert_eq!(desktop.paste(&[]), b"old");
    assert!(first.try_wait().unwrap().is_none());
    desktop.succeed(&["copy", "new"], b"");
    assert!(first.wait().unwrap().success());
    assert_eq!(desktop.paste(&[]), b"new");
}

#[test]
fn a_stuck_reader_holds_up_nobody() {
    let desktop = Desktop::new("stuck-reader");
    let data = vec![b'x'; 1_000_000];
    let mut command = desktop.command(&["copy", "--foreground"]);
    let mut copy = command.stdin(Stdio::piped()).spawn().unwrap();
    copy.stdin.take().unwrap().write_all(&data).unwrap();
    desktop.wait_until("contents", || desktop.holds_clipboard());

    let _stuck = desktop.request("text/plain");
    let mut slow = desktop.request("text/plain");
    // One that goes away without reading.
    drop(desktop.request("text/plain"));
    assert!(desktop.paste(&[]) == data);

    // The slow one still gets everything after something else was copied.
    desktop.succeed(&["copy", "new"], b"");
    std::thread::sleep(Duration::from_millis(100));
    let mut received = Vec::new();
    slow.read_to_end(&mut received).unwrap();
    assert!(received == data);
    // And the stuck one does not keep it alive forever.
    assert!(copy.try_wait().unwrap().is_none());
    let start = Instant::now();
    assert!(copy.wait().unwrap().success());
    assert!(start.elapsed() < Duration::from_secs(25));
}

#[test]
fn paste_gives_up_on_a_stuck_program() {
    let desktop = Desktop::new("stuck-writer");
    desktop.app_copies(&[("text/plain", None)]);
    let start = Instant::now();
    let error = desktop.fail(&["paste", "--timeout", "1"], b"");
    assert!(error.contains("sent nothing for 1 s"), "{error}");
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn records_and_picks() {
    let mut desktop = Desktop::new("history");
    desktop.app_copies(&[("text/plain", Some(b"before"))]);
    desktop.watch();
    desktop.wait_for_history(&["before"]);
    desktop.succeed(&["copy"], b"some\n  text\n");
    desktop.wait_for_history(&["some text", "before"]);
    desktop.succeed(&["copy"], PNG);
    let image = format!("[image/png, 1920x1080, {} B]", PNG.len());
    desktop.wait_for_history(&[&image, "some text", "before"]);

    let second = desktop.fail(&["watch"], b"");
    assert!(second.contains("already watching"), "{second}");

    // As with a menu, which prints one of the lines.
    let list = String::from_utf8(desktop.succeed(&["list"], b"")).unwrap();
    let lines: Vec<&str> = list.lines().collect();
    desktop.succeed(&["pick"], format!("{}\n", lines[1]).as_bytes());
    assert_eq!(desktop.paste(&[]), b"some\n  text\n");
    // It moves to the front.
    desktop.wait_for_history(&["some text", &image, "before"]);
    let id = lines[0].split('\t').next().unwrap();
    desktop.succeed(&["pick", id], b"");
    assert_eq!(desktop.types(), ["image/png"]);
    assert_eq!(desktop.paste(&[]), PNG);
    desktop.wait_for_history(&[&image, "some text", "before"]);

    // A closed menu prints nothing.
    assert_eq!(desktop.fail(&["pick"], b""), "");
    assert_eq!(desktop.fail(&["delete"], b""), "");
    assert!(desktop.fail(&["pick", "999"], b"").contains("no entry 999"));

    desktop.succeed(&["delete"], format!("{}\n", lines[2]).as_bytes());
    assert_eq!(desktop.history(), [&image, "some text"]);
    desktop.succeed(&["delete", "--all"], b"");
    assert!(desktop.history().is_empty());
}

#[test]
fn never_records_secrets() {
    let mut desktop = Desktop::new("secret");
    desktop.watch();
    desktop.app_copies(&[("text/plain", Some(b"hunter2")), (HINT, Some(b"secret"))]);
    // From a password manager that does not answer.
    desktop.app_copies(&[("text/plain", Some(b"hunter3")), (HINT, None)]);
    desktop.succeed(&["copy", "--sensitive", "hunter4"], b"");
    assert_eq!(desktop.paste(&["-t", HINT]), b"secret");
    assert_eq!(desktop.paste(&[]), b"hunter4");
    desktop.app_copies(&[("text/plain", Some(b"public"))]);
    desktop.wait_for_history(&["public"]);
    // The watcher did not even ask for them.
    assert_eq!(
        desktop.seat().requests,
        [HINT, "text/plain;charset=utf-8", "text/plain"]
    );
}

#[test]
fn a_stuck_program_does_not_stop_the_history() {
    let mut desktop = Desktop::new("stuck-history");
    desktop.watch();
    desktop.app_copies(&[("text/plain", None)]);
    desktop.wait_until("request", || !desktop.seat().stuck.is_empty());
    desktop.app_copies(&[("text/plain", Some(b"next"))]);
    desktop.wait_for_history(&["next"]);
    // It ends without having sent anything.
    desktop.seat().stuck.clear();
    desktop.app_copies(&[("text/plain", Some(b"last"))]);
    desktop.wait_for_history(&["last", "next"]);
}

#[test]
fn history_is_limited() {
    let mut desktop = Desktop::new("limits");
    let config = desktop.directory.join("chick");
    fs::create_dir(&config).unwrap();
    let text = "entries = 2\nentry_size = 1\n";
    fs::write(config.join("chick-clip.toml"), text).unwrap();
    desktop.watch();
    for text in ["one", "two", "three"] {
        desktop.app_copies(&[("text/plain", Some(text.as_bytes()))]);
        desktop.wait_until("entry", || {
            desktop.history().first().is_some_and(|t| t == text)
        });
    }
    assert_eq!(desktop.history(), ["three", "two"]);
    desktop.app_copies(&[("text/plain", Some(&[b'x'; (1 << 20) + 1]))]);
    desktop.app_copies(&[("text/plain", Some(b"four"))]);
    desktop.wait_for_history(&["four", "three"]);
}

// The fake compositor.

impl GlobalDispatch<ExtDataControlManagerV1, ()> for Seat {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ExtDataControlManagerV1>,
        _: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        data.init(resource, ());
    }
}

impl Dispatch<ExtDataControlManagerV1, ()> for Seat {
    fn request(
        seat: &mut Self,
        _: &Client,
        _: &ExtDataControlManagerV1,
        request: ext_data_control_manager_v1::Request,
        _: &(),
        handle: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        use ext_data_control_manager_v1::Request;
        match request {
            Request::CreateDataSource { id } => {
                data.init(id, Mimes::default());
            }
            Request::GetDataDevice { id, .. } => {
                let device = data.init(id, ());
                seat.announce(handle, &device, 0);
                if seat.has_primary {
                    seat.announce(handle, &device, 1);
                }
                seat.devices.push(device);
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for Seat {
    fn request(
        seat: &mut Self,
        _: &Client,
        _: &ExtDataControlDeviceV1,
        request: ext_data_control_device_v1::Request,
        _: &(),
        handle: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        use ext_data_control_device_v1::Request;
        match request {
            Request::SetSelection { source } => seat.set(handle, 0, source.map(Owner::Client)),
            Request::SetPrimarySelection { source } => {
                seat.set(handle, 1, source.map(Owner::Client));
            }
            _ => {}
        }
    }

    fn destroyed(seat: &mut Self, _: ClientId, device: &ExtDataControlDeviceV1, _: &()) {
        seat.devices.retain(|other| other != device);
    }
}

impl Dispatch<ExtDataControlSourceV1, Mimes> for Seat {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtDataControlSourceV1,
        request: ext_data_control_source_v1::Request,
        mimes: &Mimes,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let ext_data_control_source_v1::Request::Offer { mime_type } = request {
            mimes.lock().unwrap().push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlOfferV1, Owner> for Seat {
    fn request(
        seat: &mut Self,
        _: &Client,
        _: &ExtDataControlOfferV1,
        request: ext_data_control_offer_v1::Request,
        owner: &Owner,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let ext_data_control_offer_v1::Request::Receive { mime_type, fd } = request else {
            return;
        };
        seat.requests.push(mime_type.clone());
        match owner {
            Owner::Client(source) => source.send(mime_type, fd.as_fd()),
            Owner::Fake(contents) => match contents[&mime_type].clone() {
                Some(data) => {
                    std::thread::spawn(move || {
                        let _ = File::from(fd).write_all(&data);
                    });
                }
                None => seat.stuck.push(fd),
            },
        }
    }
}

impl GlobalDispatch<wl_seat::WlSeat, ()> for Seat {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<wl_seat::WlSeat>,
        _: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        data.init(resource, ());
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Seat {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_seat::WlSeat,
        _: wl_seat::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}
