//! Text from other programs: the small HTML-like markup of the notification
//! specification, and limits on what gets through.

use chick_ui::Span;

/// Removes what cannot be shown, and everything after `limit` characters,
/// since layout takes long for huge texts.
pub fn clean(text: &str, limit: usize) -> String {
    let text = text.replace("\r\n", "\n").replace(['\t', '\r'], " ");
    let visible = |c: &char| *c == '\n' || !c.is_control();
    text.trim().chars().filter(visible).take(limit).collect()
}

/// Reads body text. Broken markup never fails: what is not understood is shown
/// as it is, because many programs send plain text without escaping it.
pub fn parse(text: &str) -> Vec<Span> {
    let mut parser = Parser::default();
    let mut rest = text;
    while let Some(start) = rest.find(['<', '&']) {
        parser.push(&rest[..start]);
        rest = &rest[start..];
        let known = if rest.starts_with('<') {
            parser.tag(rest)
        } else {
            entity(rest).map(|(character, length)| {
                parser.push(character.encode_utf8(&mut [0; 4]));
                length
            })
        };
        // Both characters are one byte long.
        let length = known.unwrap_or_else(|| {
            parser.push(&rest[..1]);
            1
        });
        rest = &rest[length..];
    }
    parser.push(rest);
    parser.spans
}

/// The text without its looks.
pub fn plain(spans: &[Span]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

#[derive(Default)]
struct Parser {
    spans: Vec<Span>,
    /// How many of each tag are open.
    bold: usize,
    italic: usize,
    underline: usize,
}

impl Parser {
    fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let next = Span {
            text: text.into(),
            bold: self.bold > 0,
            italic: self.italic > 0,
            underline: self.underline > 0,
            ..Span::default()
        };
        let look = |span: &Span| (span.bold, span.italic, span.underline);
        match self.spans.last_mut() {
            Some(last) if look(last) == look(&next) => last.text.push_str(text),
            _ => self.spans.push(next),
        }
    }

    /// Handles the tag at the start of `text`. Returns its length, or `None` if
    /// it is not a known one.
    fn tag(&mut self, text: &str) -> Option<usize> {
        let end = tag_end(text)?;
        let inside = &text[1..end];
        let (closing, inside) = match inside.strip_prefix('/') {
            Some(inside) => (true, inside),
            None => (false, inside),
        };
        let name_end = inside.find(|c: char| !c.is_ascii_alphanumeric());
        let (name, attributes) = inside.split_at(name_end.unwrap_or(inside.len()));
        if !(attributes.is_empty() || attributes.starts_with(['/', ' ', '\n'])) {
            return None;
        }
        let count = match name.to_ascii_lowercase().as_str() {
            "b" | "strong" => &mut self.bold,
            "i" | "em" => &mut self.italic,
            // Links cannot be opened, but they should be recognised.
            "u" | "a" => &mut self.underline,
            "br" => {
                self.push("\n");
                return Some(end + 1);
            }
            "img" => {
                if let Some(description) = attribute(attributes, "alt") {
                    self.push(&plain(&parse_entities(description)));
                }
                return Some(end + 1);
            }
            _ => return None,
        };
        if closing {
            *count = count.saturating_sub(1);
        } else {
            *count += 1;
        }
        Some(end + 1)
    }
}

/// Where the tag at the start of `text` has its `>`, ignoring those in quotes.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in text.bytes().enumerate().skip(1) {
        match (quote, byte) {
            (Some(open), _) if open == byte => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'>') => return Some(index),
            (None, b'<') => return None,
            _ => {}
        }
    }
    None
}

/// The value of `name="value"`.
fn attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attributes;
    loop {
        let equals = rest.find('=')?;
        let key = rest[..equals].trim().trim_start_matches('/');
        let value = rest[equals + 1..].trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let (value, after) = value[1..].split_once(quote)?;
        if key.eq_ignore_ascii_case(name) {
            return Some(value);
        }
        rest = after;
    }
}

/// Like [`parse`], where tags are plain text.
fn parse_entities(text: &str) -> Vec<Span> {
    let mut parser = Parser::default();
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        parser.push(&rest[..start]);
        rest = &rest[start..];
        let (character, length) = entity(rest).unwrap_or(('&', 1));
        parser.push(character.encode_utf8(&mut [0; 4]));
        rest = &rest[length..];
    }
    parser.push(rest);
    parser.spans
}

/// The character that the entity at the start of `text` stands for, and the
/// length of the entity.
fn entity(text: &str) -> Option<(char, usize)> {
    const LONGEST: usize = 10;
    let end = text.bytes().take(LONGEST).position(|byte| byte == b';')?;
    let character = match &text[1..end] {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        name => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            };
            char::from_u32(code.ok()?).filter(|c| *c == '\n' || !c.is_control())?
        }
    };
    Some((character, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes spans in a short form, such as `a [b:bold]`.
    fn show(text: &str) -> String {
        let show = |span: Span| {
            let looks = [(span.bold, 'b'), (span.italic, 'i'), (span.underline, 'u')];
            let looks: String = looks.iter().filter(|l| l.0).map(|l| l.1).collect();
            match looks.as_str() {
                "" => span.text,
                _ => format!("[{looks}:{}]", span.text),
            }
        };
        parse(text).into_iter().map(show).collect()
    }

    #[test]
    fn reads_tags() {
        assert_eq!(show("plain"), "plain");
        assert_eq!(show("a <b>b <i>c</i></b> d"), "a [b:b ][bi:c] d");
        assert_eq!(show("<B>a</B><u>b</u>"), "[b:a][u:b]");
        assert_eq!(show("<a href=\"x>y\">link</a>"), "[u:link]");
        assert_eq!(show("a<br/>b<br>c"), "a\nb\nc");
        assert_eq!(show("<img src='x' alt='a &amp; b'/>!"), "a & b!");
        assert_eq!(show("<img src='x'/>"), "");
    }

    #[test]
    fn reads_entities() {
        assert_eq!(show("&lt;b&gt; &amp;amp; &quot;&apos;"), "<b> &amp; \"'");
        assert_eq!(show("&#229;&#xe5;"), "åå");
    }

    #[test]
    fn broken_markup_is_shown_as_it_is() {
        for text in [
            "1 < 2 && 3 > 2",
            "<",
            "&",
            "a <",
            "<b",
            "<b x",
            "Vec<String>",
            "<script>x</script>",
            "<b\"unfinished>",
            "&nope; &#0; &#x110000; &#99999999999;",
            "&åäö",
            "<ö>",
            "AT&T",
        ] {
            assert_eq!(show(text), text);
        }
        assert_eq!(show("<b>never closed"), "[b:never closed]");
        assert_eq!(show("</b>a<b>b</b></b>c"), "a[b:b]c");
        assert_eq!(show("<b>a <3 b</b>"), "[b:a <3 b]");
    }

    #[test]
    fn cleans_text() {
        assert_eq!(clean(" a\tb\r\nc\u{0}\u{1b}d\n", 100), "a b\ncd");
        assert_eq!(clean("åäö", 2), "åä");
    }
}
