//! Runs the program against a fake compositor, which can move the pointer, on a
//! D-Bus of its own. Needs `dbus-daemon`.

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use wayland_protocols::ext::workspace::v1::server::ext_workspace_group_handle_v1::{
    self, ExtWorkspaceGroupHandleV1,
};
use wayland_protocols::ext::workspace::v1::server::ext_workspace_handle_v1::{
    self, ExtWorkspaceHandleV1,
};
use wayland_protocols::ext::workspace::v1::server::ext_workspace_manager_v1::{
    self, ExtWorkspaceManagerV1,
};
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
};
use zbus::{Connection, Variant, connection, interface};

const LEFT: u32 = 0x110;
const SCREEN_WIDTH: u32 = 1920;
/// Inside the first box on the left, and the last one on the right.
const FIRST: u32 = 12;
const LAST: u32 = SCREEN_WIDTH - 12;

/// A layer-shell surface.
struct Window {
    layer: ZwlrLayerSurfaceV1,
    surface: wl_surface::WlSurface,
    name: String,
    size: (u32, u32),
    reserved: i32,
    configured: bool,
    frames: usize,
}

#[derive(Default)]
struct Screen {
    windows: Vec<Window>,
    outputs: Vec<wl_output::WlOutput>,
    pointer: Option<wl_pointer::WlPointer>,
    callbacks: Vec<wl_callback::WlCallback>,
    manager: Option<ExtWorkspaceManagerV1>,
    workspaces: Vec<ExtWorkspaceHandleV1>,
    /// Workspaces that were asked for, by index, and `commit`.
    requests: Vec<String>,
}

impl Screen {
    fn bars(&self) -> impl Iterator<Item = &Window> {
        self.windows
            .iter()
            .filter(|window| window.name == "chick-bar")
    }

    fn tooltip(&self) -> Option<&Window> {
        let mut windows = self.windows.iter();
        windows.find(|window| window.name == "chick-bar-tooltip" && window.frames > 0)
    }

    fn frames(&self) -> usize {
        self.bars().map(|bar| bar.frames).sum()
    }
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
        let name = format!("chick-bar-{test}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        fs::create_dir(&directory).unwrap();
        let display = Display::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Screen, wl_compositor::WlCompositor, _>(4, ());
        handle.create_global::<Screen, wl_shm::WlShm, _>(1, ());
        handle.create_global::<Screen, wl_seat::WlSeat, _>(5, ());
        Self {
            socket: ListeningSocket::bind_absolute(directory.join("wayland-test")).unwrap(),
            display,
            screen: Screen::default(),
            directory,
            bus: None,
            program: None,
        }
    }

    fn with_layer_shell(self) -> Self {
        let handle = self.display.handle();
        handle.create_global::<Screen, ZwlrLayerShellV1, _>(4, ());
        self
    }

    fn plug_in(&self) -> GlobalId {
        let handle = self.display.handle();
        handle.create_global::<Screen, wl_output::WlOutput, _>(4, ())
    }

    fn bus_address(&self) -> String {
        format!("unix:path={}", self.directory.join("bus").display())
    }

    /// Without this, there is no D-Bus at all.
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
        self.bus = Some(daemon);
        let start = Instant::now();
        while !self.directory.join("bus").exists() {
            assert!(start.elapsed() < Duration::from_secs(10), "no bus");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// `$DIR` in the config is a directory for the test.
    fn write_config(&self, text: &str) {
        let text = text.replace("$DIR", self.directory.to_str().unwrap());
        fs::write(self.directory.join("config.toml"), text).unwrap();
    }

    fn spawn(&mut self, config: &str) {
        self.write_config(config);
        let program = Command::new(env!("CARGO_BIN_EXE_chick-bar"))
            .arg("--config")
            .arg(self.directory.join("config.toml"))
            .env_remove("WAYLAND_SOCKET")
            .env("XDG_RUNTIME_DIR", &self.directory)
            .env("XDG_CONFIG_HOME", &self.directory)
            .env("WAYLAND_DISPLAY", "wayland-test")
            .env("DBUS_SESSION_BUS_ADDRESS", self.bus_address())
            .env("DBUS_SYSTEM_BUS_ADDRESS", self.bus_address())
            .env("PULSE_SERVER", "unix:/nonexistent")
            .stderr(Stdio::piped())
            .spawn();
        self.program = Some(program.unwrap());
    }

    fn start(&mut self, config: &str) {
        self.spawn(config);
        self.wait_until("bar", |screen| screen.frames() > 0);
        self.settle();
    }

    /// Acts as a compositor until something is the case.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Screen) -> bool) {
        let start = Instant::now();
        while !done(&self.screen) {
            assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
            self.serve();
        }
    }

    /// Waits until a file has this text, ignoring space around it.
    fn wait_for_file(&mut self, name: &str, text: &str) {
        let path = self.directory.join(name);
        let read = || fs::read_to_string(&path).unwrap_or_default();
        let start = Instant::now();
        while read().trim() != text {
            assert!(start.elapsed() < Duration::from_secs(10), "{:?}", read());
            self.serve();
        }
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

    /// Moves the pointer onto the first bar, at its upper edge.
    fn hover(&mut self, x: u32) {
        let pointer = self.screen.pointer.clone().unwrap();
        let surface = self.screen.bars().next().unwrap().surface.clone();
        pointer.enter(1, &surface, x.into(), 0.0);
        pointer.frame();
    }

    fn leave(&mut self) {
        let pointer = self.screen.pointer.clone().unwrap();
        let surface = self.screen.bars().next().unwrap().surface.clone();
        pointer.leave(1, &surface);
        pointer.frame();
        self.settle();
    }

    fn click(&mut self, x: u32) {
        self.hover(x);
        let pointer = self.screen.pointer.clone().unwrap();
        for state in [
            wl_pointer::ButtonState::Pressed,
            wl_pointer::ButtonState::Released,
        ] {
            pointer.button(2, 0, LEFT, state);
            pointer.frame();
        }
        self.settle();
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

/// A bar with nothing but what a test adds.
const EMPTY: &str = "left = []\ncenter = []\nright = []\n";

#[test]
fn shows_a_bar_on_every_output() {
    let mut desktop = Desktop::new("outputs").with_layer_shell();
    desktop.plug_in();
    // The default modules, without any of the services they need.
    desktop.start("");
    let bar = desktop.screen.bars().next().unwrap();
    assert_eq!((bar.size, bar.reserved), ((0, 35), 35));

    desktop.plug_in();
    desktop.wait_until("second bar", |screen| {
        screen.bars().filter(|bar| bar.frames > 0).count() == 2
    });
    let layer = desktop.screen.windows[0].layer.clone();
    layer.closed();
    desktop.wait_until("end of a bar", |screen| screen.bars().count() == 1);

    desktop.signal(Signal::TERM);
    let (success, text) = desktop.finish();
    assert!(success, "{text}");
}

#[test]
fn draws_only_when_something_changes() {
    let mut desktop = Desktop::new("idle").with_layer_shell();
    desktop.plug_in();
    let config = format!(
        "{}\n[custom.a]\nexec = \"while :; do echo same; sleep 0.05; done\"",
        EMPTY.replace("left = []", "left = ['custom/a']")
    );
    desktop.start(&config);
    let frames = desktop.screen.frames();
    desktop.settle();
    assert_eq!(desktop.screen.frames(), frames);
}

#[test]
fn switches_workspaces() {
    let mut desktop = Desktop::new("workspaces").with_layer_shell();
    desktop.plug_in();
    let handle = desktop.display.handle();
    handle.create_global::<Screen, ExtWorkspaceManagerV1, _>(1, ());
    desktop.start(&EMPTY.replace("left = []", "left = ['workspaces']"));

    // The first is hidden, so the second is where it would be.
    desktop.click(FIRST);
    assert_eq!(desktop.screen.requests, ["1", "commit"]);

    let frames = desktop.screen.frames();
    let manager = desktop.screen.manager.clone().unwrap();
    let first = desktop.screen.workspaces[0].clone();
    first.state(ext_workspace_handle_v1::State::Urgent);
    desktop.settle();
    assert_eq!(desktop.screen.frames(), frames, "too early");
    manager.done();
    desktop.wait_until("change", |screen| screen.frames() > frames);
    desktop.screen.requests.clear();
    desktop.leave();
    desktop.click(FIRST);
    assert_eq!(desktop.screen.requests, ["0", "commit"]);

    // One that is gone cannot be clicked any more.
    first.removed();
    manager.done();
    desktop.settle();
    desktop.screen.requests.clear();
    desktop.leave();
    desktop.click(FIRST);
    assert_eq!(desktop.screen.requests, ["1", "commit"]);
    manager.finished();
    desktop.settle();
    desktop.click(FIRST);
    assert_eq!(desktop.screen.requests, ["1", "commit"]);
}

#[test]
fn runs_scripts() {
    let mut desktop = Desktop::new("scripts").with_layer_shell();
    desktop.plug_in();
    let config = "[custom.a]
json = true
interval = 1000
exec = '''echo run >> $DIR/runs
echo '{\"text\": \"a\", \"tooltip\": \"<b>one</b>\\ntwo\"}' '''
on_click = 'echo click >> $DIR/clicks'
[custom.gone]
exec = 'echo; echo $$ > $DIR/id; sleep 100'
on_click = 'echo wrong >> $DIR/clicks'
";
    let left = "left = ['custom/gone', 'custom/a']";
    desktop.start(&(EMPTY.replace("left = []", left) + config));

    desktop.hover(FIRST);
    desktop.wait_until("tooltip", |screen| screen.tooltip().is_some());
    desktop.leave();
    assert!(desktop.screen.tooltip().is_none());

    // The script runs again after a click, because it may show something else.
    desktop.wait_for_file("runs", "run");
    desktop.click(FIRST);
    desktop.wait_for_file("clicks", "click");
    desktop.wait_for_file("runs", "run\nrun");

    // No script is left behind.
    let id = fs::read_to_string(desktop.directory.join("id")).unwrap();
    let process = PathBuf::from(format!("/proc/{}", id.trim()));
    assert!(process.exists());
    desktop.signal(Signal::TERM);
    assert!(desktop.finish().0);
    let start = Instant::now();
    while process.exists() {
        assert!(start.elapsed() < Duration::from_secs(10), "still running");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn reloads_the_config() {
    let mut desktop = Desktop::new("reload").with_layer_shell();
    desktop.plug_in();
    let text = "[custom.a]\ntext = 'a'\non_click = 'echo old >> $DIR/clicks'\n";
    let config = EMPTY.replace("left = []", "left = ['custom/a']") + text;
    desktop.start(&config);

    desktop.write_config("left = ['nonsense']");
    desktop.signal(Signal::HUP);
    desktop.settle();
    desktop.click(FIRST);
    desktop.wait_for_file("clicks", "old");

    desktop.write_config(
        &config
            .replace("old", "new")
            .replace("[custom", "height = 50\n[custom"),
    );
    desktop.signal(Signal::HUP);
    desktop.wait_until("new bar", |screen| {
        let mut bars = screen.bars();
        bars.any(|bar| bar.size.1 == 57 && bar.frames > 0) && screen.bars().count() == 1
    });
    desktop.click(FIRST);
    desktop.wait_for_file("clicks", "old\nnew");
    desktop.signal(Signal::TERM);
    let (success, text) = desktop.finish();
    assert!(success && text.contains("nonsense"), "{text}");
}

#[test]
fn explains_what_is_missing() {
    let mut desktop = Desktop::new("missing");
    desktop.plug_in();
    desktop.spawn("");
    let (success, text) = desktop.finish();
    assert!(!success && text.contains("wlr-layer-shell"), "{text}");
    desktop.spawn("left = ['nonsense']");
    let (success, text) = desktop.finish();
    assert!(!success && text.contains("`nonsense`"), "{text}");
}

struct Player {
    calls: Sender<&'static str>,
    status: &'static str,
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn play_pause(&self) {
        self.calls.send("PlayPause").unwrap();
    }

    #[zbus(property)]
    fn playback_status(&self) -> &'static str {
        self.status
    }

    #[zbus(property)]
    fn metadata(&self) -> std::collections::HashMap<&'static str, Variant<'static>> {
        [("xesam:title", Variant::from("Song"))].into()
    }
}

struct Battery;

#[interface(name = "org.freedesktop.UPower.Device")]
impl Battery {
    #[zbus(property)]
    fn is_present(&self) -> bool {
        true
    }

    #[zbus(property, name = "Type")]
    fn kind(&self) -> u32 {
        2
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        2
    }

    #[zbus(property)]
    fn percentage(&self) -> f64 {
        50.0
    }
}

/// Offers a player and a battery.
fn offer(address: &str) -> (Connection, Receiver<&'static str>) {
    let (calls, called) = channel();
    let player = Player {
        calls,
        status: "Playing",
    };
    let connection = zbus::block_on(async {
        connection::Builder::address(address)
            .serve_at("/org/mpris/MediaPlayer2", player)
            .serve_at("/org/freedesktop/UPower/devices/DisplayDevice", Battery)
            .name("org.mpris.MediaPlayer2.test")
            .name("org.freedesktop.UPower")
            .build()
            .await
            .unwrap()
    });
    (connection, called)
}

#[test]
fn follows_services_that_come_and_go() {
    let mut desktop = Desktop::new("services").with_layer_shell();
    desktop.plug_in();
    desktop.start_bus();
    desktop.start("left = ['media']\ncenter = []\nright = ['battery']");

    // Nothing is there yet.
    desktop.hover(LAST);
    desktop.settle();
    desktop.settle();
    assert!(desktop.screen.tooltip().is_none());

    let frames = desktop.screen.frames();
    let (connection, called) = offer(&desktop.bus_address());
    desktop.wait_until("modules", |screen| screen.frames() > frames);
    desktop.settle();
    desktop.leave();
    desktop.hover(LAST);
    desktop.wait_until("tooltip", |screen| screen.tooltip().is_some());
    desktop.leave();
    desktop.click(FIRST);
    assert_eq!(
        called.recv_timeout(Duration::from_secs(10)),
        Ok("PlayPause")
    );

    // The player pauses, and tells so.
    let frames = desktop.screen.frames();
    zbus::block_on(async {
        let server = connection.object_server();
        let player = server.interface::<_, Player>("/org/mpris/MediaPlayer2");
        let player = player.await.unwrap();
        player.get_mut().await.status = "Paused";
        let emitter = player.signal_emitter();
        player
            .get()
            .await
            .playback_status_changed(emitter)
            .await
            .unwrap();
    });
    desktop.wait_until("pause", |screen| screen.frames() > frames);

    let frames = desktop.screen.frames();
    zbus::block_on(connection.close()).unwrap();
    desktop.wait_until("empty bar", |screen| screen.frames() > frames);
    desktop.settle();
    desktop.leave();
    desktop.click(FIRST);
    assert!(called.try_recv().is_err());
}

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
        let mut windows = state.windows.iter_mut();
        let window = windows.find(|window| window.surface == *surface);
        match request {
            wl_surface::Request::Frame { callback } => {
                state.callbacks.push(data.init(callback, ()));
            }
            wl_surface::Request::Attach {
                buffer: Some(buffer),
                ..
            } => {
                // The pointer has a surface too.
                if let Some(window) = window {
                    window.frames += 1;
                }
                buffer.release();
            }
            wl_surface::Request::Commit => {
                if let Some(window) = window.filter(|window| !window.configured) {
                    let (width, height) = window.size;
                    let width = if width == 0 { SCREEN_WIDTH } else { width };
                    window.layer.configure(1, width, height);
                    window.configured = true;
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
        if let zwlr_layer_shell_v1::Request::GetLayerSurface {
            id,
            surface,
            namespace,
            ..
        } = request
        {
            state.windows.push(Window {
                layer: data.init(id, ()),
                surface,
                name: namespace,
                size: (0, 0),
                reserved: 0,
                configured: false,
                frames: 0,
            });
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Screen {
    fn request(
        state: &mut Self,
        _: &Client,
        layer: &ZwlrLayerSurfaceV1,
        request: zwlr_layer_surface_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let mut windows = state.windows.iter_mut();
        let Some(window) = windows.find(|window| window.layer == *layer) else {
            return;
        };
        match request {
            zwlr_layer_surface_v1::Request::SetSize { width, height } => {
                window.size = (width, height);
            }
            zwlr_layer_surface_v1::Request::SetExclusiveZone { zone } => window.reserved = zone,
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, layer: &ZwlrLayerSurfaceV1, _: &()) {
        state.windows.retain(|window| window.layer != *layer);
    }
}

impl GlobalDispatch<wl_output::WlOutput, ()> for Screen {
    fn bind(
        state: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<wl_output::WlOutput>,
        _: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        let output = data.init(resource, ());
        output.name("FAKE-1".into());
        output.mode(wl_output::Mode::Current, SCREEN_WIDTH as i32, 1080, 60_000);
        output.scale(1);
        output.done();
        state.outputs.push(output);
    }
}

/// One group with two workspaces, of which the first is hidden.
impl GlobalDispatch<ExtWorkspaceManagerV1, ()> for Screen {
    fn bind(
        state: &mut Self,
        handle: &DisplayHandle,
        client: &Client,
        resource: New<ExtWorkspaceManagerV1>,
        _: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        use ext_workspace_handle_v1::State;
        let manager = data.init(resource, ());
        let group = client.create_resource::<ExtWorkspaceGroupHandleV1, _, Self>(handle, 1, ());
        let group = group.unwrap();
        manager.workspace_group(&group);
        let output = state.outputs.first().expect("outputs come first");
        group.output_enter(output);
        for (index, flags) in [State::Hidden, State::Active].into_iter().enumerate() {
            let workspace =
                client.create_resource::<ExtWorkspaceHandleV1, _, Self>(handle, 1, index);
            let workspace = workspace.unwrap();
            manager.workspace(&workspace);
            workspace.name(format!("w{index}"));
            workspace.coordinates((index as u32).to_ne_bytes().into());
            workspace.state(flags);
            group.workspace_enter(&workspace);
            state.workspaces.push(workspace);
        }
        manager.done();
        state.manager = Some(manager);
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for Screen {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ExtWorkspaceManagerV1,
        request: ext_workspace_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let ext_workspace_manager_v1::Request::Commit = request {
            state.requests.push("commit".into());
        }
    }
}

impl Dispatch<ExtWorkspaceHandleV1, usize> for Screen {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ExtWorkspaceHandleV1,
        request: ext_workspace_handle_v1::Request,
        index: &usize,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let ext_workspace_handle_v1::Request::Activate = request {
            state.requests.push(index.to_string());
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
    ExtWorkspaceGroupHandleV1, ext_workspace_group_handle_v1::Request, ();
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
    wl_compositor::WlCompositor wl_shm::WlShm ZwlrLayerShellV1
}
