//! The D-Bus side: what `xdg-desktop-portal` calls when a program wants to share
//! the screen or take a screenshot.

use std::collections::HashMap;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chick_ui::calloop::channel;
use chick_ui::capture::{Capturer, Source as Captured};
use chick_ui::markup;
use futures_core::Stream;
use zbus::fdo::{DBusProxy, RequestNameFlags};
use zbus::message::Header;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, ObjectServer, OwnedObjectPath, Variant, connection, interface};

use crate::cast::{self, Cast, Started};
use crate::oneshot::{self, unblock};
use crate::options::{
    EMBEDDED, HIDDEN, MONITOR, Options, Persist, Selection, Shot, Source, TARGET_AREA,
    TARGET_SCREEN, TARGET_WINDOW, WINDOW,
};
use crate::picker::{self, Item, Question};
use crate::{color, screenshot};

const NAME: &str = "org.freedesktop.impl.portal.desktop.chick";
const PATH: &str = "/org/freedesktop/portal/desktop";

/// In characters.
const LONGEST_NAME: usize = 60;

/// Until the picker has disappeared from the screen, also with an animation.
const FADE: Duration = Duration::from_millis(250);

/// The outcome of a request, as numbers that the portal knows.
const SUCCESS: u32 = 0;
const CANCELLED: u32 = 1;
const FAILED: u32 = 2;

type Results = HashMap<&'static str, Variant<'static>>;
/// The outcome and its details. `None` stands for cancelled.
type Answer = Result<Option<Results>, String>;

fn respond(what: &str, answer: Answer) -> (u32, Results) {
    match answer {
        Ok(Some(results)) => (SUCCESS, results),
        Ok(None) => (CANCELLED, Results::new()),
        Err(message) => {
            tracing::warn!("cannot {what}: {message}");
            (FAILED, Results::new())
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every change is a single step, so what is inside is in order.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stops something that waits for the user.
#[derive(Clone, Default)]
struct Cancel(Arc<Mutex<Cancelling>>);

#[derive(Default)]
struct Cancelling {
    done: bool,
    action: Option<Box<dyn FnOnce() + Send>>,
}

impl Cancel {
    fn cancel(&self) {
        let action = {
            let mut state = lock(&self.0);
            state.done = true;
            state.action.take()
        };
        if let Some(action) = action {
            action();
        }
    }

    /// Replaces what was set before. Runs it at once if it was cancelled already.
    fn set(&self, action: impl FnOnce() + Send + 'static) {
        let mut state = lock(&self.0);
        if state.done {
            drop(state);
            action();
        } else {
            state.action = Some(Box::new(action));
        }
    }

    fn is_done(&self) -> bool {
        lock(&self.0).done
    }

    /// Receives something when it is cancelled.
    fn channel(&self) -> channel::Channel<()> {
        let (sender, receiver) = channel::channel();
        self.set(move || {
            // Fails if nobody waits any more.
            let _ = sender.send(());
        });
        receiver
    }
}

/// Lets the portal withdraw a request.
struct Request(Cancel);

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    fn close(&self) {
        self.0.cancel();
    }
}

/// Does something while a [`Request`] is there for it.
async fn while_open(
    server: &ObjectServer,
    handle: &OwnedObjectPath,
    cancel: &Cancel,
    work: impl Future<Output = Answer>,
) -> Answer {
    let request = Request(cancel.clone());
    let added = server.at(handle, request).await;
    added.map_err(|error| error.to_string())?;
    let answer = work.await;
    if let Err(error) = server.remove::<Request, _>(handle).await {
        tracing::debug!("the request is gone already: {error}");
    }
    answer
}

/// A program that shares something, or is about to.
struct Session {
    /// The connection it belongs to.
    owner: String,
    selection: Option<Selection>,
    cancel: Cancel,
    started: bool,
    /// Dropping it ends the stream.
    _cast: Option<Cast>,
}

#[derive(Default)]
struct Sessions(Mutex<HashMap<OwnedObjectPath, Session>>);

impl Sessions {
    /// Ends a session. `false` if there was none.
    fn end(&self, path: &OwnedObjectPath) -> bool {
        let session = lock(&self.0).remove(path);
        if let Some(session) = &session {
            session.cancel.cancel();
        }
        session.is_some()
    }

    fn change<T>(
        &self,
        path: &OwnedObjectPath,
        change: impl FnOnce(&mut Session) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut sessions = lock(&self.0);
        change(sessions.get_mut(path).ok_or("there is no such session")?)
    }

    fn of(&self, owner: &str) -> Vec<OwnedObjectPath> {
        let sessions = lock(&self.0);
        let sessions = sessions
            .iter()
            .filter(|(_, session)| session.owner == owner);
        sessions.map(|(path, _)| path.clone()).collect()
    }
}

/// The same session, as the portal sees it.
struct SessionObject {
    path: OwnedObjectPath,
    sessions: Arc<Sessions>,
}

#[interface(name = "org.freedesktop.impl.portal.Session")]
impl SessionObject {
    async fn close(&self, #[zbus(object_server)] server: &ObjectServer) {
        self.sessions.end(&self.path);
        if let Err(error) = server.remove::<Self, _>(&self.path).await {
            tracing::debug!("the session is gone already: {error}");
        }
    }

    #[zbus(signal)]
    async fn closed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
}

/// Tells the portal that a session ended by itself.
async fn close_session(
    connection: &Connection,
    sessions: &Sessions,
    path: &OwnedObjectPath,
) -> zbus::Result<()> {
    if sessions.end(path) {
        let emitter = SignalEmitter::new(connection, path)?;
        SessionObject::closed(&emitter).await?;
        let server = connection.object_server();
        server.remove::<SessionObject, _>(path).await?;
    }
    Ok(())
}

struct ScreenCast {
    sessions: Arc<Sessions>,
    /// What the compositor can capture.
    types: u32,
}

#[interface(name = "org.freedesktop.impl.portal.ScreenCast")]
impl ScreenCast {
    #[zbus(out_args("response", "results"))]
    async fn create_session(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        _options: Options<'_>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        tracing::debug!("a new session for {app_id:?}");
        let session = Session {
            owner: header.sender().map(ToString::to_string).unwrap_or_default(),
            selection: None,
            cancel: Cancel::default(),
            started: false,
            _cast: None,
        };
        let object = SessionObject {
            path: session_handle.clone(),
            sessions: self.sessions.clone(),
        };
        let answer = match server.at(&session_handle, object).await {
            Ok(None) => {
                lock(&self.sessions.0).insert(session_handle.clone(), session);
                let id = Variant::from(session_handle.to_string());
                Ok(Some(Results::from([("session_id", id)])))
            }
            Ok(Some(_)) => Err("the session exists already".into()),
            Err(error) => Err(error.to_string()),
        };
        respond("create a session", answer)
    }

    #[zbus(out_args("response", "results"))]
    async fn select_sources(
        &self,
        _handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        _app_id: String,
        options: Options<'_>,
    ) -> (u32, Results) {
        let answer = Selection::read(&options).and_then(|selection| {
            self.sessions.change(&session_handle, |session| {
                if session.started {
                    return Err("it was started already".into());
                }
                session.selection = Some(selection);
                Ok(Some(Results::new()))
            })
        });
        respond("select what to share", answer)
    }

    #[zbus(out_args("response", "results"))]
    #[allow(clippy::too_many_arguments)]
    async fn start(
        &self,
        handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        _parent_window: String,
        _options: Options<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let begun = self.sessions.change(&session_handle, |session| {
            if std::mem::replace(&mut session.started, true) {
                return Err("it was started already".into());
            }
            let selection = session.selection.take();
            // Without a choice, the usual applies.
            let selection = match selection {
                Some(selection) => selection,
                None => Selection::read(&Options::new())?,
            };
            Ok((selection, session.cancel.clone()))
        });
        let answer = match begun {
            Ok((selection, cancel)) => {
                let share = self.share(connection, &session_handle, &app_id, selection, &cancel);
                while_open(server, &handle, &cancel, share).await
            }
            Err(message) => Err(message),
        };
        respond("share the screen", answer)
    }

    #[zbus(property)]
    fn available_source_types(&self) -> u32 {
        self.types
    }

    #[zbus(property)]
    fn available_cursor_modes(&self) -> u32 {
        HIDDEN | EMBEDDED
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        6
    }
}

impl ScreenCast {
    /// Asks the user, unless they agreed earlier, and starts the stream.
    async fn share(
        &self,
        connection: &Connection,
        session: &OwnedObjectPath,
        app_id: &str,
        selection: Selection,
        cancel: &Cancel,
    ) -> Answer {
        let (types, persist) = (selection.types & self.types, selection.persist);
        let pointer = selection.pointer;
        let (app, cancelled) = (app_name(app_id), cancel.channel());
        let choose = move || choose_source(&app, types, &selection, cancelled);
        let chosen = unblock("picker", choose).await;
        let Some((source, remember)) = chosen.map_err(|error| error.to_string())?? else {
            return Ok(None);
        };

        let (sender, receiver) = oneshot::channel();
        let (bus, sessions, path) = (connection.clone(), self.sessions.clone(), session.clone());
        let ended = move || {
            if let Err(error) = zbus::block_on(close_session(&bus, &sessions, &path)) {
                tracing::debug!("cannot tell that sharing ended: {error}");
            }
        };
        let started = move |started| sender.send(started);
        let cast = cast::start(source.clone(), pointer, started, ended);
        let cast = cast.map_err(|error| error.to_string())?;
        // If the session ends meanwhile, so does the stream.
        self.sessions.change(session, |session| {
            session._cast = Some(cast);
            Ok(())
        })?;
        let started = receiver.await.ok_or("the stream ended early")??;

        let mut results = Results::from([("streams", describe(&source, started))]);
        let persist = if remember { persist } else { Persist::No };
        results.insert("persist_mode", Variant::U32(persist as u32));
        if persist != Persist::No {
            results.insert("restore_data", Variant::Structure(source.to_data()));
        }
        Ok(Some(results))
    }
}

/// A stream, in the form of the portal.
fn describe(source: &Source, started: Started) -> Variant<'static> {
    let mut stream = HashMap::from([("source_type", Variant::U32(source.kind()))]);
    if let Some(area) = started.area {
        stream.insert("position", Variant::from((area.x, area.y)));
        stream.insert("size", Variant::from((area.width, area.height)));
    }
    if let Some(serial) = started.serial {
        stream.insert("pipewire-serial", Variant::U64(serial));
    }
    Variant::from(vec![(started.node, stream)])
}

/// How to call a program that wants something. Many have no ID.
fn app_name(app_id: &str) -> String {
    let name = markup::clean(app_id, LONGEST_NAME).replace('\n', " ");
    if name.is_empty() {
        "An unknown program".into()
    } else {
        name
    }
}

/// Returns what to share, and whether to remember it. `None` if the user refused.
fn choose_source(
    app: &str,
    types: u32,
    selection: &Selection,
    cancel: channel::Channel<()>,
) -> Result<Option<(Source, bool)>, String> {
    let capturer = Capturer::connect().map_err(|error| error.to_string())?;
    let mut choices = Vec::new();
    if types & MONITOR != 0 {
        choices.extend(capturer.outputs().into_iter().filter_map(|output| {
            let description = output.description.unwrap_or_default();
            let item = Item {
                title: format!("Screen {}", output.name.as_deref()?),
                detail: description.clone(),
            };
            let name = output.name?;
            Some((Source::Output { name, description }, item))
        }));
    }
    if types & WINDOW != 0 {
        let windows = capturer.windows().map_err(|error| error.to_string())?;
        choices.extend(windows.into_iter().map(|window| {
            let item = window_item(&window.title, &window.app_id);
            let source = Source::Window {
                identifier: window.identifier,
                app_id: window.app_id,
            };
            (source, item)
        }));
    }
    drop(capturer);

    let (mut sources, items): (Vec<_>, Vec<_>) = choices.into_iter().unzip();
    if let Some(restore) = &selection.restore
        && sources.contains(restore)
    {
        tracing::info!("{app} may share {restore:?} again");
        return Ok(Some((restore.clone(), true)));
    }
    if sources.is_empty() {
        return Err("there is nothing to share".into());
    }
    let tick = match selection.persist {
        Persist::No => None,
        // Browsers ask twice in a row, and this answers the second time.
        Persist::Running => Some(("Allow this again until the program ends".into(), true)),
        Persist::Always => Some(("Always allow this, without asking".into(), false)),
    };
    let question = Question {
        title: format!("{app} wants to share the screen"),
        items,
        tick,
    };
    let answer = picker::ask(question, cancel)?;
    Ok(answer.map(|answer| (sources.swap_remove(answer.item), answer.ticked)))
}

fn window_item(title: &str, app_id: &str) -> Item {
    let title = if title.trim().is_empty() {
        app_id
    } else {
        title
    };
    Item {
        title: title.into(),
        detail: app_id.into(),
    }
}

struct Screenshot {
    /// What the compositor can capture.
    types: u32,
}

#[interface(name = "org.freedesktop.impl.portal.Screenshot")]
impl Screenshot {
    #[zbus(out_args("response", "results"))]
    async fn screenshot(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        _parent_window: String,
        options: Options<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let answer = match Shot::read(&options) {
            Ok(shot) => {
                let cancel = Cancel::default();
                let (app, targets, stop) = (app_name(&app_id), self.targets(), cancel.clone());
                let take = async {
                    let take = move || take_shot(&app, shot, targets, &stop);
                    let path = unblock("screenshot", take).await;
                    let path = path.map_err(|error| error.to_string())??;
                    let uri = path.map(|path| Variant::from(screenshot::uri(&path)));
                    Ok(uri.map(|uri| Results::from([("uri", uri)])))
                };
                while_open(server, &handle, &cancel, take).await
            }
            Err(message) => Err(message),
        };
        respond("take a screenshot", answer)
    }

    #[zbus(out_args("response", "results"))]
    async fn pick_color(
        &self,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        _options: Options<'_>,
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, Results) {
        let cancel = Cancel::default();
        let cancelled = cancel.channel();
        let pick = async {
            let pick = move || {
                let mut capturer = Capturer::connect().map_err(|error| error.to_string())?;
                let shots = screenshot::shots(&mut capturer).map_err(|error| error.to_string())?;
                color::pick(shots, cancelled)
            };
            let color = unblock("color", pick).await;
            let color = color.map_err(|error| error.to_string())??;
            Ok(color.map(|color| {
                let [r, g, b] = color.map(|part| f64::from(part) / 255.0);
                Results::from([("color", Variant::from((r, g, b)))])
            }))
        };
        let answer = while_open(server, &handle, &cancel, pick).await;
        respond("pick a colour", answer)
    }

    #[zbus(property)]
    fn available_targets(&self) -> u32 {
        self.targets()
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        3
    }
}

impl Screenshot {
    fn targets(&self) -> u32 {
        let mut targets = 0;
        if self.types & MONITOR != 0 {
            targets |= TARGET_SCREEN;
            if screenshot::has_selector() {
                targets |= TARGET_AREA;
            }
        }
        if self.types & WINDOW != 0 {
            targets |= TARGET_WINDOW;
        }
        targets
    }
}

/// Something in the list for screenshots.
enum Target {
    Everything,
    Area,
    /// The position in the list of outputs.
    Output(usize),
    Window(usize),
}

/// Returns the file. `None` if the user refused.
fn take_shot(
    app: &str,
    shot: Shot,
    available: u32,
    cancel: &Cancel,
) -> Result<Option<std::path::PathBuf>, String> {
    let text = |error: Box<dyn std::error::Error>| error.to_string();
    let area = || screenshot::area(|process| cancel.set(move || process.stop())).map_err(text);
    let asked = match shot {
        Shot::Everything => None,
        Shot::Area => return area(),
        Shot::Ask(targets) => Some(targets & available),
    };
    let mut capturer = Capturer::connect().map_err(|error| error.to_string())?;
    let Some(targets) = asked else {
        let picture = screenshot::everything(&mut capturer).map_err(text)?;
        return screenshot::save(&picture).map(Some).map_err(text);
    };

    let outputs = capturer.outputs();
    let mut choices = Vec::new();
    let item = |title: &str, detail: &str| Item {
        title: title.into(),
        detail: detail.into(),
    };
    if targets & TARGET_SCREEN != 0 {
        if outputs.len() > 1 {
            choices.push((Target::Everything, item("All screens", "")));
        }
        for (index, output) in outputs.iter().enumerate() {
            let title = format!("Screen {}", screenshot::output_name(output));
            let detail = output.description.as_deref().unwrap_or_default();
            choices.push((Target::Output(index), item(&title, detail)));
        }
    }
    if targets & TARGET_AREA != 0 {
        choices.push((Target::Area, item("Select an area", "")));
    }
    let mut windows = Vec::new();
    if targets & TARGET_WINDOW != 0 {
        windows = capturer.windows().map_err(|error| error.to_string())?;
        for (index, window) in windows.iter().enumerate() {
            let item = window_item(&window.title, &window.app_id);
            choices.push((Target::Window(index), item));
        }
    }
    if choices.is_empty() {
        return Err("there is nothing to take a picture of".into());
    }
    let (mut targets, items): (Vec<_>, Vec<_>) = choices.into_iter().unzip();
    let question = Question {
        title: format!("{app} wants to take a screenshot"),
        items,
        tick: None,
    };
    let Some(answer) = picker::ask(question, cancel.channel())? else {
        return Ok(None);
    };
    std::thread::sleep(FADE);
    if cancel.is_done() {
        return Ok(None);
    }
    let picture = match targets.swap_remove(answer.item) {
        Target::Area => return area(),
        Target::Everything => screenshot::everything(&mut capturer),
        Target::Output(index) => screenshot::one(&mut capturer, Captured::Output(&outputs[index])),
        Target::Window(index) => screenshot::one(&mut capturer, Captured::Window(&windows[index])),
    };
    let path = screenshot::save(&picture.map_err(text)?);
    path.map(Some).map_err(text)
}

/// Offers everything on the session bus. `types` is what the compositor can
/// capture.
pub fn start(types: u32) -> Result<Service, String> {
    let sessions = Arc::new(Sessions::default());
    let screen_cast = ScreenCast {
        sessions: sessions.clone(),
        types,
    };
    let start = async {
        let connection = connection::Builder::session()
            .serve_at(PATH, screen_cast)
            .serve_at(PATH, Screenshot { types })
            .build()
            .await?;
        // Neither take the name from another program, nor let one take it.
        let flags = RequestNameFlags::DO_NOT_QUEUE;
        connection.request_name_with_flags(NAME, flags).await?;
        Ok(connection)
    };
    let connection = zbus::block_on(start).map_err(|error| match error {
        zbus::Error::NameTaken => "it is already running".into(),
        error => format!("cannot offer the portal on the session D-Bus: {error}"),
    })?;
    Ok(Service {
        connection,
        sessions,
    })
}

pub struct Service {
    connection: Connection,
    sessions: Arc<Sessions>,
}

impl Service {
    /// Ends the sessions of programs that are gone. Returns when the bus is.
    pub fn watch(self) {
        if let Err(error) = zbus::block_on(self.follow_names()) {
            tracing::warn!("cannot see when the portal ends: {error}");
            zbus::block_on(self.connection.closed());
        }
    }

    async fn follow_names(&self) -> zbus::Result<()> {
        let bus = DBusProxy::new(&self.connection).await?;
        let mut changes = pin!(bus.receive_name_owner_changed().await?);
        while let Some(change) = poll_fn(|context| changes.as_mut().poll_next(context)).await {
            let change = change.args()?;
            // Only connections matter, and they never change their owner.
            let BusName::Unique(name) = change.name() else {
                continue;
            };
            if change.new_owner().is_some() {
                continue;
            }
            for path in self.sessions.of(name.as_str()) {
                tracing::info!("the program that used {path} is gone");
                close_session(&self.connection, &self.sessions, &path).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn cancels_once_and_also_late() {
        let count = Arc::new(AtomicU32::new(0));
        let cancel = Cancel::default();
        let add = |amount| {
            let count = count.clone();
            move || {
                count.fetch_add(amount, Ordering::Relaxed);
            }
        };
        cancel.set(add(1));
        cancel.set(add(10));
        cancel.cancel();
        cancel.cancel();
        assert_eq!(count.load(Ordering::Relaxed), 10);
        cancel.set(add(100));
        assert_eq!(count.load(Ordering::Relaxed), 110);
        assert!(cancel.is_done());
    }

    #[test]
    fn names_programs() {
        assert_eq!(app_name("org.mozilla.firefox"), "org.mozilla.firefox");
        assert_eq!(app_name(" \n"), "An unknown program");
        assert_eq!(app_name("a\nb"), "a b");
        assert_eq!(app_name(&"x".repeat(500)).len(), LONGEST_NAME);
        assert_eq!(window_item(" ", "kitty").title, "kitty");
    }
}
