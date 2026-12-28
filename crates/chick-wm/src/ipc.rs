//! Lets `chickctl`, the bar and scripts control this program, through `chick-ipc`.
//!
//! Nothing here waits: what a client does not read yet stays in memory, up to a
//! limit.

use std::collections::HashMap;
use std::error::Error;
use std::ffi::OsStr;
use std::fs::{DirBuilder, Permissions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use chick_ipc::{
    Event, EventKind, Hello, KeyboardLayout, Lines, MAX_REQUEST, Mode, Output, PROTOCOL, Rect,
    Reply, Request, Response, Window, Workspace, decode, encode, socket_path,
};
use serde::Serialize;
use smithay::desktop;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{
    Interest, LoopHandle, Mode as Trigger, PostAction, RegistrationToken,
};
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::seat::WaylandFocus;

use crate::layout::{self, Full};
use crate::protocols::windows::names;
use crate::state::State;

/// How much a client can leave unread before it is dropped.
const MAX_UNREAD: usize = 1024 * 1024;

#[derive(Default)]
pub struct Ipc {
    /// Of the socket, if it could be opened.
    path: Option<PathBuf>,
    clients: HashMap<u64, Client>,
    next: u64,
    /// What subscribers know.
    sent: HashMap<EventKind, Event>,
    /// Whether workspaces may have changed since they were sent.
    pub workspaces_stale: bool,
    /// The number of the keyboard layout that was sent.
    layout: Option<u32>,
}

struct Client {
    stream: UnixStream,
    lines: Lines,
    unread: Vec<u8>,
    /// After subscribing, it only gets these events.
    events: Option<Vec<EventKind>>,
    reader: RegistrationToken,
    /// Set while it has to read something first.
    writer: Option<RegistrationToken>,
}

impl Client {
    fn push(&mut self, message: &impl Serialize) {
        match encode(message) {
            Ok(line) => self.unread.extend_from_slice(line.as_bytes()),
            Err(error) => tracing::error!("cannot encode a message: {error}"),
        }
    }

    /// Sends what fits.
    fn flush(&mut self) -> io::Result<()> {
        while !self.unread.is_empty() {
            match (&self.stream).write(&self.unread) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(count) => drop(self.unread.drain(..count)),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        if self.unread.len() > MAX_UNREAD {
            return Err(io::Error::other("it does not read its messages"));
        }
        Ok(())
    }
}

impl Ipc {
    /// Starts to listen, for the Wayland socket with this name.
    pub fn listen(
        display: &OsStr,
        loop_handle: &LoopHandle<'static, State>,
    ) -> Result<Self, Box<dyn Error>> {
        let path = socket_path(display)?;
        if let Some(directory) = path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)?;
            // Another chick program could have made it.
            std::fs::set_permissions(directory, Permissions::from_mode(0o700))?;
        }
        // The Wayland socket is ours, so this one is left from a crash.
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let source = Generic::new(listener, Interest::READ, Trigger::Level);
        loop_handle
            .insert_source(source, |_, listener, state| {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if let Err(error) = state.greet(stream) {
                            tracing::warn!("cannot accept an IPC client: {error}");
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                    Err(error) => tracing::warn!("cannot accept an IPC client: {error}"),
                }
                Ok(PostAction::Continue)
            })
            .map_err(|error| error.error)?;
        let mut ipc = Self::default();
        ipc.path = Some(path);
        Ok(ipc)
    }

    /// Tells the ones that want to know.
    fn send(&mut self, event: &Event) {
        for client in self.clients.values_mut() {
            let mut kinds = client.events.iter().flatten();
            if kinds.any(|kind| *kind == event.kind()) {
                client.push(event);
            }
        }
    }

    fn wants(&self, kind: EventKind) -> bool {
        let mut clients = self.clients.values();
        clients.any(|client| client.events.iter().flatten().any(|other| *other == kind))
    }
}

impl Drop for Ipc {
    fn drop(&mut self) {
        if let Some(path) = &self.path
            && let Err(error) = std::fs::remove_file(path)
        {
            tracing::debug!("cannot remove {}: {error}", path.display());
        }
    }
}

impl State {
    fn greet(&mut self, stream: UnixStream) -> Result<(), Box<dyn Error>> {
        stream.set_nonblocking(true)?;
        let id = self.ipc.next;
        self.ipc.next += 1;
        let source = Generic::new(stream.try_clone()?, Interest::READ, Trigger::Level);
        let reader = self
            .loop_handle
            .insert_source(source, move |_, _, state| {
                Ok(match state.read_requests(id) {
                    true => PostAction::Continue,
                    false => PostAction::Remove,
                })
            })
            .map_err(|error| error.error)?;
        let mut client = Client {
            stream,
            lines: Lines::new(MAX_REQUEST),
            unread: Vec::new(),
            events: None,
            reader,
            writer: None,
        };
        client.push(&Hello {
            protocol: PROTOCOL,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        });
        self.ipc.clients.insert(id, client);
        Ok(())
    }

    /// Returns whether the client is still there.
    fn read_requests(&mut self, id: u64) -> bool {
        loop {
            let Some(client) = self.ipc.clients.get_mut(&id) else {
                return false;
            };
            let line = match client.lines.next(&client.stream) {
                Ok(line) => line,
                Err(error) if error.kind() == ErrorKind::WouldBlock => return true,
                Err(error) => {
                    tracing::debug!("cannot read from an IPC client: {error}");
                    None
                }
            };
            // It may still wait for its last answer.
            let sent = client.flush();
            let (Some(line), Ok(())) = (line, sent) else {
                if let Some(client) = self.ipc.clients.remove(&id)
                    && let Some(writer) = client.writer
                {
                    self.loop_handle.remove(writer);
                }
                return false;
            };
            if client.events.is_none() {
                self.answer(id, &line);
            }
        }
    }

    fn answer(&mut self, id: u64, line: &[u8]) {
        let request = decode::<Request>(line);
        let mut first = Vec::new();
        let reply = match request {
            Ok(Request::Outputs) => Reply::Ok(Response::Outputs(self.describe_outputs())),
            Ok(Request::Workspaces) => Reply::Ok(Response::Workspaces(self.describe_workspaces())),
            Ok(Request::Windows) => Reply::Ok(Response::Windows(self.describe_windows())),
            Ok(Request::Dispatch(action)) => match self.run(action) {
                Ok(()) => Reply::Ok(Response::Done),
                Err(message) => Reply::Error(message),
            },
            Ok(Request::Subscribe(mut kinds)) => {
                kinds.sort_by_key(|kind| kind.name());
                kinds.dedup();
                for &kind in &kinds {
                    // The others hear of it now, so that nobody gets it twice.
                    first.extend(self.update_event(kind));
                }
                if let Some(client) = self.ipc.clients.get_mut(&id) {
                    client.events = Some(kinds);
                }
                Reply::Ok(Response::Done)
            }
            Err(error) => Reply::Error(error.to_string()),
        };
        if let Some(client) = self.ipc.clients.get_mut(&id) {
            client.push(&reply);
            for event in &first {
                client.push(event);
            }
        }
    }

    /// Tells subscribers what changed, and sends everything that clients can take.
    /// To be called whenever the program is about to wait.
    pub fn serve_ipc(&mut self) {
        for kind in EventKind::ALL {
            if self.ipc.wants(kind) && self.may_have_changed(kind) {
                self.update_event(kind);
            }
        }
        let loop_handle = &self.loop_handle;
        self.ipc.clients.retain(|&id, client| {
            let result = client.flush();
            if result.is_ok() && !client.unread.is_empty() && client.writer.is_none() {
                client.writer = wait_to_write(loop_handle, id, client);
            }
            if let Err(error) = &result {
                tracing::debug!("dropping an IPC client: {error}");
                loop_handle.remove(client.reader);
                if let Some(writer) = client.writer {
                    loop_handle.remove(writer);
                }
            }
            result.is_ok()
        });
    }

    /// Cheaper than describing it, which this would otherwise do at every wake-up.
    fn may_have_changed(&mut self, kind: EventKind) -> bool {
        match kind {
            EventKind::Mode => true,
            EventKind::KeyboardLayout => {
                self.ipc.layout.is_none() || self.layout_index() != self.ipc.layout
            }
            EventKind::Workspaces => std::mem::take(&mut self.ipc.workspaces_stale),
            EventKind::ConfigReload => false,
        }
    }

    fn layout_index(&mut self) -> Option<u32> {
        let keyboard = self.seat.get_keyboard()?;
        keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().ok()?;
            Some(xkb.active_layout().0)
        })
    }

    /// Sends the current state if it is new, and returns it. A reload has none.
    fn update_event(&mut self, kind: EventKind) -> Option<Event> {
        let event = match kind {
            EventKind::Mode => Event::Mode(self.mode.clone()),
            EventKind::KeyboardLayout => Event::KeyboardLayout(self.keyboard_layout()?),
            EventKind::Workspaces => Event::Workspaces(self.describe_workspaces()),
            EventKind::ConfigReload => return None,
        };
        if self.ipc.sent.get(&kind) != Some(&event) {
            self.ipc.send(&event);
            self.ipc.sent.insert(kind, event.clone());
        }
        Some(event)
    }

    pub fn announce_reload(&mut self, error: Option<String>) {
        // The same number can stand for another layout now.
        self.ipc.layout = None;
        self.ipc.send(&Event::ConfigReload { error });
    }

    fn keyboard_layout(&mut self) -> Option<KeyboardLayout> {
        let keyboard = self.seat.get_keyboard()?;
        let (index, name) = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().ok()?;
            let layout = xkb.active_layout();
            Some((layout.0, xkb.layout_name(layout).to_owned()))
        })?;
        let from_system = std::env::var("XKB_DEFAULT_LAYOUT").unwrap_or_default();
        let codes = match self.config.input.keyboard_layout.as_str() {
            "" if from_system.is_empty() => "us",
            "" => &from_system,
            codes => codes,
        };
        let code = codes.split(',').nth(index as usize).unwrap_or_default();
        self.ipc.layout = Some(index);
        Some(KeyboardLayout {
            code: code.trim().to_owned(),
            name,
        })
    }

    fn describe_outputs(&self) -> Vec<Output> {
        let describe = |screen: &crate::screen::Screen| {
            let output = &screen.output;
            let name = output.name();
            let mode = output.current_mode().map(|mode| Mode {
                width: mode.size.w,
                height: mode.size.h,
                refresh: mode.refresh,
            });
            Output {
                description: output.description(),
                mode,
                rect: rect(screen.rect),
                scale: output.current_scale().fractional_scale(),
                workspace: self.workspaces.index_on(&name).map(number),
                focused: self.workspaces.focused_output() == Some(&name),
                name,
            }
        };
        self.screens.iter().map(describe).collect()
    }

    fn describe_workspaces(&self) -> Vec<Workspace> {
        let all = self.workspaces.all().zip(self.workspaces.statuses());
        let describe = |(index, (workspace, status)): (usize, (&layout::Workspace<_>, _))| {
            let layout::Status { active, output, .. } = status;
            Workspace {
                number: number(index),
                output,
                layout: workspace.kind().to_string(),
                windows: u32::try_from(workspace.windows().count()).unwrap_or(u32::MAX),
                active,
                focused: active && index == self.workspaces.active_index(),
                urgent: false,
            }
        };
        all.enumerate().map(describe).collect()
    }

    fn describe_windows(&self) -> Vec<Window> {
        let focused = self.workspaces.active().focused();
        let mut windows = Vec::new();
        let all = self.workspaces.all().zip(self.workspaces.statuses());
        for (index, (workspace, status)) in all.enumerate() {
            let screen = status.output.and_then(|name| self.screen_named(&name));
            let area = screen.map_or(self.area(), |screen| screen.area);
            let corner = screen.map(|screen| screen.rect).unwrap_or_default();
            // Nobody else knows where windows on a hidden workspace are.
            let places = workspace.arrange(area, &self.options);
            for window in workspace.windows() {
                let mut placed = self.placed();
                let mut hidden = places.iter();
                let shown = placed.find(|placed| placed.window == *window);
                let shown = shown.map(|placed| placed.rect);
                let place = hidden.find(|place| place.window == *window);
                let place = place.map(|place| place.rect.moved_by(corner));
                let mode = workspace.mode(window);
                windows.push(Window {
                    workspace: Some(number(index)),
                    rect: rect(shown.or(place).unwrap_or_default()),
                    focused: focused == Some(window) && status.active,
                    fullscreen: mode == Some(layout::Mode::Full(Full::Fullscreen)),
                    maximized: mode == Some(layout::Mode::Full(Full::Maximized)),
                    floating: workspace.floats(window),
                    ..self.describe_window(window)
                });
            }
        }
        for window in self.scratchpads.hidden() {
            windows.push(self.describe_window(window));
        }
        windows
    }

    /// What does not depend on where it is.
    fn describe_window(&self, window: &desktop::Window) -> Window {
        let (title, app_id) = names(window);
        let x11 = window.x11_surface();
        let surface = window.wl_surface();
        let client = surface.and_then(|surface| surface.client());
        let credentials = client.and_then(|c| c.get_credentials(&self.display).ok());
        Window {
            id: window_id(window),
            app_id,
            title,
            pid: match x11 {
                // The other one is Xwayland itself.
                Some(x11) => x11.pid().and_then(|pid| pid.try_into().ok()),
                None => credentials.map(|credentials| credentials.pid),
            },
            workspace: None,
            rect: rect(layout::Rect::default()),
            focused: false,
            floating: false,
            fullscreen: false,
            maximized: false,
            urgent: false,
            xwayland: x11.is_some(),
        }
    }
}

/// Continues with [`State::serve_ipc`] once the client read something.
fn wait_to_write(
    loop_handle: &LoopHandle<'static, State>,
    id: u64,
    client: &Client,
) -> Option<RegistrationToken> {
    let stream = client.stream.try_clone();
    let result = stream
        .map_err(|error| error.to_string())
        .and_then(|stream| {
            let source = Generic::new(stream, Interest::WRITE, Trigger::Level);
            let result = loop_handle.insert_source(source, move |_, _, state| {
                if let Some(client) = state.ipc.clients.get_mut(&id) {
                    client.writer = None;
                }
                Ok(PostAction::Remove)
            });
            result.map_err(|error| error.error.to_string())
        });
    result
        .inspect_err(|error| tracing::warn!("cannot wait for an IPC client: {error}"))
        .ok()
}

/// Counted from 1.
fn number(index: usize) -> u32 {
    u32::try_from(index + 1).unwrap_or(u32::MAX)
}

fn rect(rect: layout::Rect) -> Rect {
    Rect {
        x: rect.x,
        y: rect.y,
        width: rect.w,
        height: rect.h,
    }
}

struct WindowId(u64);

fn window_id(window: &desktop::Window) -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let data = window.user_data();
    let WindowId(id) = data.get_or_insert(|| WindowId(NEXT.fetch_add(1, Ordering::Relaxed)));
    *id
}
