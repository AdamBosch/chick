//! The side of the programs that control or watch the window manager.

use std::io::{self, ErrorKind, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use chick_common::paths::PathError;
use serde::de::DeserializeOwned;

use crate::action::Action;
use crate::message::{
    Event, EventKind, Hello, Output, Reply, Request, Response, Window, Workspace,
};
use crate::wire::{Lines, decode, encode};
use crate::{PROTOCOL, socket_path};

/// How long to wait for the window manager, so that no program hangs with it.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Far more than a real list of windows. Only guards against endless lines.
const MAX_REPLY: usize = 16 * 1024 * 1024;

/// Talking to the window manager failed. The message is meant for the user.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(transparent)]
    Path(#[from] PathError),
    /// Also when another compositor is running. Programs that only use some
    /// extras of chick-wm should then go on without them.
    #[error("chick-wm is not running")]
    NotRunning,
    #[error("chick-wm uses version {0} of the protocol, but this program uses version {PROTOCOL}")]
    Protocol(u32),
    /// The window manager understood the request, but could not do it.
    #[error("{0}")]
    Refused(String),
    #[error("chick-wm closed the connection")]
    Closed,
    #[error("chick-wm does not respond")]
    TimedOut,
    #[error("cannot talk to chick-wm: {0}")]
    Io(io::Error),
    #[error("chick-wm sent something unexpected: {0}")]
    Unexpected(String),
}

impl From<io::Error> for ClientError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            ErrorKind::BrokenPipe | ErrorKind::ConnectionReset => Self::Closed,
            // Which of the two depends on the system.
            ErrorKind::WouldBlock | ErrorKind::TimedOut => Self::TimedOut,
            _ => Self::Io(error),
        }
    }
}

/// A connection for requests. Calls block until the reply is there.
///
/// After any error other than [`ClientError::Refused`], the connection is
/// closed, and a new one is needed.
#[derive(Debug)]
pub struct Client {
    connection: Connection,
    server: Hello,
}

impl Client {
    /// Connects to the window manager of this session, from `WAYLAND_DISPLAY`.
    pub fn connect() -> Result<Self, ClientError> {
        let display = std::env::var_os("WAYLAND_DISPLAY").unwrap_or_default();
        Self::connect_to(&socket_path(&display)?)
    }

    /// Like [`Client::connect`], for a specific socket.
    pub fn connect_to(path: &Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(path).map_err(|error| match error.kind() {
            // The socket stays behind after a crash, and then refuses.
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => ClientError::NotRunning,
            _ => ClientError::Io(error),
        })?;
        Self::from_stream(stream)
    }

    /// For a stream that is already connected, such as in tests.
    pub fn from_stream(stream: UnixStream) -> Result<Self, ClientError> {
        Self::with_timeout(stream, TIMEOUT)
    }

    fn with_timeout(stream: UnixStream, timeout: Duration) -> Result<Self, ClientError> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let mut connection = Connection {
            stream,
            lines: Lines::new(MAX_REPLY),
        };
        let server: Hello = connection.receive()?;
        if server.protocol != PROTOCOL {
            return Err(ClientError::Protocol(server.protocol));
        }
        Ok(Self { connection, server })
    }

    /// What the window manager said about itself.
    pub fn server(&self) -> &Hello {
        &self.server
    }

    pub fn outputs(&mut self) -> Result<Vec<Output>, ClientError> {
        match self.request(&Request::Outputs)? {
            Response::Outputs(outputs) => Ok(outputs),
            other => Err(self.unexpected(&other)),
        }
    }

    pub fn workspaces(&mut self) -> Result<Vec<Workspace>, ClientError> {
        match self.request(&Request::Workspaces)? {
            Response::Workspaces(workspaces) => Ok(workspaces),
            other => Err(self.unexpected(&other)),
        }
    }

    pub fn windows(&mut self) -> Result<Vec<Window>, ClientError> {
        match self.request(&Request::Windows)? {
            Response::Windows(windows) => Ok(windows),
            other => Err(self.unexpected(&other)),
        }
    }

    pub fn dispatch(&mut self, action: &Action) -> Result<(), ClientError> {
        self.request_done(&Request::Dispatch(action.clone()))
    }

    /// Turns this into a connection for events. For more requests, open
    /// another one.
    pub fn subscribe(mut self, kinds: &[EventKind]) -> Result<Events, ClientError> {
        self.request_done(&Request::Subscribe(kinds.to_vec()))?;
        // It may take hours until the next event.
        self.connection.stream.set_read_timeout(None)?;
        Ok(Events {
            connection: self.connection,
        })
    }

    fn request_done(&mut self, request: &Request) -> Result<(), ClientError> {
        match self.request(request)? {
            Response::Done => Ok(()),
            other => Err(self.unexpected(&other)),
        }
    }

    fn request(&mut self, request: &Request) -> Result<Response, ClientError> {
        let reply = self
            .connection
            .send(request)
            .and_then(|()| self.connection.receive());
        match reply {
            Ok(Reply::Ok(response)) => Ok(response),
            Ok(Reply::Error(message)) => Err(ClientError::Refused(message)),
            Err(error) => {
                self.connection.close();
                Err(error)
            }
        }
    }

    fn unexpected(&self, response: &Response) -> ClientError {
        self.connection.close();
        ClientError::Unexpected(format!("{response:?}"))
    }
}

/// A connection that receives events.
///
/// In an event loop, wait until its file descriptor is readable, then call
/// [`Events::poll`] until it gives `None`.
#[derive(Debug)]
pub struct Events {
    connection: Connection,
}

impl Events {
    /// Waits for the next event.
    pub fn wait(&mut self) -> Result<Event, ClientError> {
        self.connection.stream.set_nonblocking(false)?;
        self.connection.receive()
    }

    /// The next event, or `None` if there is none yet. Never blocks.
    ///
    /// Call it once directly after subscribing too: the first events may have
    /// been read together with the reply, and then the file descriptor does not
    /// become readable for them.
    pub fn poll(&mut self) -> Result<Option<Event>, ClientError> {
        self.connection.stream.set_nonblocking(true)?;
        match self.connection.receive() {
            Ok(event) => Ok(Some(event)),
            // Here it only means that there is nothing to read.
            Err(ClientError::TimedOut) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl AsFd for Events {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.connection.stream.as_fd()
    }
}

#[derive(Debug)]
struct Connection {
    stream: UnixStream,
    lines: Lines,
}

impl Connection {
    fn send(&mut self, request: &Request) -> Result<(), ClientError> {
        let line = encode(request).map_err(|error| ClientError::Io(error.into()))?;
        Ok(self.stream.write_all(line.as_bytes())?)
    }

    fn receive<T: DeserializeOwned>(&mut self) -> Result<T, ClientError> {
        let line = self.lines.next(&self.stream)?.ok_or(ClientError::Closed)?;
        decode(&line).map_err(|error| ClientError::Unexpected(error.to_string()))
    }

    /// Otherwise a late reply would be taken for that to the next request.
    fn close(&self) {
        // It only fails if the connection is closed already.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_reply_is_not_used_for_the_next_request() {
        let (stream, mut server) = UnixStream::pair().unwrap();
        let hello = Hello {
            protocol: PROTOCOL,
            version: "test".into(),
        };
        let hello = encode(&hello).unwrap();
        server.write_all(hello.as_bytes()).unwrap();
        let mut client = Client::with_timeout(stream, Duration::from_millis(20)).unwrap();

        let error = client.outputs().unwrap_err();
        assert!(matches!(error, ClientError::TimedOut), "{error:?}");
        // Fails, because the client closed its end.
        let _ = server.write_all(b"{\"ok\":{\"outputs\":[]}}\n");
        let error = client.outputs().unwrap_err();
        assert!(matches!(error, ClientError::Closed), "{error:?}");
    }

    #[test]
    fn a_silent_server_times_out() {
        let (stream, _server) = UnixStream::pair().unwrap();
        let error = Client::with_timeout(stream, Duration::from_millis(20)).unwrap_err();
        assert!(matches!(error, ClientError::TimedOut), "{error:?}");
    }
}
