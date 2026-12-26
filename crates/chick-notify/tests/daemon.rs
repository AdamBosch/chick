//! Runs the program against a fake compositor, which can click, on a D-Bus of
//! its own, so that the real notification daemon is left alone. Needs
//! `dbus-daemon`.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use wayland_protocols::xdg::activation::v1::server::xdg_activation_token_v1::{
    self, XdgActivationTokenV1,
};
use wayland_protocols::xdg::activation::v1::server::xdg_activation_v1::{self, XdgActivationV1};
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};
use wayland_server::backend::{ClientData, ClientId, GlobalId};
use wayland_server::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_pointer, wl_region, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource,
};
use zbus::{Connection, Proxy, Variant, connection};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const WIDTH: u32 = 360;

const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;

#[derive(Default)]
struct Screen {
    /// The one that is shown, with its surface.
    popup: Option<(ZwlrLayerSurfaceV1, wl_surface::WlSurface)>,
    /// What the program asked for.
    height: u32,
    configured: Option<u32>,
    /// The height of the last frame.
    drawn: Option<u32>,
    frames: usize,
    pointer: Option<wl_pointer::WlPointer>,
    /// Waiting for the frame to be shown.
    callbacks: Vec<wl_callback::WlCallback>,
    /// What came with the last request for a token.
    serial: Option<u32>,
    token_surface: Option<wl_surface::WlSurface>,
}

struct Desktop {
    display: Display<Screen>,
    socket: ListeningSocket,
    screen: Screen,
    directory: PathBuf,
    bus: Option<Child>,
    program: Option<Child>,
}

struct NoData;
impl ClientData for NoData {}

impl Desktop {
    fn new(test: &str) -> Self {
        let name = format!("chick-notify-{test}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        fs::create_dir(&directory).unwrap();
        let display = Display::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Screen, wl_compositor::WlCompositor, _>(4, ());
        handle.create_global::<Screen, wl_shm::WlShm, _>(1, ());
        handle.create_global::<Screen, wl_seat::WlSeat, _>(5, ());
        handle.create_global::<Screen, ZwlrLayerShellV1, _>(4, ());
        let mut desktop = Self {
            socket: ListeningSocket::bind_absolute(directory.join("wayland-test")).unwrap(),
            display,
            screen: Screen::default(),
            directory,
            bus: None,
            program: None,
        };
        desktop.start_bus();
        desktop
    }

    fn bus_address(&self) -> String {
        format!("unix:path={}", self.directory.join("bus").display())
    }

    fn start_bus(&mut self) {
        let config = self.directory.join("bus.conf");
        let text = format!(
            "<busconfig><type>session</type><listen>{}</listen>\
             <policy context=\"default\"><allow user=\"*\"/><allow own=\"*\"/>\
             <allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/></policy></busconfig>",
            self.bus_address()
        );
        fs::write(&config, text).unwrap();
        let mut command = Command::new("dbus-daemon");
        command.arg("--nofork").arg("--config-file").arg(&config);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        let daemon = (command.spawn()).expect("dbus-daemon is needed for this test");
        // Stored at once, so that it is stopped also if the rest fails.
        let daemon = self.bus.insert(daemon);
        let start = Instant::now();
        while !self.directory.join("bus").exists() {
            assert!(daemon.try_wait().unwrap().is_none(), "dbus-daemon ended");
            assert!(start.elapsed() < Duration::from_secs(10), "no bus");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn plug_in(&self) -> GlobalId {
        let handle = self.display.handle();
        handle.create_global::<Screen, wl_output::WlOutput, _>(4, ())
    }

    fn write_config(&self, text: &str) {
        fs::write(self.directory.join("config.toml"), text).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chick-notify"));
        command
            .env_remove("WAYLAND_SOCKET")
            .env("XDG_RUNTIME_DIR", &self.directory)
            .env("XDG_CONFIG_HOME", &self.directory)
            .env("WAYLAND_DISPLAY", "wayland-test")
            .env("DBUS_SESSION_BUS_ADDRESS", self.bus_address())
            .stderr(Stdio::piped());
        command
    }

    /// Starts the program, and returns a program that uses it.
    fn start(&mut self) -> Sender {
        let mut command = self.command();
        command.arg("--config");
        command.arg(self.directory.join("config.toml"));
        self.program = Some(command.spawn().unwrap());
        let sender = Sender::new(&self.bus_address());
        let bus = zbus::fdo::DBusProxy::new(&sender.connection);
        let bus = zbus::block_on(bus).unwrap();
        self.wait_until("service", |_| {
            zbus::block_on(bus.name_has_owner(NAME.try_into().unwrap())).unwrap()
        });
        sender
    }

    /// Acts as a compositor until something is the case.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Screen) -> bool) {
        let start = Instant::now();
        while !done(&self.screen) {
            assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
            self.serve();
        }
    }

    /// Waits until the frame for the wanted size is there.
    fn wait_for_popup(&mut self) -> u32 {
        self.settle();
        self.wait_until("popup", |s| s.popup.is_some() && s.drawn == Some(s.height));
        self.screen.height
    }

    fn wait_for_empty_screen(&mut self) {
        self.wait_until("empty screen", |s| s.popup.is_none());
    }

    /// Long enough for the program to react to something.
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
        self.display.dispatch_clients(&mut self.screen).unwrap();
        for callback in self.screen.callbacks.drain(..) {
            callback.done(0);
        }
        self.display.flush_clients().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }

    fn click(&mut self, x: u32, y: u32, button: u32) {
        let pointer = self.screen.pointer.clone().unwrap();
        let surface = &self.screen.popup.as_ref().unwrap().1;
        pointer.enter(1, surface, x.into(), y.into());
        pointer.frame();
        for state in [
            wl_pointer::ButtonState::Pressed,
            wl_pointer::ButtonState::Released,
        ] {
            pointer.button(2, 0, button, state);
            pointer.frame();
        }
        self.settle();
    }

    /// Runs a command, and returns what it printed.
    fn control(&mut self, args: &[&str]) -> String {
        let output = self.command().args(args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        self.settle();
        String::from_utf8(output.stdout).unwrap()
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

impl Drop for Desktop {
    fn drop(&mut self) {
        for child in [&mut self.program, &mut self.bus].into_iter().flatten() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// A program that sends notifications.
struct Sender {
    connection: Connection,
    signals: Receiver<String>,
}

type Hints = HashMap<&'static str, Variant<'static>>;

impl Sender {
    fn new(address: &str) -> Self {
        let connection = connection::Builder::address(address).build();
        let connection = zbus::block_on(connection).unwrap();
        let (sender, signals) = channel();
        let (ready, is_ready) = channel();
        let listening = connection.clone();
        std::thread::spawn(move || {
            zbus::block_on(async {
                let proxy = Proxy::new(&listening, NAME, PATH, NAME).await.unwrap();
                let mut stream = proxy.receive_all_signals().await.unwrap();
                ready.send(()).unwrap();
                while let Some(message) = next(&mut stream).await {
                    let body = message.body();
                    let text = match body.deserialize::<(u32, u32)>() {
                        Ok((id, reason)) => format!("closed {id} {reason}"),
                        Err(_) => {
                            let (id, text): (u32, String) = body.deserialize().unwrap();
                            let header = message.header();
                            match header.member().unwrap().as_str() {
                                "ActivationToken" => format!("token {id} {text}"),
                                _ => format!("action {id} {text}"),
                            }
                        }
                    };
                    let _ = sender.send(text);
                }
            });
        });
        is_ready.recv().unwrap();
        Self {
            connection,
            signals,
        }
    }

    fn call<T>(&self, method: &str, body: &(impl serde::Serialize + zbus::DynamicType)) -> T
    where
        T: serde::de::DeserializeOwned + zbus::Type,
    {
        zbus::block_on(async {
            let proxy = Proxy::new(&self.connection, NAME, PATH, NAME)
                .await
                .unwrap();
            proxy.call(method, body).await.unwrap()
        })
    }

    fn notify(&self, replaces: u32, text: &str, actions: &[&str], hints: Hints, time: i32) -> u32 {
        let body = (
            "test",
            replaces,
            "",
            text,
            "<b>body</b>",
            actions,
            hints,
            time,
        );
        self.call("Notify", &body)
    }

    fn simple(&self, text: &str) -> u32 {
        self.notify(0, text, &[], Hints::new(), 0)
    }

    fn signals(&self) -> Vec<String> {
        self.signals.try_iter().collect()
    }
}

async fn next(stream: &mut zbus::proxy::SignalStream<'_>) -> Option<zbus::Message> {
    use futures_core::Stream;
    std::future::poll_fn(|context| std::pin::Pin::new(&mut *stream).poll_next(context)).await
}

#[test]
fn shows_replaces_expires_and_closes() {
    let mut desktop = Desktop::new("basics");
    desktop.plug_in();
    desktop.write_config("");
    let sender = desktop.start();
    desktop.settle();
    assert!(desktop.screen.popup.is_none(), "nothing to show yet");

    assert_eq!(sender.simple("one"), 1);
    let one = desktop.wait_for_popup();
    assert_eq!(sender.simple("two"), 2);
    let two = desktop.wait_for_popup();
    assert_eq!(two, 2 * one + 8);

    let progress = Hints::from([("value", Variant::from(40i32))]);
    assert_eq!(sender.notify(1, "one again", &[], progress, 0), 1);
    let bar = desktop.wait_for_popup();
    assert!(bar > two && bar < two + one, "{bar}");

    // Nothing moves, so nothing is drawn.
    let frames = desktop.screen.frames;
    desktop.settle();
    assert_eq!(desktop.screen.frames, frames, "not idle");

    let () = sender.call("CloseNotification", &(1u32,));
    assert_eq!(desktop.wait_for_popup(), one);
    assert_eq!(sender.signals(), ["closed 1 3"]);

    sender.notify(2, "short", &[], Hints::new(), 100);
    desktop.wait_for_empty_screen();
    desktop.settle();
    assert_eq!(sender.signals(), ["closed 2 1"]);

    desktop.signal(Signal::TERM);
    assert_eq!(desktop.finish(), (true, String::new()));
}

#[test]
fn clicks_dismiss_and_use_actions() {
    let mut desktop = Desktop::new("clicks");
    desktop.plug_in();
    desktop.write_config("");
    let sender = desktop.start();

    sender.simple("plain");
    desktop.wait_for_popup();
    desktop.click(20, 20, LEFT);
    desktop.wait_for_empty_screen();
    assert_eq!(sender.signals(), ["closed 1 2"]);

    let actions = ["default", "Open", "yes", "Yes", "no", "No"];
    sender.notify(0, "ask", &actions, Hints::new(), 0);
    let height = desktop.wait_for_popup();
    desktop.click(20, 20, LEFT);
    assert_eq!(sender.signals(), ["action 2 default", "closed 2 2"]);

    sender.notify(0, "ask", &actions, Hints::new(), 0);
    desktop.wait_for_popup();
    desktop.click(WIDTH - 20, height - 20, LEFT);
    assert_eq!(sender.signals(), ["action 3 no", "closed 3 2"]);

    let resident = Hints::from([("resident", Variant::from(true))]);
    sender.notify(0, "ask", &actions, resident, 0);
    desktop.wait_for_popup();
    desktop.click(20, height - 20, LEFT);
    assert_eq!(sender.signals(), ["action 4 yes"]);
    desktop.click(20, height - 20, RIGHT);
    desktop.wait_for_empty_screen();
    assert_eq!(sender.signals(), ["closed 4 2"]);
}

#[test]
fn clicks_give_a_token_for_the_focus() {
    let mut desktop = Desktop::new("token");
    let handle = desktop.display.handle();
    handle.create_global::<Screen, XdgActivationV1, _>(1, ());
    desktop.plug_in();
    desktop.write_config("");
    let sender = desktop.start();

    sender.notify(0, "ask", &["default", "Open"], Hints::new(), 0);
    desktop.wait_for_popup();
    desktop.click(20, 20, LEFT);
    desktop.wait_for_empty_screen();
    let expected = ["token 1 for-2", "action 1 default", "closed 1 2"];
    assert_eq!(sender.signals(), expected);

    // Without an action there is nothing to focus.
    sender.simple("plain");
    desktop.wait_for_popup();
    desktop.click(20, 20, LEFT);
    desktop.wait_for_empty_screen();
    assert_eq!(sender.signals(), ["closed 2 2"]);
}

#[test]
fn can_be_controlled() {
    let mut desktop = Desktop::new("control");
    desktop.plug_in();
    desktop.write_config("");
    let sender = desktop.start();

    assert_eq!(desktop.control(&["dnd"]), "off\n");
    assert_eq!(desktop.control(&["dnd", "toggle"]), "on\n");
    assert_eq!(desktop.control(&["dnd"]), "on\n");
    sender.simple("hidden");
    desktop.settle();
    assert!(desktop.screen.popup.is_none());
    let critical = Hints::from([("urgency", Variant::from(2u8))]);
    sender.notify(0, "fire", &["default", ""], critical, -1);
    let one = desktop.wait_for_popup();
    assert_eq!(desktop.control(&["dnd", "off"]), "off\n");
    assert_eq!(desktop.wait_for_popup(), 2 * one + 8);

    assert_eq!(desktop.control(&["invoke"]), "");
    assert_eq!(sender.signals(), ["action 2 default", "closed 2 2"]);
    let again = desktop.command().arg("invoke").output().unwrap();
    assert!(!again.status.success(), "it has no action");
    desktop.control(&["dismiss"]);
    desktop.wait_for_empty_screen();
    let history = desktop.control(&["history"]);
    assert_eq!(
        history,
        "1 test: hidden\n    body\n2 test: fire\n    body\n"
    );
    desktop.control(&["restore"]);
    assert_eq!(desktop.wait_for_popup(), one);
    desktop.control(&["dismiss", "all"]);
    desktop.wait_for_empty_screen();
}

#[test]
fn survives_odd_requests() {
    let mut desktop = Desktop::new("odd");
    desktop.plug_in();
    desktop.write_config("");
    let sender = desktop.start();
    let bad_image = (i32::MAX, -1, 0, true, 8, 4, vec![0u8; 3]);
    let hints = Hints::from([
        ("image-data", Variant::new(bad_image)),
        ("image-path", Variant::from("/dev/zero")),
        ("urgency", Variant::from("high")),
        ("value", Variant::from(-5i32)),
    ]);
    let long = "<b>&\u{202e}\u{0}x "
        .repeat(20_000)
        .replace('\u{0}', "\u{1}");
    sender.notify(77, &long, &["odd"], hints, -7);
    let height = desktop.wait_for_popup();
    assert!(height < 300, "{height}");
    for index in 0..200 {
        sender.simple(&index.to_string());
    }
    let height = desktop.wait_for_popup();
    assert!(height < 1080, "{height}");
    let () = sender.call("CloseNotification", &(4000u32,));
}

#[test]
fn follows_outputs_and_config() {
    let mut desktop = Desktop::new("outputs");
    desktop.write_config("");
    let sender = desktop.start();
    sender.simple("no screen yet");
    desktop.settle();
    assert!(desktop.screen.popup.is_none());
    desktop.plug_in();
    let one = desktop.wait_for_popup();

    // As if its output was gone.
    let (popup, _) = desktop.screen.popup.clone().unwrap();
    popup.closed();
    desktop.wait_until("new popup", |s| {
        s.popup.as_ref().is_some_and(|(new, _)| *new != popup)
    });
    assert_eq!(desktop.wait_for_popup(), one);

    desktop.write_config("body_lines = 0");
    desktop.signal(Signal::HUP);
    desktop.settle();
    assert!(desktop.wait_for_popup() < one);
}

#[test]
fn does_not_fight_over_the_bus() {
    let mut desktop = Desktop::new("bus");
    desktop.plug_in();
    desktop.write_config("");
    let none = desktop.command().arg("history").output().unwrap();
    let none = String::from_utf8(none.stderr).unwrap();
    assert!(none.contains("not running"), "{none}");

    let _sender = desktop.start();
    let first = desktop.program.take();
    let mut second = desktop.command();
    desktop.program = Some(second.spawn().unwrap());
    let (success, text) = desktop.finish();
    assert!(!success && text.contains("already running"), "{text}");

    desktop.program = first;
    let mut bus = desktop.bus.take().unwrap();
    bus.kill().unwrap();
    bus.wait().unwrap();
    let (success, text) = desktop.finish();
    assert!(!success && text.contains("lost the connection"), "{text}");
}

// The fake compositor.

impl Dispatch<wl_compositor::WlCompositor, ()> for Screen {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_compositor::WlCompositor,
        request: wl_compositor::Request,
        _: &(),
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_compositor::Request::CreateSurface { id } => {
                data.init(id, ());
            }
            wl_compositor::Request::CreateRegion { id } => {
                data.init(id, ());
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for Screen {
    fn request(
        state: &mut Self,
        _: &Client,
        surface: &wl_surface::WlSurface,
        request: wl_surface::Request,
        _: &(),
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_surface::Request::Frame { callback } => {
                state.callbacks.push(data.init(callback, ()));
            }
            wl_surface::Request::Attach {
                buffer: Some(buffer),
                ..
            } => {
                state.drawn = buffer.data::<i32>().map(|height| *height as u32);
                state.frames += 1;
                buffer.release();
            }
            wl_surface::Request::Commit => {
                let popup = state.popup.as_ref().filter(|(_, own)| own == surface);
                if let Some((popup, _)) = popup
                    && state.configured != Some(state.height)
                {
                    popup.configure(state.height, WIDTH, state.height);
                    state.configured = Some(state.height);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerShellV1, ()> for Screen {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwlrLayerShellV1,
        request: zwlr_layer_shell_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_layer_shell_v1::Request::GetLayerSurface { id, surface, .. } = request {
            state.popup = Some((data.init(id, ()), surface));
            (state.configured, state.drawn) = (None, None);
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Screen {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwlrLayerSurfaceV1,
        request: zwlr_layer_surface_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_layer_surface_v1::Request::SetSize { width, height } = request {
            assert_eq!(width, WIDTH);
            assert!(height > 0);
            state.height = height;
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, popup: &ZwlrLayerSurfaceV1, _: &()) {
        if state.popup.as_ref().is_some_and(|(own, _)| own == popup) {
            state.popup = None;
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for Screen {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_shm::WlShm,
        request: wl_shm::Request,
        _: &(),
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm::Request::CreatePool { id, .. } = request {
            data.init(id, ());
        }
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for Screen {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_shm_pool::WlShmPool,
        request: wl_shm_pool::Request,
        _: &(),
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm_pool::Request::CreateBuffer { id, height, .. } = request {
            data.init(id, height);
        }
    }
}

impl Dispatch<XdgActivationV1, ()> for Screen {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &XdgActivationV1,
        request: xdg_activation_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        if let xdg_activation_v1::Request::GetActivationToken { id } = request {
            data.init(id, ());
        }
    }
}

impl Dispatch<XdgActivationTokenV1, ()> for Screen {
    fn request(
        state: &mut Self,
        _: &Client,
        token: &XdgActivationTokenV1,
        request: xdg_activation_token_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match request {
            xdg_activation_token_v1::Request::SetSerial { serial, .. } => {
                state.serial = Some(serial);
            }
            xdg_activation_token_v1::Request::SetSurface { surface } => {
                state.token_surface = Some(surface);
            }
            xdg_activation_token_v1::Request::Commit => {
                // Like real ones, only for the surface below the pointer.
                let shown = state.popup.as_ref().map(|(_, surface)| surface.clone());
                assert!(shown.is_some() && state.token_surface.take() == shown);
                token.done(format!("for-{}", state.serial.take().unwrap()));
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Screen {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &wl_seat::WlSeat,
        request: wl_seat::Request,
        _: &(),
        _: &DisplayHandle,
        data: &mut DataInit<'_, Self>,
    ) {
        if let wl_seat::Request::GetPointer { id } = request {
            state.pointer = Some(data.init(id, ()));
        }
    }
}

impl GlobalDispatch<wl_seat::WlSeat, ()> for Screen {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<wl_seat::WlSeat>,
        _: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        let seat = data.init(resource, ());
        seat.capabilities(wl_seat::Capability::Pointer);
    }
}

impl GlobalDispatch<wl_output::WlOutput, ()> for Screen {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<wl_output::WlOutput>,
        _: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        let output = data.init(resource, ());
        output.name("FAKE-1".into());
        output.mode(wl_output::Mode::Current, 1920, 1080, 60_000);
        output.scale(1);
        output.done();
    }
}

/// Things the program uses, but whose requests do not matter here.
macro_rules! ignore_requests {
    ($($interface:ty, $request:ty, $data:ty;)*) => {$(
        impl Dispatch<$interface, $data> for Screen {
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
    wl_output::WlOutput, wl_output::Request, ();
    wl_region::WlRegion, wl_region::Request, ();
    wl_callback::WlCallback, wl_callback::Request, ();
    wl_buffer::WlBuffer, wl_buffer::Request, i32;
    wl_pointer::WlPointer, wl_pointer::Request, ();
}

macro_rules! plain_globals {
    ($($interface:ty)*) => {$(
        impl GlobalDispatch<$interface, ()> for Screen {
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

plain_globals! {
    wl_compositor::WlCompositor wl_shm::WlShm ZwlrLayerShellV1 XdgActivationV1
}
