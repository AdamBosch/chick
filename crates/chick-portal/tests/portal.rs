//! Runs the program against a fake compositor with one output and one window, which
//! can also type, on a D-Bus of its own. Needs `dbus-daemon`.
//!
//! PipeWire is out of reach here, so of sharing only the part before it is tested.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use wayland_protocols::ext::foreign_toplevel_list::v1::server::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::server::{
    ext_foreign_toplevel_image_capture_source_manager_v1::{
        self, ExtForeignToplevelImageCaptureSourceManagerV1,
    },
    ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1},
    ext_output_image_capture_source_manager_v1::{self, ExtOutputImageCaptureSourceManagerV1},
};
use wayland_protocols::ext::image_copy_capture::v1::server::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::xdg::xdg_output::zv1::server::{
    zxdg_output_manager_v1::{self, ZxdgOutputManagerV1},
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};
use wayland_server::backend::{ClientData, ClientId};
use wayland_server::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_region, wl_seat,
    wl_shm, wl_shm_pool, wl_surface,
};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource,
};
use zbus::{Connection, ObjectPath, OwnedVariant, Proxy, Variant, connection};

const NAME: &str = "org.freedesktop.impl.portal.desktop.chick";
const PATH: &str = "/org/freedesktop/portal/desktop";
const CAST: &str = "org.freedesktop.impl.portal.ScreenCast";
const SHOT: &str = "org.freedesktop.impl.portal.Screenshot";
const REQUEST: &str = "/org/freedesktop/portal/desktop/request/1/a";
const SESSION: &str = "/org/freedesktop/portal/desktop/session/1/a";

const SUCCESS: u32 = 0;
const CANCELLED: u32 = 1;
const FAILED: u32 = 2;

/// Only the keys used here, so that no files of the system are needed.
const KEYMAP: &str = "xkb_keymap {
    xkb_keycodes { minimum = 8; maximum = 255;
        <ESC> = 9; <RTRN> = 36; <DOWN> = 116; };
    xkb_types { virtual_modifiers Dummy;
        type \"ONE_LEVEL\" { modifiers = none; level_name[Level1] = \"Any\"; }; };
    xkb_compatibility { };
    xkb_symbols { key <ESC> { [ Escape ] }; key <RTRN> { [ Return ] };
        key <DOWN> { [ Down ] }; };
};\0";

/// As the kernel counts them, 8 less than above.
const ESCAPE: u32 = 1;
const ENTER: u32 = 28;
const DOWN: u32 = 108;

/// Of everything.
const SIZE: (u32, u32) = (640, 480);
/// Stands for the window. The output is 0.
const WINDOW: usize = 1;
const COLORS: [[u8; 3]; 2] = [[255, 0, 51], [0, 102, 0]];

#[derive(Default)]
struct Screen {
    surfaces: Vec<Overlay>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    callbacks: Vec<wl_callback::WlCallback>,
    pools: HashMap<u32, OwnedFd>,
    captures: usize,
    /// How many surfaces there were so far.
    pickers: usize,
}

struct Overlay {
    layer: ZwlrLayerSurfaceV1,
    surface: wl_surface::WlSurface,
    size: (u32, u32),
    configured: bool,
    frames: usize,
}

struct Desktop {
    display: Display<Screen>,
    socket: ListeningSocket,
    screen: Screen,
    directory: PathBuf,
    bus: Child,
    program: Option<Child>,
}

struct NoData;
impl ClientData for NoData {}

type Options = HashMap<&'static str, Variant<'static>>;
type Answer = (u32, HashMap<String, OwnedVariant>);

impl Desktop {
    /// Without the protocols for capturing.
    fn plain(test: &str) -> Self {
        let name = format!("chick-portal-{test}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        fs::create_dir(&directory).unwrap();
        let display = Display::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Screen, wl_compositor::WlCompositor, _>(4, ());
        handle.create_global::<Screen, wl_shm::WlShm, _>(1, ());
        handle.create_global::<Screen, wl_seat::WlSeat, _>(5, ());
        handle.create_global::<Screen, ZxdgOutputManagerV1, _>(3, ());
        handle.create_global::<Screen, ZwlrLayerShellV1, _>(4, ());
        handle.create_global::<Screen, wl_output::WlOutput, _>(4, 0);
        let config = directory.join("bus.conf");
        let text = format!(
            "<busconfig><type>session</type><listen>unix:path={}</listen>\
             <policy context=\"default\"><allow user=\"*\"/><allow own=\"*\"/>\
             <allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/></policy></busconfig>",
            directory.join("bus").display()
        );
        fs::write(&config, text).unwrap();
        let mut command = Command::new("dbus-daemon");
        command.arg("--nofork").arg("--config-file").arg(&config);
        command.stdout(Stdio::null()).stderr(Stdio::null());
        let bus = (command.spawn()).expect("dbus-daemon is needed for this test");
        let mut desktop = Self {
            socket: ListeningSocket::bind_absolute(directory.join("wayland-test")).unwrap(),
            display,
            screen: Screen::default(),
            directory,
            bus,
            program: None,
        };
        let address = desktop.directory.join("bus");
        desktop.wait_until("bus", |_| address.exists());
        desktop
    }

    fn new(test: &str) -> Self {
        let desktop = Self::plain(test);
        let handle = desktop.display.handle();
        handle.create_global::<Screen, ExtImageCopyCaptureManagerV1, _>(1, ());
        handle.create_global::<Screen, ExtOutputImageCaptureSourceManagerV1, _>(1, ());
        handle.create_global::<Screen, ExtForeignToplevelImageCaptureSourceManagerV1, _>(1, ());
        handle.create_global::<Screen, ExtForeignToplevelListV1, _>(1, ());
        desktop
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chick-portal"));
        command
            .env_remove("WAYLAND_SOCKET")
            // Leads to the PipeWire of the user.
            .env_remove("PIPEWIRE_REMOTE")
            .env_remove("PIPEWIRE_RUNTIME_DIR")
            // So that it only finds `selector`, and not a real `chick-shot`.
            .env("PATH", &self.directory)
            .env("XDG_RUNTIME_DIR", &self.directory)
            .env("XDG_CONFIG_HOME", &self.directory)
            .env("WAYLAND_DISPLAY", "wayland-test")
            .env("DBUS_SESSION_BUS_ADDRESS", self.address())
            .stderr(Stdio::piped());
        command
    }

    /// Installs a script in place of `chick-shot`.
    fn selector(&self, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.directory.join("chick-shot");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Waits for the program to fail by itself. Returns what it wrote.
    fn finish(&mut self) -> String {
        let mut program = self.program.take().unwrap();
        let start = Instant::now();
        let status = loop {
            if let Some(status) = program.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > Duration::from_secs(20) {
                let _ = program.kill();
                panic!("still running");
            }
            self.serve();
        };
        assert_eq!(status.code(), Some(1));
        let mut errors = String::new();
        let mut stderr = program.stderr.take().unwrap();
        stderr.read_to_string(&mut errors).unwrap();
        errors
    }

    fn address(&self) -> String {
        format!("unix:path={}", self.directory.join("bus").display())
    }

    fn connect(&self) -> Connection {
        let connection = connection::Builder::address(self.address().as_str()).build();
        zbus::block_on(connection).unwrap()
    }

    /// Starts the program, and returns a connection that can use it.
    fn start(&mut self) -> Connection {
        self.program = Some(self.command().spawn().unwrap());
        let connection = self.connect();
        let bus = zbus::block_on(zbus::fdo::DBusProxy::new(&connection)).unwrap();
        self.wait_until("service", |_| {
            zbus::block_on(bus.name_has_owner(NAME.try_into().unwrap())).unwrap()
        });
        connection
    }

    /// Acts as a compositor until something is the case.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Screen) -> bool) {
        let start = Instant::now();
        while !done(&self.screen) {
            assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
            self.serve();
        }
    }

    fn settle(&mut self, milliseconds: u64) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(milliseconds) {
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

    /// Acts as a compositor until there is an answer.
    fn answer(&mut self, answers: &Receiver<Answer>) -> Answer {
        let start = Instant::now();
        loop {
            if let Ok(answer) = answers.try_recv() {
                return answer;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "no answer");
            self.serve();
        }
    }

    fn wait_for_picker(&mut self) {
        self.screen.keyboard = None;
        self.wait_until("picker", |screen| {
            screen.keyboard.is_some() && screen.surfaces.iter().any(|s| s.frames > 0)
        });
        let keyboard = self.screen.keyboard.as_ref().unwrap();
        keyboard.enter(1, &self.screen.surfaces[0].surface, Vec::new());
    }

    fn press(&mut self, key: u32) {
        let keyboard = self.screen.keyboard.as_ref().unwrap();
        keyboard.key(1, 0, key, wl_keyboard::KeyState::Pressed);
        keyboard.key(1, 0, key, wl_keyboard::KeyState::Released);
        self.settle(50);
    }

    /// Chooses what is in a line of the picker, counted from 1.
    fn choose(&mut self, line: usize) {
        self.wait_for_picker();
        // It ignores answers that come too quickly to be meant for it.
        self.settle(600);
        for _ in 0..line {
            self.press(DOWN);
        }
        self.press(ENTER);
    }

    /// Takes a picture through the portal, and checks what is in it.
    fn check_shot(&mut self, answer: Answer, content: usize) {
        use std::os::unix::fs::PermissionsExt;
        let (code, results) = answer;
        assert_eq!(code, SUCCESS);
        let uri = <&str>::try_from(&*results["uri"]).unwrap();
        let path = uri.strip_prefix("file://").unwrap();
        assert!(path.starts_with(self.directory.to_str().unwrap()), "{path}");
        let picture = image::open(path).unwrap().to_rgb8();
        assert_eq!(picture.dimensions(), SIZE);
        assert_eq!(picture[(5, 5)].0, COLORS[content]);
        let mode = fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        for child in [self.program.as_mut(), Some(&mut self.bus)]
            .into_iter()
            .flatten()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// Calls something elsewhere, because this thread has to be the compositor.
fn call<B>(
    connection: &Connection,
    interface: &'static str,
    method: &'static str,
    body: B,
) -> Receiver<Answer>
where
    B: serde::Serialize + zbus::DynamicType + Send + Sync + 'static,
{
    let (sender, answers) = channel();
    let connection = connection.clone();
    std::thread::spawn(move || {
        let answer = zbus::block_on(async {
            let proxy = Proxy::new(&connection, NAME, PATH, interface).await?;
            proxy.call::<_, _, Answer>(method, &body).await
        });
        // The program may have been ended meanwhile.
        if let Ok(answer) = answer {
            let _ = sender.send(answer);
        }
    });
    answers
}

fn path(path: &'static str) -> ObjectPath<'static> {
    ObjectPath::try_from(path).unwrap()
}

fn close(connection: &Connection, object: &'static str, interface: &'static str) {
    zbus::block_on(async {
        let proxy = Proxy::new(connection, NAME, object, interface)
            .await
            .unwrap();
        proxy.call::<_, _, ()>("Close", &()).await.unwrap();
    });
}

fn exists(connection: &Connection, object: &'static str, interface: &str) -> bool {
    zbus::block_on(async {
        let introspect = "org.freedesktop.DBus.Introspectable";
        let proxy = Proxy::new(connection, NAME, object, introspect)
            .await
            .unwrap();
        let text = proxy.call::<_, _, String>("Introspect", &()).await;
        text.is_ok_and(|text| text.contains(interface))
    })
}

fn screenshot(connection: &Connection, options: Options) -> Receiver<Answer> {
    call(
        connection,
        SHOT,
        "Screenshot",
        (path(REQUEST), "org.test", "", options),
    )
}

/// Prepares to share, and starts it.
fn share(desktop: &mut Desktop, connection: &Connection, options: Options) -> Receiver<Answer> {
    let none = Options::new;
    let body = (path(REQUEST), path(SESSION), "org.test", none());
    let answers = call(connection, CAST, "CreateSession", body);
    assert_eq!(desktop.answer(&answers).0, SUCCESS);
    let body = (path(REQUEST), path(SESSION), "org.test", options);
    let answers = call(connection, CAST, "SelectSources", body);
    assert_eq!(desktop.answer(&answers).0, SUCCESS);
    let body = (path(REQUEST), path(SESSION), "org.test", "", none());
    call(connection, CAST, "Start", body)
}

fn allowed() -> Options {
    Options::from([("permission_store_checked", true.into())])
}

/// What the program itself would have remembered.
fn remembered(kind: &'static str, name: &'static str, detail: &'static str) -> Options {
    let data = Variant::from((kind, name, detail));
    let data = Variant::from(("chick", 1u32, data));
    Options::from([("types", 3u32.into()), ("restore_data", data)])
}

#[test]
fn takes_screenshots() {
    let mut desktop = Desktop::new("shots");
    let connection = desktop.start();
    // The portal has asked already.
    let answers = screenshot(&connection, allowed());
    let answer = desktop.answer(&answers);
    desktop.check_shot(answer, 0);
    assert_eq!((desktop.screen.captures, desktop.screen.pickers), (1, 0));

    // It has not. The list has the output, and then the window.
    for (line, content) in [(1, 0), (2, WINDOW)] {
        let answers = screenshot(&connection, Options::new());
        desktop.choose(line);
        let answer = desktop.answer(&answers);
        desktop.check_shot(answer, content);
    }
    assert_eq!((desktop.screen.captures, desktop.screen.pickers), (3, 2));

    let answers = screenshot(&connection, Options::from([("target", 8u32.into())]));
    assert_eq!(desktop.answer(&answers).0, FAILED);

    // Another program selects areas.
    let area = || Options::from([("target", 4u32.into())]);
    desktop.selector("while [ $# -gt 1 ]; do shift; done; echo picture > \"$1\"");
    let answers = screenshot(&connection, area());
    let (code, results) = desktop.answer(&answers);
    assert_eq!(code, SUCCESS);
    let uri = <&str>::try_from(&*results["uri"]).unwrap();
    let text = fs::read_to_string(uri.strip_prefix("file://").unwrap());
    assert_eq!(text.unwrap(), "picture\n");
    // This is how it says that the user cancelled.
    desktop.selector("exit 1");
    let answers = screenshot(&connection, area());
    assert_eq!(desktop.answer(&answers).0, CANCELLED);
    desktop.selector("exit 2");
    let answers = screenshot(&connection, area());
    assert_eq!(desktop.answer(&answers).0, FAILED);
}

#[test]
fn takes_no_for_an_answer() {
    let mut desktop = Desktop::new("refuse");
    let connection = desktop.start();
    let answers = screenshot(&connection, Options::new());
    desktop.wait_for_picker();
    // Meant for the program that was used before.
    desktop.press(DOWN);
    desktop.press(ENTER);
    desktop.settle(600);
    assert!(answers.try_recv().is_err(), "answered too early");
    desktop.press(ESCAPE);
    let (code, results) = desktop.answer(&answers);
    assert_eq!((code, results.len()), (CANCELLED, 0));

    // Nothing is selected, not even by a pointer that just happens to be there.
    let answers = screenshot(&connection, Options::new());
    desktop.wait_for_picker();
    desktop.settle(600);
    let pointer = desktop.screen.pointer.clone().unwrap();
    pointer.enter(1, &desktop.screen.surfaces[0].surface, 280.0, 60.0);
    pointer.frame();
    desktop.press(ENTER);
    assert!(answers.try_recv().is_err(), "nothing was selected");

    // The program does not want it any more.
    close(&connection, REQUEST, "org.freedesktop.impl.portal.Request");
    assert_eq!(desktop.answer(&answers).0, CANCELLED);
    desktop.wait_until("empty screen", |screen| screen.surfaces.is_empty());
    assert_eq!(desktop.screen.captures, 0);
}

#[test]
fn asks_before_sharing() {
    let mut desktop = Desktop::new("share");
    let connection = desktop.start();
    let session = "org.freedesktop.impl.portal.Session";
    let answers = share(&mut desktop, &connection, Options::new());
    desktop.wait_for_picker();
    desktop.press(ESCAPE);
    assert_eq!(desktop.answer(&answers).0, CANCELLED);
    // Each session is for one time.
    let body = (path(REQUEST), path(SESSION), "org.test", "", Options::new());
    let answers = call(&connection, CAST, "Start", body);
    assert_eq!(desktop.answer(&answers).0, FAILED);
    close(&connection, SESSION, session);
    assert!(!exists(&connection, SESSION, session));

    // Without PipeWire, this is as far as it goes.
    let answers = share(&mut desktop, &connection, Options::new());
    desktop.choose(1);
    assert_eq!(desktop.answer(&answers).0, FAILED);
    desktop.wait_until("end", |_| !exists(&connection, SESSION, session));
    let pickers = desktop.screen.pickers;
    assert_eq!(pickers, 2);

    // Only for what is still there.
    for options in [
        remembered("output", "ONE-1", ""),
        remembered("window", "id-1", "app.Mail"),
    ] {
        let answers = share(&mut desktop, &connection, options);
        assert_eq!(desktop.answer(&answers).0, FAILED);
        assert_eq!(desktop.screen.pickers, pickers);
        desktop.wait_until("end", |_| !exists(&connection, SESSION, session));
    }
    for options in [
        remembered("output", "ONE-1", "another monitor"),
        remembered("window", "id-0", "app.Mail"),
    ] {
        let answers = share(&mut desktop, &connection, options);
        desktop.wait_for_picker();
        desktop.press(ESCAPE);
        assert_eq!(desktop.answer(&answers).0, CANCELLED);
        close(&connection, SESSION, session);
    }
    assert_eq!(desktop.screen.captures, 0);
}

#[test]
fn ends_what_nobody_waits_for() {
    let mut desktop = Desktop::new("gone");
    let connection = desktop.start();
    let session = "org.freedesktop.impl.portal.Session";
    // The session is closed.
    let answers = share(&mut desktop, &connection, Options::new());
    desktop.wait_for_picker();
    close(&connection, SESSION, session);
    assert_eq!(desktop.answer(&answers).0, CANCELLED);
    desktop.wait_until("empty screen", |screen| screen.surfaces.is_empty());

    // The portal itself is gone.
    let portal = desktop.connect();
    let _answers = share(&mut desktop, &portal, Options::new());
    desktop.wait_for_picker();
    zbus::block_on(portal.close()).unwrap();
    desktop.wait_until("empty screen", |screen| screen.surfaces.is_empty());
    assert!(!exists(&connection, SESSION, session));
}

#[test]
fn picks_colors() {
    let mut desktop = Desktop::new("color");
    let connection = desktop.start();
    let pick = || {
        let body = (path(REQUEST), "org.test", "", Options::new());
        call(&connection, SHOT, "PickColor", body)
    };
    let answers = pick();
    desktop.wait_for_picker();
    let pointer = desktop.screen.pointer.clone().unwrap();
    pointer.enter(1, &desktop.screen.surfaces[0].surface, 9.0, 9.0);
    pointer.button(2, 0, 0x110, wl_pointer::ButtonState::Pressed);
    pointer.frame();
    let (code, results) = desktop.answer(&answers);
    assert_eq!(code, SUCCESS);
    let color = results["color"].try_clone().unwrap();
    let color = <(f64, f64, f64)>::try_from(color).unwrap();
    assert_eq!(color, (1.0, 0.0, 0.2));

    let answers = pick();
    desktop.wait_for_picker();
    desktop.press(ESCAPE);
    assert_eq!(desktop.answer(&answers).0, CANCELLED);
}

#[test]
fn needs_a_compositor_and_the_name() {
    let mut desktop = Desktop::plain("plain");
    desktop.program = Some(desktop.command().spawn().unwrap());
    let errors = desktop.finish();
    assert!(errors.contains("ext-image-copy-capture-v1"), "{errors}");

    let mut desktop = Desktop::new("name");
    let _connection = desktop.start();
    let first = desktop.program.take();
    desktop.program = Some(desktop.command().spawn().unwrap());
    let errors = desktop.finish();
    assert!(errors.contains("already running"), "{errors}");

    // It leaves with the bus, so that it can start again in the next session.
    desktop.program = first;
    desktop.bus.kill().unwrap();
    let errors = desktop.finish();
    assert!(errors.contains("lost the connection"), "{errors}");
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

macro_rules! requests {
    ($interface:ty, $data:ty, $request:ty, |$state:ident, $object:ident, $data_name:ident, $init:ident, $name:ident| $body:expr) => {
        impl Dispatch<$interface, $data> for Screen {
            fn request(
                $state: &mut Self,
                _: &Client,
                $object: &$interface,
                $name: $request,
                $data_name: &$data,
                _: &DisplayHandle,
                $init: &mut DataInit<'_, Self>,
            ) {
                $body
            }
        }
    };
}

requests!(
    wl_surface::WlSurface,
    (),
    wl_surface::Request,
    |state, surface, _data, init, request| {
        let overlay = state.surfaces.iter_mut().find(|s| s.surface == *surface);
        match request {
            wl_surface::Request::Frame { callback } => {
                state.callbacks.push(init.init(callback, ()));
            }
            wl_surface::Request::Attach {
                buffer: Some(buffer),
                ..
            } => {
                if let Some(overlay) = overlay {
                    overlay.frames += 1;
                }
                buffer.release();
            }
            wl_surface::Request::Commit => {
                if let Some(overlay) = overlay
                    && !overlay.configured
                {
                    let (width, height) = overlay.size;
                    overlay.layer.configure(1, width, height);
                    overlay.configured = true;
                }
            }
            _ => {}
        }
    }
);

requests!(
    ZwlrLayerShellV1,
    (),
    zwlr_layer_shell_v1::Request,
    |state, _shell, _data, init, request| {
        if let zwlr_layer_shell_v1::Request::GetLayerSurface { id, surface, .. } = request {
            state.pickers += 1;
            state.surfaces.push(Overlay {
                layer: init.init(id, ()),
                surface,
                size: SIZE,
                configured: false,
                frames: 0,
            });
        }
    }
);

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
        let mut surfaces = state.surfaces.iter_mut();
        if let zwlr_layer_surface_v1::Request::SetSize { width, height } = request
            && let Some(overlay) = surfaces.find(|s| s.layer == *layer)
            && width > 0
            && height > 0
        {
            overlay.size = (width, height);
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, layer: &ZwlrLayerSurfaceV1, _: &()) {
        state.surfaces.retain(|s| s.layer != *layer);
    }
}

requests!(
    ZxdgOutputManagerV1,
    (),
    zxdg_output_manager_v1::Request,
    |_state, _manager, _data, init, request| {
        if let zxdg_output_manager_v1::Request::GetXdgOutput { id, output } = request {
            let xdg = init.init(id, ());
            xdg.logical_position(0, 0);
            xdg.logical_size(SIZE.0 as i32, SIZE.1 as i32);
            assert_eq!(output.data::<usize>(), Some(&0));
            output.done();
        }
    }
);

impl GlobalDispatch<wl_output::WlOutput, usize> for Screen {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<wl_output::WlOutput>,
        index: &usize,
        data: &mut DataInit<'_, Self>,
    ) {
        let output = data.init(resource, *index);
        let (make, subpixel) = (String::new(), wl_output::Subpixel::Unknown);
        let transform = wl_output::Transform::Normal;
        output.geometry(0, 0, 0, 0, subpixel, make.clone(), make, transform);
        let (width, height) = (SIZE.0 as i32, SIZE.1 as i32);
        output.mode(wl_output::Mode::Current, width, height, 60000);
        output.scale(1);
        output.name("ONE-1".into());
        output.done();
    }
}

impl GlobalDispatch<ExtForeignToplevelListV1, ()> for Screen {
    fn bind(
        _: &mut Self,
        handle: &DisplayHandle,
        client: &Client,
        resource: New<ExtForeignToplevelListV1>,
        _: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        let list = data.init(resource, ());
        let toplevel = client
            .create_resource::<ExtForeignToplevelHandleV1, usize, Self>(handle, 1, WINDOW)
            .unwrap();
        list.toplevel(&toplevel);
        toplevel.identifier("id-1".into());
        toplevel.app_id("app.Mail".into());
        toplevel.title("Mail".into());
        toplevel.done();
    }
}

// Sources, sessions and frames have 0 for the output, or `WINDOW`, as their data.
requests!(
    ExtOutputImageCaptureSourceManagerV1,
    (),
    ext_output_image_capture_source_manager_v1::Request,
    |_state, _manager, _data, init, request| {
        use ext_output_image_capture_source_manager_v1::Request;
        if let Request::CreateSource { source, output } = request {
            init.init(source, *output.data::<usize>().unwrap());
        }
    }
);

requests!(
    ExtForeignToplevelImageCaptureSourceManagerV1,
    (),
    ext_foreign_toplevel_image_capture_source_manager_v1::Request,
    |_state, _manager, _data, init, request| {
        use ext_foreign_toplevel_image_capture_source_manager_v1::Request;
        if let Request::CreateSource {
            source,
            toplevel_handle,
        } = request
        {
            let index = *toplevel_handle.data::<usize>().unwrap();
            init.init(source, index);
        }
    }
);

requests!(
    ExtImageCopyCaptureManagerV1,
    (),
    ext_image_copy_capture_manager_v1::Request,
    |_state, _manager, _data, init, request| {
        use ext_image_copy_capture_manager_v1::Request;
        if let Request::CreateSession {
            session, source, ..
        } = request
        {
            let index = *source.data::<usize>().unwrap();
            let session = init.init(session, index);
            session.buffer_size(SIZE.0, SIZE.1);
            session.shm_format(wl_shm::Format::Rgb565);
            session.shm_format(wl_shm::Format::Xrgb8888);
            session.shm_format(wl_shm::Format::Argb8888);
            session.done();
        }
    }
);

requests!(
    ExtImageCopyCaptureSessionV1,
    usize,
    ext_image_copy_capture_session_v1::Request,
    |_state, _session, index, init, request| {
        if let ext_image_copy_capture_session_v1::Request::CreateFrame { frame } = request {
            init.init(frame, (*index, Default::default()));
        }
    }
);

/// The source, and the buffer to fill.
type FrameData = (usize, std::sync::Mutex<Option<wl_buffer::WlBuffer>>);

requests!(
    ExtImageCopyCaptureFrameV1,
    FrameData,
    ext_image_copy_capture_frame_v1::Request,
    |state, frame, data, _init, request| match request {
        ext_image_copy_capture_frame_v1::Request::AttachBuffer { buffer } => {
            *data.1.lock().unwrap() = Some(buffer);
        }
        ext_image_copy_capture_frame_v1::Request::Capture => {
            assert!(state.surfaces.is_empty(), "the picker is in the picture");
            state.captures += 1;
            let buffer = data.1.lock().unwrap().take().unwrap();
            let pool = &state.pools[buffer.data::<u32>().unwrap()];
            let [r, g, b] = COLORS[data.0];
            let bytes = [b, g, r, 255].repeat((SIZE.0 * SIZE.1) as usize);
            assert_eq!(rustix::io::pwrite(pool, &bytes, 0), Ok(bytes.len()));
            frame.transform(wl_output::Transform::Normal);
            frame.ready();
        }
        _ => {}
    }
);

requests!(
    wl_shm::WlShm,
    (),
    wl_shm::Request,
    |state, _shm, _data, init, request| {
        if let wl_shm::Request::CreatePool { id, fd, .. } = request {
            let key = state.pools.len() as u32;
            state.pools.insert(key, fd);
            init.init(id, key);
        }
    }
);

requests!(
    wl_shm_pool::WlShmPool,
    u32,
    wl_shm_pool::Request,
    |_state, _pool, key, init, request| {
        if let wl_shm_pool::Request::CreateBuffer { id, .. } = request {
            init.init(id, *key);
        }
    }
);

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
        match request {
            wl_seat::Request::GetPointer { id } => state.pointer = Some(data.init(id, ())),
            wl_seat::Request::GetKeyboard { id } => {
                let keyboard = data.init(id, ());
                let flags = rustix::fs::MemfdFlags::CLOEXEC;
                let file = rustix::fs::memfd_create("keymap", flags).unwrap();
                let mut file = fs::File::from(file);
                file.write_all(KEYMAP.as_bytes()).unwrap();
                let format = wl_keyboard::KeymapFormat::XkbV1;
                keyboard.keymap(format, file.as_fd(), KEYMAP.len() as u32);
                state.keyboard = Some(keyboard);
            }
            _ => {}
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
        seat.capabilities(wl_seat::Capability::Pointer | wl_seat::Capability::Keyboard);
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
    wl_region::WlRegion, wl_region::Request, ();
    wl_callback::WlCallback, wl_callback::Request, ();
    wl_buffer::WlBuffer, wl_buffer::Request, u32;
    wl_pointer::WlPointer, wl_pointer::Request, ();
    wl_keyboard::WlKeyboard, wl_keyboard::Request, ();
    wl_output::WlOutput, wl_output::Request, usize;
    ZxdgOutputV1, zxdg_output_v1::Request, ();
    ExtImageCaptureSourceV1, ext_image_capture_source_v1::Request, usize;
    ExtForeignToplevelListV1, ext_foreign_toplevel_list_v1::Request, ();
    ExtForeignToplevelHandleV1, ext_foreign_toplevel_handle_v1::Request, usize;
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
    wl_compositor::WlCompositor wl_shm::WlShm ZwlrLayerShellV1 ZxdgOutputManagerV1
    ExtImageCopyCaptureManagerV1 ExtOutputImageCaptureSourceManagerV1
    ExtForeignToplevelImageCaptureSourceManagerV1
}
