//! The messages between the login screen, the daemon and its workers.
//!
//! Each is one packet: the version, a number for the kind, and its texts, each after its
//! length in two bytes. The socket keeps packets apart, so nobody has to deal with
//! half a message. All memory that a password passes through is cleared.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use chick_common::password::Password;
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketAddrUnix, SocketFlags, SocketType, bind, connect,
    listen, recv, send, socket_with, socketpair,
};
use zeroize::Zeroizing;

/// Increase it with every change to a message: after an update, an old daemon can meet a
/// new login screen.
const VERSION: u8 = 1;
/// More than a user name, a password and a session need.
const LARGEST: usize = 2048;
/// Longer texts for the user are cut off, in characters.
const LONGEST_TEXT: usize = 300;

const FLAGS: SocketFlags = SocketFlags::CLOEXEC.union(SocketFlags::NONBLOCK);

/// From the login screen, which the daemon does not trust.
#[derive(PartialEq)]
pub enum ToDaemon {
    /// Always the first one.
    Hello,
    Login(Login),
    PowerOff,
    Reboot,
}

/// Has no `Debug`, like the password.
pub struct Login {
    pub user: String,
    pub password: Password,
    /// The ID of a session file.
    pub session: String,
}

/// From the daemon to the login screen.
#[derive(Debug, PartialEq)]
pub enum ToScreen {
    Welcome {
        /// From the last login. Can be empty, like the session.
        user: String,
        session: String,
        /// Something to tell the user, or empty.
        notice: String,
    },
    /// With the reason.
    Refused(String),
    /// The login screen will be ended now.
    Accepted,
}

/// From the daemon to a worker. It sees only one of the first two, as the first message.
#[derive(PartialEq)]
pub enum ToWorker {
    /// Check a password. `session` is not used yet.
    Login(Login),
    /// Open a session for the login screen.
    Screen,
    /// Start this session, after a password was accepted.
    Open(String),
    /// End everything.
    Stop,
}

/// From a worker to the daemon.
#[derive(Debug, PartialEq)]
pub enum FromWorker {
    /// With the reason, for the user.
    Refused(String),
    /// With the name of the user, which PAM can change.
    Accepted(String),
    /// The session is over. What went wrong, or empty.
    Ended(String),
}

impl PartialEq for Login {
    fn eq(&self, other: &Self) -> bool {
        // Only for tests, so it does not matter how long it takes.
        (&self.user, &self.session, self.password.as_bytes())
            == (&other.user, &other.session, other.password.as_bytes())
    }
}

/// The other side is gone or cannot be understood. In both cases, there is nothing left
/// to talk about.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("the other side closed the connection")]
    Closed,
    #[error("the other side has version {0} of the messages, not {VERSION}")]
    Version(u8),
    #[error("got a message that makes no sense")]
    Invalid,
    #[error("a message is too long")]
    TooLong,
    #[error("the connection failed: {0}")]
    Io(#[from] io::Error),
}

pub trait Message: Sized {
    fn write(&self, writer: &mut Writer);
    /// `None` if it makes no sense.
    fn read(reader: &mut Reader) -> Option<Self>;
}

/// One end of a connection. It never blocks: use [`wait`](crate::wait::wait) before
/// receiving. If the other side does not read, sending fails.
pub struct Channel(OwnedFd);

impl AsFd for Channel {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl From<OwnedFd> for Channel {
    /// The socket must be one from this module.
    fn from(fd: OwnedFd) -> Self {
        Self(fd)
    }
}

impl From<Channel> for OwnedFd {
    fn from(channel: Channel) -> Self {
        channel.0
    }
}

/// A socket at a path, for [`Channel::accept`].
pub fn listen_at(path: &Path) -> io::Result<OwnedFd> {
    let socket = socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, FLAGS, None)?;
    bind(&socket, &SocketAddrUnix::new(path)?)?;
    listen(&socket, 4)?;
    Ok(socket)
}

impl Channel {
    pub fn pair() -> io::Result<(Self, Self)> {
        let (one, other) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, FLAGS, None)?;
        Ok((Self(one), Self(other)))
    }

    pub fn connect(path: &Path) -> io::Result<Self> {
        let socket = socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, FLAGS, None)?;
        connect(&socket, &SocketAddrUnix::new(path)?)?;
        Ok(Self(socket))
    }

    /// Takes a connection to a socket from [`listen_at`], if one is waiting.
    pub fn accept(listener: &OwnedFd) -> io::Result<Option<Self>> {
        match rustix::net::accept_with(listener, FLAGS) {
            Ok(socket) => Ok(Some(Self(socket))),
            Err(Errno::WOULDBLOCK | Errno::CONNABORTED | Errno::INTR) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn send<M: Message>(&self, message: &M) -> Result<(), ChannelError> {
        // Never grows, because that would leave copies behind.
        let mut writer = Writer {
            packet: Zeroizing::new(Vec::with_capacity(LARGEST)),
            too_long: false,
        };
        writer.packet.push(VERSION);
        message.write(&mut writer);
        if writer.too_long {
            return Err(ChannelError::TooLong);
        }
        loop {
            match send(&self.0, &writer.packet, SendFlags::NOSIGNAL) {
                Ok(_) => return Ok(()),
                Err(Errno::INTR) => {}
                Err(Errno::PIPE | Errno::CONNRESET) => return Err(ChannelError::Closed),
                Err(error) => return Err(ChannelError::Io(error.into())),
            }
        }
    }

    /// `None` if there is no message yet.
    pub fn receive<M: Message>(&self) -> Result<Option<M>, ChannelError> {
        let mut packet = Zeroizing::new(vec![0; LARGEST]);
        let (length, whole) = match recv(&self.0, &mut packet[..], RecvFlags::TRUNC) {
            Ok(lengths) => lengths,
            Err(Errno::WOULDBLOCK | Errno::INTR) => return Ok(None),
            Err(Errno::CONNRESET) => return Err(ChannelError::Closed),
            Err(error) => return Err(ChannelError::Io(error.into())),
        };
        if whole > length {
            return Err(ChannelError::TooLong);
        }
        match packet[..length] {
            [] => Err(ChannelError::Closed),
            [VERSION, ref rest @ ..] => {
                let mut reader = Reader(rest);
                let message = M::read(&mut reader).filter(|_| reader.0.is_empty());
                message.map(Some).ok_or(ChannelError::Invalid)
            }
            [version, ..] => Err(ChannelError::Version(version)),
        }
    }
}

pub struct Writer {
    packet: Zeroizing<Vec<u8>>,
    too_long: bool,
}

impl Writer {
    fn kind(&mut self, kind: u8) {
        self.packet.push(kind);
    }

    fn bytes(&mut self, bytes: &[u8]) {
        match u16::try_from(bytes.len()) {
            Ok(length) if self.packet.len() + 2 + bytes.len() <= LARGEST => {
                self.packet.extend_from_slice(&length.to_be_bytes());
                self.packet.extend_from_slice(bytes);
            }
            _ => self.too_long = true,
        }
    }

    /// For the user, so a part is better than nothing.
    fn text(&mut self, text: &str) {
        let end = text.char_indices().nth(LONGEST_TEXT);
        self.bytes(&text.as_bytes()[..end.map_or(text.len(), |(end, _)| end)]);
    }

    fn login(&mut self, login: &Login) {
        self.bytes(login.user.as_bytes());
        self.bytes(login.password.as_bytes());
        self.bytes(login.session.as_bytes());
    }
}

pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn kind(&mut self) -> Option<u8> {
        let (&kind, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(kind)
    }

    /// Without control characters: these texts end up in logs, on the screen and in the
    /// C library, where a zero would cut them off.
    fn str(&mut self) -> Option<&'a str> {
        let (length, rest) = self.0.split_first_chunk()?;
        let (bytes, rest) = rest.split_at_checked(u16::from_be_bytes(*length).into())?;
        self.0 = rest;
        let text = str::from_utf8(bytes).ok()?;
        (!text.contains(char::is_control)).then_some(text)
    }

    fn string(&mut self) -> Option<String> {
        self.str().map(str::to_owned)
    }

    fn login(&mut self) -> Option<Login> {
        let user = self.string()?;
        let mut password = Password::new();
        password.push(self.str()?).then_some(())?;
        let session = self.string()?;
        Some(Login {
            user,
            password,
            session,
        })
    }
}

impl Message for ToDaemon {
    fn write(&self, writer: &mut Writer) {
        match self {
            Self::Hello => writer.kind(0),
            Self::Login(login) => {
                writer.kind(1);
                writer.login(login);
            }
            Self::PowerOff => writer.kind(2),
            Self::Reboot => writer.kind(3),
        }
    }

    fn read(reader: &mut Reader) -> Option<Self> {
        Some(match reader.kind()? {
            0 => Self::Hello,
            1 => Self::Login(reader.login()?),
            2 => Self::PowerOff,
            3 => Self::Reboot,
            _ => return None,
        })
    }
}

impl Message for ToScreen {
    fn write(&self, writer: &mut Writer) {
        match self {
            Self::Welcome {
                user,
                session,
                notice,
            } => {
                writer.kind(0);
                writer.text(user);
                writer.text(session);
                writer.text(&one_line(notice));
            }
            Self::Refused(reason) => {
                writer.kind(1);
                writer.text(&one_line(reason));
            }
            Self::Accepted => writer.kind(2),
        }
    }

    fn read(reader: &mut Reader) -> Option<Self> {
        Some(match reader.kind()? {
            0 => Self::Welcome {
                user: reader.string()?,
                session: reader.string()?,
                notice: reader.string()?,
            },
            1 => Self::Refused(reader.string()?),
            2 => Self::Accepted,
            _ => return None,
        })
    }
}

impl Message for ToWorker {
    fn write(&self, writer: &mut Writer) {
        match self {
            Self::Login(login) => {
                writer.kind(0);
                writer.login(login);
            }
            Self::Screen => writer.kind(1),
            Self::Open(session) => {
                writer.kind(2);
                writer.bytes(session.as_bytes());
            }
            Self::Stop => writer.kind(3),
        }
    }

    fn read(reader: &mut Reader) -> Option<Self> {
        Some(match reader.kind()? {
            0 => Self::Login(reader.login()?),
            1 => Self::Screen,
            2 => Self::Open(reader.string()?),
            3 => Self::Stop,
            _ => return None,
        })
    }
}

impl Message for FromWorker {
    fn write(&self, writer: &mut Writer) {
        let (kind, text) = match self {
            Self::Refused(reason) => (0, reason),
            Self::Accepted(user) => (1, user),
            Self::Ended(problem) => (2, problem),
        };
        writer.kind(kind);
        writer.text(&one_line(text));
    }

    fn read(reader: &mut Reader) -> Option<Self> {
        let kind = reader.kind()?;
        let text = reader.string()?;
        Some(match kind {
            0 => Self::Refused(text),
            1 => Self::Accepted(text),
            2 => Self::Ended(text),
            _ => return None,
        })
    }
}

/// PAM modules can send texts with several lines.
fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(password: &str) -> Login {
        let mut typed = Password::new();
        assert!(typed.push(password));
        Login {
            user: "anna".into(),
            password: typed,
            session: "chick".into(),
        }
    }

    /// Sends raw bytes and reads them as a message.
    fn raw(bytes: &[u8]) -> Result<Option<ToDaemon>, ChannelError> {
        let (one, other) = Channel::pair().unwrap();
        send(&one.0, bytes, SendFlags::empty()).unwrap();
        other.receive()
    }

    fn arrives<M: Message + PartialEq>(messages: &[M]) {
        let (one, other) = Channel::pair().unwrap();
        for message in messages {
            one.send(message).unwrap();
        }
        for message in messages {
            assert!(other.receive::<M>().unwrap().as_ref() == Some(message));
        }
        assert!(other.receive::<M>().unwrap().is_none());
        drop(one);
        assert!(matches!(other.receive::<M>(), Err(ChannelError::Closed)));
    }

    #[test]
    fn all_messages_arrive() {
        arrives(&[
            ToDaemon::Hello,
            ToDaemon::Login(login("påss 🐤")),
            ToDaemon::Login(login(&"x".repeat(511))),
            ToDaemon::PowerOff,
            ToDaemon::Reboot,
        ]);
        arrives(&[
            ToScreen::Welcome {
                user: "anna".into(),
                session: String::new(),
                notice: "hello".into(),
            },
            ToScreen::Refused("Wrong password".into()),
            ToScreen::Accepted,
        ]);
        arrives(&[
            ToWorker::Login(login("")),
            ToWorker::Screen,
            ToWorker::Open("chick".into()),
            ToWorker::Stop,
        ]);
        arrives(&[
            FromWorker::Refused("no".into()),
            FromWorker::Accepted("anna".into()),
            FromWorker::Ended(String::new()),
        ]);
    }

    #[test]
    fn long_and_odd_texts_are_made_to_fit() {
        let (one, other) = Channel::pair().unwrap();
        let text = "å\n".repeat(5000);
        one.send(&ToScreen::Refused(text)).unwrap();
        let expected = "å ".repeat(LONGEST_TEXT / 2);
        assert_eq!(other.receive().unwrap(), Some(ToScreen::Refused(expected)));
    }

    #[test]
    fn a_long_name_is_an_error() {
        let (one, _other) = Channel::pair().unwrap();
        for length in [LARGEST, 70_000] {
            let user = "x".repeat(length);
            let login = Login { user, ..login("a") };
            let result = one.send(&ToDaemon::Login(login));
            assert!(matches!(result, Err(ChannelError::TooLong)));
        }
    }

    #[test]
    fn refuses_nonsense() {
        assert!(matches!(raw(&[VERSION, 0]), Ok(Some(ToDaemon::Hello))));
        assert!(matches!(raw(&[9, 0]), Err(ChannelError::Version(9))));
        let too_long = vec![VERSION; LARGEST + 1];
        assert!(matches!(raw(&too_long), Err(ChannelError::TooLong)));

        let login = |user: &[u8], password: &[u8]| {
            let mut bytes = vec![VERSION, 1];
            for text in [user, password, b"chick"] {
                bytes.extend((text.len() as u16).to_be_bytes());
                bytes.extend(text);
            }
            bytes
        };
        assert!(raw(&login(b"anna", b"secret")).is_ok());
        for bad in [
            vec![VERSION],
            vec![VERSION, 200],
            // More than one message.
            vec![VERSION, 0, 0],
            // Lengths that are cut off, or longer than the message.
            vec![VERSION, 1],
            vec![VERSION, 1, 0],
            vec![VERSION, 1, 0xff, 0xff, b'a'],
            login(b"anna", b"secret")[..10].to_vec(),
            // A zero would hide the rest from PAM.
            login(b"anna\0b", b"secret"),
            login(b"anna", b"sec\0ret"),
            login(b"anna\n", b"secret"),
            login(b"\xff", b"secret"),
            login(b"anna", &[b'x'; 512]),
        ] {
            assert!(matches!(raw(&bad), Err(ChannelError::Invalid)), "{bad:?}");
        }
    }

    #[test]
    fn every_cut_and_changed_byte_is_survived() {
        let mut whole = vec![VERSION, 1];
        for text in ["anna", "secret", "chick"] {
            whole.extend((text.len() as u16).to_be_bytes());
            whole.extend(text.as_bytes());
        }
        for index in 0..whole.len() {
            for value in 0..=255 {
                let mut changed = whole.clone();
                changed[index] = value;
                let _ = raw(&changed);
            }
            if index > 0 {
                assert!(raw(&whole[..index]).is_err());
            }
        }
    }

    #[test]
    fn a_reader_that_does_not_read_is_no_reason_to_wait() {
        let (one, _other) = Channel::pair().unwrap();
        let failed = (0..100_000).any(|_| one.send(&ToScreen::Accepted).is_err());
        assert!(failed);
    }
}
