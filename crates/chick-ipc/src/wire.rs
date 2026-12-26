//! Framing: one JSON value on each line.

use std::io::{self, ErrorKind, Read};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// The limit for [`Lines`] that the window manager should use for requests.
pub const MAX_REQUEST: usize = 64 * 1024;

/// The JSON of a message, with the line break after it.
pub fn encode<T: Serialize>(message: &T) -> serde_json::Result<String> {
    // Line breaks inside strings are escaped, so this is always one line.
    let mut line = serde_json::to_string(message)?;
    line.push('\n');
    Ok(line)
}

/// Reads a message from a line.
pub fn decode<T: DeserializeOwned>(line: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice(line)
}

/// Splits a stream into lines. Unlike `BufRead::read_line`, it can go on after
/// a read that would block, and it limits the length of a line.
#[derive(Debug)]
pub struct Lines {
    buffer: Vec<u8>,
    /// The start of `buffer` that is known to have no line break.
    searched: usize,
    limit: usize,
}

impl Lines {
    /// Lines longer than about `limit` bytes are an error.
    pub fn new(limit: usize) -> Self {
        Self {
            buffer: Vec::new(),
            searched: 0,
            limit,
        }
    }

    /// The next line, without its line break. Only reads from `source` if there
    /// is no complete line left from an earlier read. `None` at the end.
    ///
    /// If `source` does not block, call this until it gives `WouldBlock`. Lines
    /// that were already read do not make the file descriptor readable again.
    ///
    /// A line that is too long gives `InvalidData`. The stream is of no use
    /// after that.
    pub fn next(&mut self, mut source: impl Read) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(line) = self.take_line() {
                return Ok(Some(line));
            }
            if self.buffer.len() > self.limit {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("a message is longer than {} bytes", self.limit),
                ));
            }
            let mut chunk = [0; 4096];
            match source.read(&mut chunk) {
                Ok(0) => return Ok(None),
                Ok(count) => self.buffer.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn take_line(&mut self) -> Option<Vec<u8>> {
        let unsearched = &self.buffer[self.searched..];
        let Some(offset) = unsearched.iter().position(|&byte| byte == b'\n') else {
            self.searched = self.buffer.len();
            return None;
        };
        let end = self.searched + offset;
        let mut line: Vec<u8> = self.buffer.drain(..=end).collect();
        line.pop();
        self.searched = 0;
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Gives one part for each read. An empty part means "would block".
    struct Parts(VecDeque<&'static str>);

    impl Read for Parts {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            match self.0.pop_front() {
                None => Ok(0),
                Some("") => Err(ErrorKind::WouldBlock.into()),
                Some(part) => part.as_bytes().read(buffer),
            }
        }
    }

    fn parts<const N: usize>(parts: [&'static str; N]) -> Parts {
        Parts(parts.into())
    }

    #[test]
    fn splits_and_joins_reads() {
        let mut source = parts(["one\ntwo\nth", "r", "ee\n", "unfinished"]);
        let mut lines = Lines::new(100);
        for expected in ["one", "two", "three"] {
            let line = lines.next(&mut source).unwrap().unwrap();
            assert_eq!(line, expected.as_bytes());
        }
        assert_eq!(lines.next(&mut source).unwrap(), None);
    }

    #[test]
    fn goes_on_after_a_read_that_would_block() {
        let mut source = parts(["ha", "", "lf\n"]);
        let mut lines = Lines::new(100);
        let error = lines.next(&mut source).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        assert_eq!(lines.next(&mut source).unwrap().unwrap(), b"half");
    }

    #[test]
    fn limits_the_length_of_a_line() {
        let error = Lines::new(10_000).next(io::repeat(b'x')).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }

    #[test]
    fn encodes_one_line() {
        assert_eq!(encode(&"a\nb").unwrap(), "\"a\\nb\"\n");
    }
}
