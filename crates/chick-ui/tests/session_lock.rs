//! Checks the session lock against a fake compositor. Mistakes here end the
//! locker, or worse, unlock the session.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chick_common::theme::Color;
use chick_ui::{App, Canvas, Error, Output, Rect, SurfaceId, Ui};
use wayland_protocols::ext::session_lock::v1::server::{
    ext_session_lock_manager_v1::{self, ExtSessionLockManagerV1},
    ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use wayland_server::backend::ClientData;
use wayland_server::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::{self, WlCallback},
    wl_compositor::{self, WlCompositor},
    wl_output::{self, WlOutput},
    wl_region::{self, WlRegion},
    wl_shm::{self, WlShm},
    wl_shm_pool::{self, WlShmPool},
    wl_surface::{self, WlSurface},
};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource,
};

struct Locker;

impl App for Locker {
    fn output_added(&mut self, ui: &mut Ui<Self>, output: &Output) {
        ui.lock_surface(output.id);
        // Too early, so this must do nothing.
        ui.unlock_session();
    }

    fn locked(&mut self, ui: &mut Ui<Self>) {
        ui.unlock_session();
    }

    fn draw(&mut self, _: SurfaceId, canvas: &mut Canvas) {
        let (width, height) = canvas.size();
        canvas.rect(Rect::new(0.0, 0.0, width, height), Color::rgb(0, 0, 0));
    }
}

/// Not a test: the locker, started by the tests in a process of its own,
/// because it finds the compositor through the environment.
#[test]
#[ignore = "started by the other tests"]
fn locker() {
    chick_ui::run(|ui: &mut Ui<Locker>| {
        ui.lock_session();
        ui.unlock_session();
        Ok::<_, Error>(Locker)
    })
    .unwrap();
}

#[derive(Default)]
struct Desktop {
    lock: Option<ExtSessionLockV1>,
    surface: Option<ExtSessionLockSurfaceV1>,
    /// The size of the buffer for the next commit.
    attached: Option<(i32, i32)>,
    /// What the locker did.
    log: Vec<String>,
}

struct NoData;
impl ClientData for NoData {}

#[test]
fn follows_the_protocol() {
    let name = format!("chick-ui-lock-{}", std::process::id());
    let directory = std::env::temp_dir().join(name);
    std::fs::create_dir(&directory).unwrap();
    let mut display = Display::<Desktop>::new().unwrap();
    let handle = display.handle();
    handle.create_global::<Desktop, WlCompositor, _>(4, ());
    handle.create_global::<Desktop, WlShm, _>(1, ());
    handle.create_global::<Desktop, WlOutput, _>(4, ());
    handle.create_global::<Desktop, ExtSessionLockManagerV1, _>(1, ());
    let socket = ListeningSocket::bind_absolute(directory.join("wayland-test")).unwrap();

    let mut locker = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "locker", "--ignored"])
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", &directory)
        .env("WAYLAND_DISPLAY", "wayland-test")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();

    let mut desktop = Desktop::default();
    let mut serve = |desktop: &mut Desktop| {
        if let Some(stream) = socket.accept().unwrap() {
            let mut handle = display.handle();
            handle.insert_client(stream, Arc::new(NoData)).unwrap();
        }
        display.dispatch_clients(desktop).unwrap();
        display.flush_clients().unwrap();
        std::thread::sleep(Duration::from_millis(2));
    };
    // Serves until something happens, and then a little longer, to notice what
    // should not happen.
    let mut settle = |desktop: &mut Desktop, expect_more: bool| {
        let (start, before) = (Instant::now(), desktop.log.len());
        while expect_more && desktop.log.len() == before {
            assert!(start.elapsed() < Duration::from_secs(10), "nothing happens");
            serve(desktop);
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(100) {
            serve(desktop);
        }
        std::mem::take(&mut desktop.log)
    };

    // No commit before the first configure, and no unlock before `locked`.
    assert_eq!(settle(&mut desktop, true), ["lock", "cover"]);
    let surface = desktop.surface.clone().unwrap();
    surface.configure(1, 100, 50);
    assert_eq!(settle(&mut desktop, true), ["commit Some((100, 50))"]);
    // Too large to draw. A commit without a buffer of this size is an error.
    surface.configure(2, 60_000, 60_000);
    assert_eq!(settle(&mut desktop, false), [""; 0]);
    surface.configure(3, 200, 50);
    assert_eq!(settle(&mut desktop, true), ["commit Some((200, 50))"]);

    desktop.lock.clone().unwrap().locked();
    assert_eq!(settle(&mut desktop, true)[0], "unlock");
    assert!(locker.wait().unwrap().success());
    std::fs::remove_dir_all(&directory).unwrap();
}

impl GlobalDispatch<WlOutput, ()> for Desktop {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        output: New<WlOutput>,
        _: &(),
        data: &mut DataInit<'_, Self>,
    ) {
        let output = data.init(output, ());
        let unknown = wl_output::Subpixel::Unknown;
        let normal = wl_output::Transform::Normal;
        output.geometry(0, 0, 0, 0, unknown, "make".into(), "model".into(), normal);
        output.mode(wl_output::Mode::Current, 100, 50, 60_000);
        output.scale(1);
        output.name("TEST-1".into());
        output.done();
    }
}

macro_rules! plain_globals {
    ($($interface:ty)*) => {$(
        impl GlobalDispatch<$interface, ()> for Desktop {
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

plain_globals! { WlCompositor WlShm ExtSessionLockManagerV1 }

/// Handles requests, with the names of the state, request and `DataInit`.
macro_rules! requests {
    ($($interface:ty, $data:ty, $request:ty, |$state:ident, $r:ident, $init:ident| $body:expr;)*) => {$(
        impl Dispatch<$interface, $data> for Desktop {
            #[allow(unused_variables)]
            fn request(
                $state: &mut Self,
                _: &Client,
                _: &$interface,
                $r: $request,
                _: &$data,
                _: &DisplayHandle,
                $init: &mut DataInit<'_, Self>,
            ) {
                $body
            }
        }
    )*};
}

requests! {
    WlCompositor, (), wl_compositor::Request, |state, request, init| match request {
        wl_compositor::Request::CreateSurface { id } => { init.init(id, ()); }
        wl_compositor::Request::CreateRegion { id } => { init.init(id, ()); }
        _ => {}
    };
    WlShm, (), wl_shm::Request, |state, request, init| {
        if let wl_shm::Request::CreatePool { id, .. } = request { init.init(id, ()); }
    };
    WlShmPool, (), wl_shm_pool::Request, |state, request, init| {
        if let wl_shm_pool::Request::CreateBuffer { id, width, height, .. } = request {
            init.init(id, (width, height));
        }
    };
    WlSurface, (), wl_surface::Request, |state, request, init| match request {
        wl_surface::Request::Attach { buffer, .. } => {
            state.attached = buffer.and_then(|buffer| buffer.data::<(i32, i32)>().copied());
        }
        wl_surface::Request::Frame { callback } => { init.init(callback, ()); }
        wl_surface::Request::Commit => {
            let attached = state.attached.take();
            state.log.push(format!("commit {attached:?}"));
        }
        _ => {}
    };
    ExtSessionLockManagerV1, (), ext_session_lock_manager_v1::Request, |state, request, init| {
        if let ext_session_lock_manager_v1::Request::Lock { id } = request {
            state.lock = Some(init.init(id, ()));
            state.log.push("lock".into());
        }
    };
    ExtSessionLockV1, (), ext_session_lock_v1::Request, |state, request, init| match request {
        ext_session_lock_v1::Request::GetLockSurface { id, .. } => {
            state.surface = Some(init.init(id, ()));
            state.log.push("cover".into());
        }
        ext_session_lock_v1::Request::UnlockAndDestroy => state.log.push("unlock".into()),
        other => state.log.push(format!("{other:?}")),
    };
    ExtSessionLockSurfaceV1, (), ext_session_lock_surface_v1::Request, |state, request, init| {};
    WlBuffer, (i32, i32), wl_buffer::Request, |state, request, init| {};
    WlCallback, (), wl_callback::Request, |state, request, init| {};
    WlOutput, (), wl_output::Request, |state, request, init| {};
    WlRegion, (), wl_region::Request, |state, request, init| {};
}
