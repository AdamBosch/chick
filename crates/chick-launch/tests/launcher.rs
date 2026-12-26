//! Runs the program against a fake compositor, which can type and click.

use std::fs;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wayland_protocols::xdg::activation::v1::server::xdg_activation_token_v1::{
    self, XdgActivationTokenV1,
};
use wayland_protocols::xdg::activation::v1::server::xdg_activation_v1::{self, XdgActivationV1};
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};
use wayland_server::backend::{ClientData, ClientId};
use wayland_server::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_region, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
};

/// Only the keys used here, so that no files of the system are needed.
const KEYMAP: &str = "xkb_keymap {
    xkb_keycodes { minimum = 8; maximum = 255;
        <ESC> = 9; <BKSP> = 22; <RTRN> = 36; <LFSH> = 50; <DOWN> = 116;
        <AC01> = 38; <AB05> = 56; <AD03> = 26; };
    xkb_types { virtual_modifiers Dummy;
        type \"ONE_LEVEL\" { modifiers = none; level_name[Level1] = \"Any\"; }; };
    xkb_compatibility { interpret Shift_L { action = SetMods(modifiers=Shift); }; };
    xkb_symbols {
        key <ESC> { [ Escape ] }; key <BKSP> { [ BackSpace ] };
        key <RTRN> { [ Return ] }; key <LFSH> { [ Shift_L ] };
        key <DOWN> { [ Down ] }; key <AC01> { [ a ] }; key <AB05> { [ b ] };
        key <AD03> { [ e ] };
        modifier_map Shift { <LFSH> };
    };
};\0";

// As the kernel counts them, 8 less than above.
const ESCAPE: u32 = 1;
const ENTER: u32 = 28;
const DOWN: u32 = 108;
const A: u32 = 30;
const B: u32 = 48;
const E: u32 = 18;
const SHIFT: u32 = 1;

#[derive(Default)]
struct Screen {
    window: Option<(ZwlrLayerSurfaceV1, wl_surface::WlSurface)>,
    size: (u32, u32),
    configured: bool,
    exclusive: bool,
    frames: usize,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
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
    program: Option<Child>,
    serial: u32,
}

struct NoData;
impl ClientData for NoData {}

impl Desktop {
    fn new(test: &str) -> Self {
        let name = format!("chick-launch-{test}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        fs::create_dir_all(directory.join("applications")).unwrap();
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
            program: None,
            serial: 0,
        }
    }

    fn with_layer_shell(self) -> Self {
        let handle = self.display.handle();
        handle.create_global::<Screen, ZwlrLayerShellV1, _>(4, ());
        self
    }

    /// Adds an application that writes down how it was started.
    fn add_app(&self, name: &str) {
        let script = self.directory.join(name);
        let result = self.directory.join("result");
        let text = format!(
            "#!/bin/sh\necho \"{name} $* $XDG_ACTIVATION_TOKEN\" > {0}.new\nmv {0}.new {0}\n",
            result.display()
        );
        fs::write(&script, text).unwrap();
        let entry = format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec=sh {} \"x y\" %U\n",
            script.display()
        );
        let path = self.directory.join(format!("applications/{name}.desktop"));
        fs::write(path, entry).unwrap();
    }

    /// What the started application wrote.
    fn started(&mut self) -> String {
        let path = self.directory.join("result");
        self.wait_until("application", |_| path.exists());
        let text = fs::read_to_string(&path).unwrap();
        fs::remove_file(path).unwrap();
        text.trim().into()
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_chick-launch"));
        command
            .env_remove("WAYLAND_SOCKET")
            .env("XDG_RUNTIME_DIR", &self.directory)
            .env("XDG_CONFIG_HOME", &self.directory)
            .env("XDG_STATE_HOME", &self.directory)
            .env("XDG_DATA_HOME", &self.directory)
            .env("XDG_DATA_DIRS", "/nonexistent")
            .env("WAYLAND_DISPLAY", "wayland-test")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// Starts the program, and waits until it can be used.
    fn open(&mut self, args: &[&str], input: &str) -> ChildStdin {
        let mut stdin = self.spawn(args);
        stdin.write_all(input.as_bytes()).unwrap();
        self.wait_until("window", |screen| screen.frames > 0);
        assert!(self.screen.exclusive, "needs the keyboard");
        self.wait_until("keyboard", |screen| screen.keyboard.is_some());
        let keyboard = self.screen.keyboard.as_ref().unwrap();
        keyboard.enter(1, &self.screen.window.as_ref().unwrap().1, Vec::new());
        self.settle();
        stdin
    }

    fn spawn(&mut self, args: &[&str]) -> ChildStdin {
        // What the last program still sent must not count for this one.
        self.serve();
        self.screen = Screen::default();
        let mut program = self.command().args(args).spawn().unwrap();
        let stdin = program.stdin.take().unwrap();
        self.program = Some(program);
        stdin
    }

    /// Acts as a compositor until something is the case.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Screen) -> bool) {
        let start = Instant::now();
        while !done(&self.screen) {
            assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
            self.serve();
        }
    }

    /// Long enough for the program to react to something.
    fn settle(&mut self) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(200) {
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

    fn press(&mut self, keys: &[u32]) {
        self.press_with(0, keys);
    }

    fn press_with(&mut self, modifiers: u32, keys: &[u32]) {
        let keyboard = self.screen.keyboard.clone().unwrap();
        keyboard.modifiers(1, modifiers, 0, 0, 0);
        for &key in keys {
            self.serial += 1;
            keyboard.key(self.serial, 0, key, wl_keyboard::KeyState::Pressed);
            keyboard.key(0, 0, key, wl_keyboard::KeyState::Released);
        }
        self.settle();
    }

    fn click(&mut self, x: u32, y: u32) {
        let pointer = self.screen.pointer.clone().unwrap();
        let surface = &self.screen.window.as_ref().unwrap().1;
        pointer.enter(1, surface, x.into(), y.into());
        pointer.frame();
        for state in [
            wl_pointer::ButtonState::Pressed,
            wl_pointer::ButtonState::Released,
        ] {
            pointer.button(77, 0, 0x110, state);
            pointer.frame();
        }
        self.settle();
    }

    /// Waits for the program to end by itself. Returns its exit code, or
    /// `None` after a signal, and what it printed.
    fn finish(&mut self) -> (Option<i32>, String) {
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
        let mut stdout = program.stdout.take().unwrap();
        stdout.read_to_string(&mut text).unwrap();
        let mut stderr = program.stderr.take().unwrap();
        stderr.read_to_string(&mut text).unwrap();
        (status.code(), text)
    }

    fn is_open(&mut self) -> bool {
        self.settle();
        let program = self.program.as_mut().unwrap();
        program.try_wait().unwrap().is_none()
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        if let Some(program) = &mut self.program {
            let _ = program.kill();
            let _ = program.wait();
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn printed(text: &str) -> (Option<i32>, String) {
    (Some(0), format!("{text}\n"))
}

#[test]
fn chooses_a_line() {
    let mut desktop = Desktop::new("lines").with_layer_shell();
    let list = "one\nabe\nbean\n";
    // Without the end of the input, as from a program that is slow.
    let _stdin = desktop.open(&["--dmenu", "--lines", "3"], list);
    desktop.press(&[DOWN, ENTER]);
    assert_eq!(desktop.finish(), printed("abe"));

    drop(desktop.open(&["--dmenu"], list));
    desktop.press(&[B, E, ENTER]);
    assert_eq!(desktop.finish(), printed("bean"));

    drop(desktop.open(&["--dmenu", "--index"], list));
    desktop.press(&[A, B, ENTER]);
    assert_eq!(desktop.finish(), printed("1"));

    drop(desktop.open(&["--dmenu"], list));
    // The third entry: above it are the input and two others.
    let height = desktop.screen.size.1;
    let line = (height - 25) / 11;
    desktop.click(100, 17 + 3 * line + line / 2);
    assert_eq!(desktop.finish(), printed("bean"));

    drop(desktop.open(&["--dmenu"], list));
    desktop.press(&[DOWN, ESCAPE]);
    assert_eq!(desktop.finish(), (Some(1), String::new()));
}

#[test]
fn accepts_other_text() {
    let mut desktop = Desktop::new("typed").with_layer_shell();
    drop(desktop.open(&["--dmenu"], "one\n"));
    desktop.press(&[B, A, ENTER]);
    assert_eq!(desktop.finish(), printed("ba"));

    // With Shift also if something fits.
    drop(desktop.open(&["--dmenu"], "bean\n"));
    desktop.press(&[B]);
    desktop.press_with(SHIFT, &[ENTER]);
    assert_eq!(desktop.finish(), printed("b"));

    drop(desktop.open(&["--dmenu", "--only-match"], "one\n"));
    desktop.press(&[B, A, ENTER]);
    assert!(desktop.is_open());

    // What was typed may still come.
    let program = desktop.program.as_mut().unwrap();
    program.kill().unwrap();
    program.wait().unwrap();
    let mut stdin = desktop.open(&["--dmenu"], "one\n");
    desktop.press(&[B, A, ENTER]);
    assert!(desktop.is_open());
    stdin.write_all(b"xba\nban\n").unwrap();
    desktop.settle();
    desktop.press(&[ENTER]);
    assert_eq!(desktop.finish(), printed("ban"));
}

#[test]
fn enter_waits_for_the_end_of_the_input() {
    let mut desktop = Desktop::new("early").with_layer_shell();
    let stdin = desktop.open(&["--dmenu"], "one\n");
    desktop.press(&[B, A, ENTER]);
    assert!(desktop.is_open());
    drop(stdin);
    assert_eq!(desktop.finish(), printed("ba"));

    // What comes before the end counts.
    let mut stdin = desktop.open(&["--dmenu", "--only-match"], "one\n");
    desktop.press(&[B, A, ENTER]);
    stdin.write_all(b"xba\nban\n").unwrap();
    assert!(desktop.is_open());
    drop(stdin);
    assert_eq!(desktop.finish(), printed("ban"));

    // Without a match there is still nothing to choose.
    let stdin = desktop.open(&["--dmenu", "--only-match"], "one\n");
    desktop.press(&[B, A, ENTER]);
    drop(stdin);
    assert!(desktop.is_open());
    desktop.press(&[ESCAPE]);
    assert_eq!(desktop.finish(), (Some(1), String::new()));

    // Typing on takes the Enter back.
    let stdin = desktop.open(&["--dmenu"], "one\n");
    desktop.press(&[B, ENTER, A]);
    drop(stdin);
    assert!(desktop.is_open());
    desktop.press(&[ENTER]);
    assert_eq!(desktop.finish(), printed("ba"));
}

#[test]
fn starts_applications() {
    let mut desktop = Desktop::new("apps").with_layer_shell();
    desktop.add_app("abe");
    desktop.add_app("ban");
    // Without the protocol for it, there is no token.
    desktop.open(&[], "");
    desktop.press(&[DOWN, ENTER]);
    assert_eq!(desktop.finish(), (Some(0), String::new()));
    assert_eq!(desktop.started(), "ban x y");

    let handle = desktop.display.handle();
    handle.create_global::<Screen, XdgActivationV1, _>(1, ());
    // Now the first, because it was used.
    desktop.serial = 40;
    desktop.open(&[], "");
    desktop.press(&[ENTER]);
    assert_eq!(desktop.finish(), (Some(0), String::new()));
    assert_eq!(desktop.started(), "ban x y token-41");

    desktop.open(&[], "");
    desktop.click(100, 60);
    assert_eq!(desktop.finish(), (Some(0), String::new()));
    assert_eq!(desktop.started(), "ban x y token-77");

    // A program that is gone is an error in the window.
    let path = desktop.directory.join("applications/bean.desktop");
    let entry = "[Desktop Entry]\nType=Application\nName=bean\nExec=/nonexistent/x\n";
    fs::write(path, entry).unwrap();
    desktop.open(&[], "");
    desktop.press(&[B, E, ENTER]);
    assert!(desktop.is_open());
    desktop.press(&[ESCAPE]);
    let (code, text) = desktop.finish();
    assert_eq!(code, Some(0));
    assert!(text.contains("/nonexistent/x"), "{text}");
}

#[test]
fn closes_when_opened_again_or_left() {
    let mut desktop = Desktop::new("again").with_layer_shell();
    desktop.add_app("abe");
    desktop.open(&[], "");
    // Nothing moves, so nothing is drawn.
    let frames = desktop.screen.frames;
    desktop.settle();
    assert_eq!(desktop.screen.frames, frames, "not idle");

    let second = desktop.command().output().unwrap();
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    assert_eq!(desktop.finish(), (None, String::new()));

    // The lock is gone, so it opens again.
    desktop.open(&[], "");
    let surface = desktop.screen.window.as_ref().unwrap().1.clone();
    desktop.screen.keyboard.as_ref().unwrap().leave(3, &surface);
    assert_eq!(desktop.finish(), (Some(0), String::new()));

    desktop.open(&[], "");
    desktop.screen.window.as_ref().unwrap().0.closed();
    assert_eq!(desktop.finish(), (Some(0), String::new()));
}

#[test]
fn explains_what_is_missing() {
    let mut desktop = Desktop::new("missing");
    drop(desktop.spawn(&[]));
    let (code, text) = desktop.finish();
    assert_eq!(code, Some(2));
    assert!(text.contains("wlr-layer-shell"), "{text}");

    let config = desktop.directory.join("chick");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("chick-launch.toml"), "lines = 0").unwrap();
    drop(desktop.spawn(&[]));
    let (code, text) = desktop.finish();
    assert_eq!(code, Some(2));
    assert!(text.contains("chick-launch.toml:1: `lines`"), "{text}");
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
        match request {
            wl_surface::Request::Frame { callback } => {
                state.callbacks.push(data.init(callback, ()));
            }
            wl_surface::Request::Attach {
                buffer: Some(buffer),
                ..
            } => {
                state.frames += 1;
                buffer.release();
            }
            wl_surface::Request::Commit => {
                let window = state.window.as_ref().filter(|(_, own)| own == surface);
                if let Some((window, _)) = window
                    && !state.configured
                {
                    window.configure(1, state.size.0, state.size.1);
                    state.configured = true;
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
            state.window = Some((data.init(id, ()), surface));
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
        match request {
            zwlr_layer_surface_v1::Request::SetSize { width, height } => {
                state.size = (width, height);
            }
            zwlr_layer_surface_v1::Request::SetKeyboardInteractivity {
                keyboard_interactivity,
            } => {
                let exclusive = zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive;
                state.exclusive = keyboard_interactivity.into_result().ok() == Some(exclusive);
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, window: &ZwlrLayerSurfaceV1, _: &()) {
        if state.window.as_ref().is_some_and(|(own, _)| own == window) {
            state.window = None;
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
                // Like real ones, only for the surface with the focus.
                let shown = state.window.as_ref().map(|(_, surface)| surface.clone());
                assert!(shown.is_some() && state.token_surface.take() == shown);
                token.done(format!("token-{}", state.serial.take().unwrap()));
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
    wl_buffer::WlBuffer, wl_buffer::Request, i32;
    wl_pointer::WlPointer, wl_pointer::Request, ();
    wl_keyboard::WlKeyboard, wl_keyboard::Request, ();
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
