//! Runs the program against a fake compositor with two outputs, which can also
//! type and move the mouse.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;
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
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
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

/// Only the key used here, so that no files of the system are needed.
const KEYMAP: &str = "xkb_keymap {
    xkb_keycodes { minimum = 8; maximum = 255; <ESC> = 9; };
    xkb_types { virtual_modifiers Dummy;
        type \"ONE_LEVEL\" { modifiers = none; level_name[Level1] = \"Any\"; }; };
    xkb_compatibility { };
    xkb_symbols { key <ESC> { [ Escape ] }; };
};\0";

/// As the kernel counts them, 8 less than above.
const ESCAPE: u32 = 1;
const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;

/// An output, or a window for which only the name and size matter.
struct Thing {
    name: &'static str,
    position: (i32, i32),
    logical: (i32, i32),
    /// Of the buffer, so before rotation.
    pixels: (u32, u32),
    transform: wl_output::Transform,
}

/// The second is rotated, has twice the scale, and is lower than the first.
const OUTPUTS: [Thing; 2] = [
    Thing {
        name: "ONE-1",
        position: (0, 0),
        logical: (100, 80),
        pixels: (100, 80),
        transform: wl_output::Transform::Normal,
    },
    Thing {
        name: "TWO-1",
        position: (100, 20),
        logical: (50, 60),
        pixels: (120, 100),
        transform: wl_output::Transform::_90,
    },
];

const fn window(name: &'static str) -> Thing {
    Thing {
        name,
        position: (0, 0),
        logical: (30, 20),
        pixels: (30, 20),
        transform: wl_output::Transform::Normal,
    }
}

const WINDOWS: [Thing; 3] = [window("Mail"), window("Mail\t2"), window("Notes")];

/// What a pixel of the buffer looks like, as RGBA. Windows are half see-through.
fn content(source: usize, x: u32, y: u32) -> [u8; 4] {
    if source < OUTPUTS.len() {
        [x as u8, y as u8, 100 + source as u8, 255]
    } else {
        [128, 0, 0, 128]
    }
}

#[derive(Default)]
struct Screen {
    surfaces: Vec<Overlay>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    callbacks: Vec<wl_callback::WlCallback>,
    pools: HashMap<u32, OwnedFd>,
    captures: usize,
    with_pointer: bool,
    /// Fail this often, because the size is said to have changed.
    outdated: usize,
    /// Never answer.
    stuck: bool,
    /// Stop sessions instead of answering.
    stopped: bool,
}

struct Overlay {
    layer: ZwlrLayerSurfaceV1,
    surface: wl_surface::WlSurface,
    /// The position in `OUTPUTS`.
    output: usize,
    configured: bool,
    frames: usize,
}

struct Desktop {
    display: Display<Screen>,
    socket: ListeningSocket,
    screen: Screen,
    directory: PathBuf,
    program: Option<Child>,
}

struct NoData;
impl ClientData for NoData {}

impl Desktop {
    /// Without the protocols for capturing.
    fn plain(test: &str) -> Self {
        let name = format!("chick-shot-{test}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        fs::create_dir_all(&directory).unwrap();
        let display = Display::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Screen, wl_compositor::WlCompositor, _>(4, ());
        handle.create_global::<Screen, wl_shm::WlShm, _>(1, ());
        handle.create_global::<Screen, wl_seat::WlSeat, _>(5, ());
        handle.create_global::<Screen, ZxdgOutputManagerV1, _>(3, ());
        handle.create_global::<Screen, ZwlrLayerShellV1, _>(4, ());
        for index in 0..OUTPUTS.len() {
            handle.create_global::<Screen, wl_output::WlOutput, _>(4, index);
        }
        let desktop = Self {
            socket: ListeningSocket::bind_absolute(directory.join("wayland-test")).unwrap(),
            display,
            screen: Screen::default(),
            directory,
            program: None,
        };
        desktop.clip("cat > clip.new && echo \"$*\" > args && mv clip.new clip");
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

    /// Installs a script in place of `chick-clip`.
    fn clip(&self, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.directory.join("chick-clip");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn spawn(&mut self, args: &[&str]) {
        // Only ever finds the script, not a real `chick-clip`.
        let path = format!("{}:/usr/bin:/bin", self.directory.display());
        let program = Command::new(env!("CARGO_BIN_EXE_chick-shot"))
            .args(args)
            .current_dir(&self.directory)
            .env_remove("WAYLAND_SOCKET")
            .env("PATH", path)
            .env("XDG_RUNTIME_DIR", &self.directory)
            .env("XDG_CONFIG_HOME", &self.directory)
            .env("WAYLAND_DISPLAY", "wayland-test")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        self.program = Some(program.unwrap());
    }

    fn run(&mut self, args: &[&str]) -> (Option<i32>, Vec<u8>, String) {
        self.spawn(args);
        self.finish()
    }

    /// Runs it with the picture on the standard output.
    fn picture(&mut self, args: &[&str]) -> RgbaImage {
        let (code, output, errors) = self.run(args);
        assert_eq!((code, errors.as_str()), (Some(0), ""));
        decode(&output)
    }

    /// Starts it, and waits until the overlay is on both outputs.
    fn open(&mut self, args: &[&str]) {
        self.screen.surfaces.clear();
        self.spawn(args);
        self.wait_until("overlay", |screen| {
            let ready = screen.surfaces.iter().filter(|s| s.frames > 0).count();
            ready == OUTPUTS.len() && screen.pointer.is_some() && screen.keyboard.is_some()
        });
        self.settle();
    }

    /// Acts as a compositor until something is the case.
    fn wait_until(&mut self, what: &str, done: impl Fn(&Screen) -> bool) {
        let start = Instant::now();
        while !done(&self.screen) {
            assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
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

    fn enter(&mut self, output: usize, x: f64, y: f64) {
        let pointer = self.screen.pointer.as_ref().unwrap();
        let mut surfaces = self.screen.surfaces.iter();
        let overlay = surfaces.find(|s| s.output == output).unwrap();
        pointer.enter(1, &overlay.surface, x, y);
        pointer.frame();
    }

    /// Relative to the surface that was entered.
    fn motion(&mut self, x: f64, y: f64) {
        let pointer = self.screen.pointer.as_ref().unwrap();
        pointer.motion(0, x, y);
        pointer.frame();
    }

    fn button(&mut self, button: u32, pressed: bool) {
        let pointer = self.screen.pointer.as_ref().unwrap();
        let state = if pressed {
            wl_pointer::ButtonState::Pressed
        } else {
            wl_pointer::ButtonState::Released
        };
        pointer.button(1, 0, button, state);
        pointer.frame();
    }

    /// Waits for the program to end by itself. Returns its exit code and what
    /// it printed.
    fn finish(&mut self) -> (Option<i32>, Vec<u8>, String) {
        let mut program = self.program.take().unwrap();
        // Elsewhere, because a picture does not fit in the pipe.
        let mut stdout = program.stdout.take().unwrap();
        let output = std::thread::spawn(move || {
            let mut output = Vec::new();
            stdout.read_to_end(&mut output).unwrap();
            output
        });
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
        let mut errors = String::new();
        let mut stderr = program.stderr.take().unwrap();
        stderr.read_to_string(&mut errors).unwrap();
        (status.code(), output.join().unwrap(), errors)
    }

    fn copied(&self) -> bool {
        self.directory.join("clip").exists()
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

fn decode(png: &[u8]) -> RgbaImage {
    image::load_from_memory(png).unwrap().to_rgba8()
}

/// What is on the second output at a physical position, after rotation.
fn on_second(x: u32, y: u32) -> [u8; 4] {
    content(1, y, 99 - x)
}

#[test]
fn captures_outputs() {
    let mut desktop = Desktop::new("outputs");
    let first = desktop.picture(&["-o", "ONE-1"]);
    assert_eq!(first.dimensions(), (100, 80));
    assert_eq!(first[(7, 9)].0, content(0, 7, 9));
    assert!(!desktop.screen.with_pointer);

    // Upright, and to a file.
    let (code, output, errors) = desktop.run(&["--output", "TWO-1", "--pointer", "two.png"]);
    assert_eq!((code, output.len(), errors.as_str()), (Some(0), 0, ""));
    assert!(desktop.screen.with_pointer);
    let second = decode(&fs::read(desktop.directory.join("two.png")).unwrap());
    assert_eq!(second.dimensions(), (100, 120));
    assert_eq!(second[(7, 9)].0, on_second(7, 9));

    // Both at the higher scale, with nothing above the second.
    let all = desktop.picture(&[]);
    assert_eq!(all.dimensions(), (300, 160));
    assert_eq!(all[(250, 39)].0, [0; 4]);
    assert_eq!(all[(207, 49)].0, on_second(7, 9));
    assert_eq!(all[(299, 159)].0, on_second(99, 119));
    assert_eq!(all[(0, 0)].0, content(0, 0, 0));

    let part = desktop.picture(&["-g", "110,30 5x6", "-"]);
    assert_eq!(part.dimensions(), (10, 12));
    assert_eq!(part[(0, 0)].0, on_second(20, 20));

    let (code, _, errors) = desktop.run(&["-o", "THREE-1"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("THREE-1"), "{errors}");
    let (code, _, errors) = desktop.run(&["-g", "500,0 5x5"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("not on any output"), "{errors}");
    let (code, _, errors) = desktop.run(&["-o", "ONE-1", "/nonexistent/a.png"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("/nonexistent/a.png"), "{errors}");
}

#[test]
fn captures_windows() {
    let mut desktop = Desktop::new("windows");
    for wanted in ["id-2", "app.Notes", "note", "id-2\tapp.Notes\tNotes"] {
        let window = desktop.picture(&["-w", wanted]);
        assert_eq!(window.dimensions(), (30, 20));
        // Not multiplied with alpha any more.
        assert_eq!(window[(3, 3)].0, [255, 0, 0, 128], "{wanted}");
    }
    let (code, _, errors) = desktop.run(&["-w", "mail"]);
    assert_eq!(code, Some(2));
    assert!(
        errors.contains("id-0") && errors.contains("id-1"),
        "{errors}"
    );

    let (code, output, _) = desktop.run(&["--list-windows"]);
    let list = "id-0\tapp.Mail\tMail\nid-1\tapp.Mail 2\tMail 2\nid-2\tapp.Notes\tNotes\n";
    assert_eq!((code, output), (Some(0), list.into()));
    let (code, output, _) = desktop.run(&["--list-outputs"]);
    let list = "ONE-1\t0,0 100x80\t\nTWO-1\t100,20 50x60\t\n";
    assert_eq!((code, output), (Some(0), list.into()));

    desktop.screen.stopped = true;
    let (code, _, errors) = desktop.run(&["-w", "id-2"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("is gone"), "{errors}");
}

#[test]
fn selects_and_copies() {
    let mut desktop = Desktop::new("select");
    // The fake compositor checks that no overlay is open during a capture.
    desktop.open(&["--select", "--copy"]);
    let captures = desktop.screen.captures;
    assert_eq!(captures, 2);
    // Nothing moves, so nothing is drawn.
    let frames =
        |desktop: &Desktop| -> usize { desktop.screen.surfaces.iter().map(|s| s.frames).sum() };
    let before = frames(&desktop);
    desktop.settle();
    assert_eq!(frames(&desktop), before, "not idle");

    // From the first output into the second. The events stay with the first.
    desktop.enter(0, 90.5, 30.0);
    desktop.button(LEFT, true);
    desktop.motion(95.0, 35.0);
    desktop.settle();
    assert!(frames(&desktop) > before);
    desktop.motion(109.5, 49.9);
    desktop.button(LEFT, false);
    let (code, output, errors) = desktop.finish();
    assert_eq!((code, output.len(), errors.as_str()), (Some(0), 0, ""));
    assert_eq!(desktop.screen.captures, captures, "captured again");
    let args = fs::read_to_string(desktop.directory.join("args")).unwrap();
    assert_eq!(args, "copy --type image/png\n");
    let copied = decode(&fs::read(desktop.directory.join("clip")).unwrap());
    // The region 90,30 20x20 at twice the scale.
    assert_eq!(copied.dimensions(), (40, 40));
    assert_eq!(copied[(20, 0)].0, on_second(0, 20));
    assert_eq!(copied[(39, 39)].0, on_second(19, 59));
    assert_eq!(copied[(0, 0)].0[2], 100);

    // Some compositors send the other output an event instead. Upwards, too.
    desktop.open(&["-s"]);
    desktop.enter(1, 9.0, 29.0);
    desktop.button(LEFT, true);
    desktop.enter(0, 90.0, 30.0);
    desktop.button(LEFT, false);
    let (code, output, _) = desktop.finish();
    assert_eq!(code, Some(0));
    assert_eq!(decode(&output), copied);

    // A click is for a whole output.
    desktop.open(&["-s"]);
    desktop.enter(1, 9.0, 9.0);
    desktop.button(LEFT, true);
    desktop.button(LEFT, false);
    let (code, output, _) = desktop.finish();
    assert_eq!(code, Some(0));
    assert_eq!(decode(&output).dimensions(), (100, 120));
}

#[test]
fn cancelling_changes_nothing() {
    let mut desktop = Desktop::new("cancel");
    for way in ["escape", "button", "closed"] {
        desktop.open(&["-s", "--copy", "a.png"]);
        desktop.enter(0, 10.0, 10.0);
        desktop.button(LEFT, true);
        desktop.motion(50.0, 50.0);
        match way {
            "escape" => {
                let keyboard = desktop.screen.keyboard.as_ref().unwrap();
                keyboard.enter(1, &desktop.screen.surfaces[0].surface, Vec::new());
                keyboard.key(1, 0, ESCAPE, wl_keyboard::KeyState::Pressed);
            }
            "button" => desktop.button(RIGHT, true),
            _ => desktop.screen.surfaces[0].layer.closed(),
        }
        let (code, output, errors) = desktop.finish();
        assert_eq!(
            (code, output.len(), errors.as_str()),
            (Some(1), 0, ""),
            "{way}"
        );
        assert!(!desktop.copied(), "{way}");
        assert!(!desktop.directory.join("a.png").exists(), "{way}");
    }
}

#[test]
fn prints_the_region() {
    // Works without the protocols for capturing.
    let mut desktop = Desktop::plain("print");
    desktop.open(&["--print-region"]);
    desktop.enter(1, 10.0, 10.0);
    desktop.button(LEFT, true);
    desktop.motion(500.0, 19.0);

    // Meanwhile, another one is refused.
    let first = desktop.program.take();
    let (code, _, errors) = desktop.run(&["--print-region"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("already open"), "{errors}");
    desktop.program = first;

    desktop.button(LEFT, false);
    let (code, output, _) = desktop.finish();
    assert_eq!((code, output), (Some(0), b"110,30 40x10\n".to_vec()));

    let (code, _, errors) = desktop.run(&[]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("ext-image-copy-capture-v1"), "{errors}");
    let (code, _, errors) = desktop.run(&["--list-windows"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("ext-foreign-toplevel-list-v1"), "{errors}");
}

#[test]
fn survives_a_difficult_compositor() {
    let mut desktop = Desktop::new("difficult");
    desktop.screen.outdated = 2;
    let first = desktop.picture(&["-o", "ONE-1"]);
    assert_eq!(first.dimensions(), (100, 80));
    assert_eq!(desktop.screen.captures, 3);
    desktop.screen.outdated = usize::MAX;
    let (code, _, errors) = desktop.run(&["-o", "ONE-1"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("could not capture"), "{errors}");
    desktop.screen.outdated = 0;

    desktop.screen.stuck = true;
    let (code, _, errors) = desktop.run(&["-o", "ONE-1"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("sent no picture"), "{errors}");
}

#[test]
fn explains_why_it_could_not_copy() {
    let mut desktop = Desktop::new("copy");
    desktop.clip("exit 3");
    let (code, _, errors) = desktop.run(&["-c", "a.png"]);
    assert_eq!(code, Some(2));
    assert!(errors.contains("chick-clip could not copy"), "{errors}");
    // The file is still worth having.
    assert!(desktop.directory.join("a.png").exists());

    fs::remove_file(desktop.directory.join("chick-clip")).unwrap();
    let (code, _, errors) = desktop.run(&["-c"]);
    assert_eq!(code, Some(2));
    // Unless one is installed in the system.
    assert!(errors.contains("chick-clip"), "{errors}");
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
                    let (width, height) = OUTPUTS[overlay.output].logical;
                    overlay.layer.configure(1, width as u32, height as u32);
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
        if let zwlr_layer_shell_v1::Request::GetLayerSurface {
            id,
            surface,
            output,
            ..
        } = request
        {
            state.surfaces.push(Overlay {
                layer: init.init(id, ()),
                surface,
                output: *output.unwrap().data::<usize>().unwrap(),
                configured: false,
                frames: 0,
            });
        }
    }
);

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Screen {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrLayerSurfaceV1,
        _: zwlr_layer_surface_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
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
            let thing = &OUTPUTS[*output.data::<usize>().unwrap()];
            let xdg = init.init(id, ());
            xdg.logical_position(thing.position.0, thing.position.1);
            xdg.logical_size(thing.logical.0, thing.logical.1);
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
        let thing = &OUTPUTS[*index];
        let (make, subpixel) = (String::new(), wl_output::Subpixel::Unknown);
        output.geometry(0, 0, 0, 0, subpixel, make.clone(), make, thing.transform);
        let (width, height) = thing.pixels;
        output.mode(wl_output::Mode::Current, width as i32, height as i32, 60000);
        output.scale(index.cast_signed() as i32 + 1);
        output.name(thing.name.into());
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
        for (index, window) in WINDOWS.iter().enumerate() {
            let toplevel = client
                .create_resource::<ExtForeignToplevelHandleV1, usize, Self>(handle, 1, index)
                .unwrap();
            list.toplevel(&toplevel);
            toplevel.identifier(format!("id-{index}"));
            toplevel.app_id(format!("app.{}", window.name));
            toplevel.title(window.name.into());
            toplevel.done();
        }
    }
}

// Sources, sessions and frames have the position in `OUTPUTS`, and then in
// `WINDOWS`, as their data.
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
            init.init(source, OUTPUTS.len() + index);
        }
    }
);

fn thing(source: usize) -> &'static Thing {
    static ALL: ([Thing; 2], [Thing; 3]) = (OUTPUTS, WINDOWS);
    ALL.0.iter().chain(&ALL.1).nth(source).unwrap()
}

requests!(
    ExtImageCopyCaptureManagerV1,
    (),
    ext_image_copy_capture_manager_v1::Request,
    |state, _manager, _data, init, request| {
        use ext_image_copy_capture_manager_v1::Request;
        if let Request::CreateSession {
            session,
            source,
            options,
        } = request
        {
            let index = *source.data::<usize>().unwrap();
            let session = init.init(session, index);
            let pointer = ext_image_copy_capture_manager_v1::Options::PaintCursors;
            state.with_pointer = options.into_result().unwrap().contains(pointer);
            let (width, height) = thing(index).pixels;
            session.buffer_size(width, height);
            session.shm_format(wl_shm::Format::Rgb565);
            session.shm_format(wl_shm::Format::Xrgb8888);
            session.shm_format(wl_shm::Format::Argb8888);
            session.done();
            if state.stopped {
                session.stopped();
            }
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
            assert!(state.surfaces.is_empty(), "the overlay is in the picture");
            state.captures += 1;
            if state.stuck {
                return;
            }
            if state.outdated > 0 {
                state.outdated -= 1;
                return frame.failed(FailureReason::BufferConstraints);
            }
            let buffer = data.1.lock().unwrap().take().unwrap();
            let pool = &state.pools[buffer.data::<u32>().unwrap()];
            let thing = thing(data.0);
            let mut bytes = Vec::new();
            for y in 0..thing.pixels.1 {
                for x in 0..thing.pixels.0 {
                    let [r, g, b, a] = content(data.0, x, y);
                    // Outputs may leave nonsense in the unused byte.
                    let a = if data.0 < OUTPUTS.len() { 7 } else { a };
                    bytes.extend([b, g, r, a]);
                }
            }
            assert_eq!(rustix::io::pwrite(pool, &bytes, 0), Ok(bytes.len()));
            frame.transform(thing.transform);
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
