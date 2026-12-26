//! Reads the entries for `--dmenu` from the standard input.

use std::io::{BufRead, BufReader, Read};

use crate::menu::Item;

/// As it came, because it need not be valid text.
pub type Raw = Vec<u8>;

/// Reads all lines and passes them on in groups, so that a slow program does
/// not hold up the window. Stops when `send` returns `false`.
pub fn read(input: impl Read, mut send: impl FnMut(Vec<(Raw, Item)>) -> bool) {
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
fn parse(mut line: Vec<u8>) -> (Raw, Item) {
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
    let item = Item {
        title: String::from_utf8_lossy(&line).into_owned(),
        icon,
        ..Item::default()
    };
    (line, item)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(input: &[u8]) -> Vec<(Raw, Item)> {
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
            lines.map(|(_, item)| item.title).collect()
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
        assert_eq!(lines[0].0, b"\xff\t");
        assert_eq!(lines[0].1.title, "\u{fffd}\t");
        let icon = |index: usize| (lines[index].0.as_slice(), lines[index].1.icon.as_str());
        assert_eq!(icon(1), (&b"a"[..], "pic"));
        assert_eq!(icon(2), (&b"b"[..], "/p.png"));
        assert_eq!(icon(3), (&b"c"[..], ""));
    }
}
