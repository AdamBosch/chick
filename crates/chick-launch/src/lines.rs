//! Reads the entries for `--dmenu` from the standard input.

use std::io::{BufRead, BufReader, Read};

use crate::menu::Item;

pub struct Line {
    pub item: Item,
    /// As it came, if it is not valid text.
    pub raw: Option<Vec<u8>>,
}

/// Reads all lines and passes them on in groups, so that a slow program does
/// not hold up the window. Stops when `send` returns `false`.
pub fn read(input: impl Read, mut send: impl FnMut(Vec<Line>) -> bool) {
    let mut input = BufReader::with_capacity(1 << 16, input);
    let mut group = Vec::new();
    loop {
        let mut line = Vec::new();
        match input.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) => {
                tracing::error!("cannot read the entries: {error}");
                break;
            }
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        group.push(parse(line));
        // The next read may have to wait.
        if !input.buffer().contains(&b'\n') && !send(std::mem::take(&mut group)) {
            return;
        }
    }
    if !group.is_empty() {
        send(group);
    }
}

/// An icon can follow after `\0icon\x1f`, as in rofi and fuzzel.
fn parse(mut line: Vec<u8>) -> Line {
    let mut icon = String::new();
    if let Some(end) = line.iter().position(|&byte| byte == 0) {
        let options = String::from_utf8_lossy(&line[end + 1..]).into_owned();
        let mut options = options.split('\x1f');
        while let (Some(key), Some(value)) = (options.next(), options.next()) {
            if key == "icon" {
                icon = value.into();
            }
        }
        line.truncate(end);
    }
    let (title, raw) = match String::from_utf8(line) {
        Ok(title) => (title, None),
        Err(error) => {
            let title = String::from_utf8_lossy(error.as_bytes()).into_owned();
            (title, Some(error.into_bytes()))
        }
    };
    let item = Item {
        title,
        icon,
        ..Item::default()
    };
    Line { item, raw }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(input: &[u8]) -> Vec<Line> {
        let mut all = Vec::new();
        read(input, |group| {
            all.extend(group);
            true
        });
        all
    }

    #[test]
    fn reads_lines() {
        let titles = |input: &[u8]| -> Vec<String> {
            let lines = read_all(input).into_iter();
            lines.map(|line| line.item.title).collect()
        };
        assert_eq!(titles(b"a\n\nb c\n"), ["a", "", "b c"]);
        assert_eq!(titles(b"a\nb"), ["a", "b"]);
        assert!(titles(b"").is_empty());
        let many = "line\n".repeat(50_000);
        assert_eq!(titles(many.as_bytes()).len(), 50_000);
    }

    #[test]
    fn keeps_odd_bytes_and_reads_icons() {
        let lines = read_all(b"\xff\t\na\0icon\x1fpic\nb\0meta\x1fx\x1ficon\x1f/p.png\nc\0icon");
        assert_eq!(lines[0].raw.as_deref(), Some(&b"\xff\t"[..]));
        assert_eq!(lines[0].item.title, "\u{fffd}\t");
        let icon = |index: usize| (&*lines[index].item.title, &*lines[index].item.icon);
        assert_eq!(icon(1), ("a", "pic"));
        assert_eq!(icon(2), ("b", "/p.png"));
        assert_eq!(icon(3), ("c", ""));
        assert!(lines[1..].iter().all(|line| line.raw.is_none()));
    }
}
