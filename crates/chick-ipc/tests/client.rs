//! The client against a fake window manager, which only uses this crate too.

use std::io::{ErrorKind, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use chick_ipc::{
    Action, Client, ClientError, Event, EventKind, Events, Hello, KeyboardLayout, Lines,
    MAX_REQUEST, PROTOCOL, Reply, Request, Response, Workspace, decode, encode,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

fn hello(protocol: u32) -> String {
    let version = "test".into();
    encode(&Hello { protocol, version }).unwrap()
}

fn workspace() -> Workspace {
    Workspace {
        number: 3,
        output: Some("eDP-1".into()),
        layout: "tile".into(),
        windows: 2,
        active: true,
        focused: true,
        urgent: false,
    }
}

fn layout(code: &str) -> Event {
    Event::KeyboardLayout(KeyboardLayout {
        code: code.into(),
        name: code.to_uppercase(),
    })
}

/// Answers requests until the client is gone. Returns the actions it was told.
fn serve(mut stream: UnixStream) -> Vec<Action> {
    let mut lines = Lines::new(MAX_REQUEST);
    let mut actions = Vec::new();
    stream.write_all(hello(PROTOCOL).as_bytes()).unwrap();
    while let Some(line) = lines.next(&stream).unwrap() {
        let mut answer = String::new();
        let reply = match decode(&line) {
            Ok(Request::Workspaces) => Reply::Ok(Response::Workspaces(vec![workspace()])),
            Ok(Request::Windows) => Reply::Ok(Response::Windows(Vec::new())),
            Ok(Request::Dispatch(Action::Reload)) => Reply::Error("bad config".into()),
            Ok(Request::Dispatch(action)) => {
                actions.push(action);
                Reply::Ok(Response::Done)
            }
            // A wrong answer.
            Ok(Request::Outputs) => Reply::Ok(Response::Done),
            Ok(Request::Subscribe(kinds)) => {
                // In one write with the reply, so that the client reads both at once.
                for event in [Event::Mode("default".into()), layout("us")] {
                    if kinds.contains(&event.kind()) {
                        answer += &encode(&event).unwrap();
                    }
                }
                Reply::Ok(Response::Done)
            }
            Err(error) => Reply::Error(error.to_string()),
        };
        answer.insert_str(0, &encode(&reply).unwrap());
        stream.write_all(answer.as_bytes()).unwrap();
    }
    actions
}

fn start() -> (Client, JoinHandle<Vec<Action>>) {
    let (client, server) = UnixStream::pair().unwrap();
    let server = thread::spawn(move || serve(server));
    (Client::from_stream(client).unwrap(), server)
}

/// A subscribed client, and the stream to send it events.
fn subscribed(kinds: &[EventKind]) -> (Events, UnixStream) {
    let (client, server) = UnixStream::pair().unwrap();
    let sender = server.try_clone().unwrap();
    thread::spawn(move || serve(server));
    let client = Client::from_stream(client).unwrap();
    (client.subscribe(kinds).unwrap(), sender)
}

fn send(stream: &mut UnixStream, event: &Event) {
    let line = encode(event).unwrap();
    stream.write_all(line.as_bytes()).unwrap();
}

/// Whether an event loop would wake up for it.
fn readable(events: &Events, timeout: Duration) -> bool {
    let timeout = Timespec::try_from(timeout).unwrap();
    let mut fds = [PollFd::new(events, PollFlags::IN)];
    poll(&mut fds, Some(&timeout)).unwrap() == 1
}

#[test]
fn requests_get_their_replies() {
    let (mut client, server) = start();
    assert_eq!(client.server().version, "test");
    assert_eq!(client.workspaces().unwrap(), [workspace()]);
    assert_eq!(client.windows().unwrap(), []);
    let action: Action = "move-to-workspace 3".parse().unwrap();
    client.dispatch(&action).unwrap();
    drop(client);
    assert_eq!(server.join().unwrap(), [action]);
}

#[test]
fn a_refused_request_keeps_the_connection() {
    let (mut client, _server) = start();
    let error = client.dispatch(&Action::Reload).unwrap_err();
    assert!(matches!(&error, ClientError::Refused(_)), "{error:?}");
    assert_eq!(error.to_string(), "bad config");
    assert_eq!(client.workspaces().unwrap(), [workspace()]);
}

#[test]
fn a_wrong_answer_closes_the_connection() {
    let (mut client, _server) = start();
    let error = client.outputs().unwrap_err();
    assert!(matches!(error, ClientError::Unexpected(_)), "{error:?}");
    let error = client.windows().unwrap_err();
    assert!(matches!(error, ClientError::Closed), "{error:?}");
}

#[test]
fn another_protocol_version_is_refused() {
    let (client, mut server) = UnixStream::pair().unwrap();
    server.write_all(hello(PROTOCOL + 1).as_bytes()).unwrap();
    let error = Client::from_stream(client).unwrap_err();
    assert!(matches!(error, ClientError::Protocol(2)), "{error:?}");
}

#[test]
fn waits_for_events() {
    let (mut events, mut server) = subscribed(&EventKind::ALL);
    assert_eq!(events.wait().unwrap(), Event::Mode("default".into()));
    assert_eq!(events.wait().unwrap(), layout("us"));
    let sender = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        send(&mut server, &layout("se"));
    });
    assert_eq!(events.wait().unwrap(), layout("se"));
    sender.join().unwrap();
}

#[test]
fn polls_for_events_in_an_event_loop() {
    let (mut events, mut server) = subscribed(&[EventKind::KeyboardLayout]);
    assert_eq!(events.poll().unwrap(), Some(layout("us")));
    assert_eq!(events.poll().unwrap(), None);
    assert!(!readable(&events, Duration::from_millis(20)));

    // Half an event is none yet, and is not lost.
    let line = encode(&layout("se")).unwrap();
    let (start, end) = line.split_at(10);
    server.write_all(start.as_bytes()).unwrap();
    assert!(readable(&events, Duration::from_secs(5)));
    assert_eq!(events.poll().unwrap(), None);
    server.write_all(end.as_bytes()).unwrap();
    assert!(readable(&events, Duration::from_secs(5)));
    assert_eq!(events.poll().unwrap(), Some(layout("se")));

    server.shutdown(std::net::Shutdown::Both).unwrap();
    assert!(readable(&events, Duration::from_secs(5)));
    let error = events.poll().unwrap_err();
    assert!(matches!(error, ClientError::Closed), "{error:?}");
}

#[test]
fn connects_to_a_socket_file() {
    let directory = std::env::temp_dir().join(format!("chick-ipc-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("wayland-9.sock");

    let missing = Client::connect_to(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let server = thread::spawn(move || serve(listener.accept().unwrap().0));
    let windows = Client::connect_to(&path).and_then(|mut client| client.windows());
    server.join().unwrap();
    // The listener is gone, but its file is still there, as after a crash.
    let stale = Client::connect_to(&path);
    std::fs::remove_dir_all(&directory).unwrap();

    assert_eq!(windows.unwrap(), []);
    for result in [missing, stale] {
        let error = result.unwrap_err();
        assert!(matches!(error, ClientError::NotRunning), "{error:?}");
    }
}

#[test]
fn a_bad_request_gets_an_error() {
    let (mut stream, server) = UnixStream::pair().unwrap();
    thread::spawn(move || serve(server));
    stream.write_all(b"nonsense\n\"windows\"\n").unwrap();
    let mut lines = Lines::new(MAX_REQUEST);
    let mut next = || lines.next(&stream).unwrap().unwrap();
    let _hello: Hello = decode(&next()).unwrap();
    assert!(matches!(decode(&next()).unwrap(), Reply::Error(_)));
    assert_eq!(next(), br#"{"ok":{"windows":[]}}"#);

    stream.set_nonblocking(true).unwrap();
    let error = lines.next(&stream).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
}
