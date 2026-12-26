//! Choosing between MIME types, and guessing them.

/// Password managers offer this next to a password.
pub const SECRET_HINT: &str = "x-kde-passwordManagerHint";

/// The names that programs use for plain text, the best first. Those without a
/// slash come from X11.
pub const PLAIN_TEXT: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
    "TEXT",
];

pub fn is_plain_text(mime: &str) -> bool {
    PLAIN_TEXT
        .iter()
        .any(|name| name.eq_ignore_ascii_case(mime))
}

pub fn is_image(mime: &str) -> bool {
    has_prefix(mime, "image/")
}

/// Whether it can be read as text, such as HTML.
pub fn is_text(mime: &str) -> bool {
    let name = mime.split(';').next().unwrap_or(mime).trim();
    let name = name.to_ascii_lowercase();
    is_plain_text(mime)
        || name.starts_with("text/")
        || name.starts_with("application/")
            && ["json", "xml", "yaml", "toml", "javascript"]
                .iter()
                .any(|end| name.ends_with(end))
}

fn has_prefix(mime: &str, prefix: &str) -> bool {
    let start = mime.as_bytes().get(..prefix.len());
    start.is_some_and(|start| start.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// What most people would expect to paste: text, then images, then the rest.
/// A picture copied in a browser also comes as HTML, which is less useful.
pub fn best(offered: &[String]) -> Option<&str> {
    let find = |fits: &dyn Fn(&str) -> bool| {
        let found = offered.iter().find(|mime| fits(mime));
        found.map(String::as_str)
    };
    best_plain_text(offered)
        .or_else(|| find(&|mime| mime.eq_ignore_ascii_case("image/png")))
        .or_else(|| find(&is_image))
        .or_else(|| find(&is_text))
        // The ones without a slash are not contents, but messages between programs.
        .or_else(|| find(&|mime| mime.contains('/')))
}

fn best_plain_text(offered: &[String]) -> Option<&str> {
    PLAIN_TEXT.iter().find_map(|name| {
        let mut offered = offered.iter();
        let found = offered.find(|mime| mime.eq_ignore_ascii_case(name));
        found.map(String::as_str)
    })
}

/// Finds what was asked for: a MIME type, a group such as `image/*`, or just
/// `image` or `text`.
pub fn select<'a>(offered: &'a [String], wanted: &str) -> Option<&'a str> {
    let exact = offered
        .iter()
        .find(|mime| mime.eq_ignore_ascii_case(wanted));
    if let Some(mime) = exact {
        return Some(mime);
    }
    let mut offered_types = offered.iter().map(String::as_str);
    let group = wanted.strip_suffix("/*").unwrap_or(wanted);
    // Before looking at plain text, because X11 has a type with this name.
    if group.eq_ignore_ascii_case("text") {
        return best_plain_text(offered)
            .or_else(|| offered_types.find(|mime| has_prefix(mime, "text/")));
    }
    if is_plain_text(wanted) {
        return best_plain_text(offered);
    }
    if group.contains('/') {
        // Without parameters such as the character set.
        return offered_types.find(|mime| {
            let name = mime.split(';').next().unwrap_or(mime);
            name.trim().eq_ignore_ascii_case(wanted)
        });
    }
    let prefix = format!("{group}/");
    let png = offered_types
        .clone()
        .find(|mime| has_prefix(mime, &prefix) && mime.eq_ignore_ascii_case("image/png"));
    png.or_else(|| offered_types.find(|mime| has_prefix(mime, &prefix)))
}

/// The types to offer for contents of one type. Text also gets the names that
/// other programs look for.
pub fn offers_for(mime: &str) -> Vec<String> {
    let mut offers = Vec::new();
    if !is_plain_text(mime) {
        offers.push(mime.to_owned());
    }
    if is_text(mime) {
        offers.extend(PLAIN_TEXT.map(String::from));
    }
    offers
}

/// Guesses the type of contents from how they start.
pub fn guess(start: &[u8]) -> &'static str {
    let is = |offset: usize, magic: &[u8]| {
        let rest = start.get(offset..);
        rest.is_some_and(|rest| rest.starts_with(magic))
    };
    if is(0, b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if is(0, b"\xff\xd8\xff") {
        "image/jpeg"
    } else if is(0, b"GIF87a") || is(0, b"GIF89a") {
        "image/gif"
    } else if is(0, b"RIFF") && is(8, b"WEBP") {
        "image/webp"
    } else if is(4, b"ftypavif") {
        "image/avif"
    } else if is(0, b"II*\0") || is(0, b"MM\0*") {
        "image/tiff"
    } else if is(0, b"BM") && is(6, &[0; 4]) {
        "image/bmp"
    } else if is(0, b"%PDF-") {
        "application/pdf"
    } else if looks_like_text(start) {
        PLAIN_TEXT[0]
    } else {
        "application/octet-stream"
    }
}

fn looks_like_text(start: &[u8]) -> bool {
    let valid = match std::str::from_utf8(start) {
        Ok(_) => true,
        // Only the last character is cut off.
        Err(error) => error.error_len().is_none(),
    };
    valid && !start.contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(mimes: &[&str]) -> Vec<String> {
        mimes.iter().map(|&mime| mime.into()).collect()
    }

    #[test]
    fn prefers_text_then_images() {
        let best = |mimes: &[&str]| best(&list(mimes)).map(String::from);
        let some = |mime: &str| Some(mime.to_owned());
        let text = [
            "text/html",
            "TEXT",
            "text/plain",
            "text/plain;charset=UTF-8",
        ];
        assert_eq!(best(&text), some("text/plain;charset=UTF-8"));
        let picture = ["text/html", "image/bmp", "image/png"];
        assert_eq!(best(&picture), some("image/png"));
        assert_eq!(best(&["text/html", "image/bmp"]), some("image/bmp"));
        assert_eq!(
            best(&["SAVE_TARGETS", "a/b", "text/html"]),
            some("text/html")
        );
        assert_eq!(best(&["SAVE_TARGETS", "a/b"]), some("a/b"));
        assert_eq!(best(&["SAVE_TARGETS"]), None);
        assert_eq!(best(&[]), None);
    }

    #[test]
    fn selects_what_was_asked_for() {
        let offered = list(&["text/html", "image/bmp", "image/png", "UTF8_STRING"]);
        let select = |wanted| select(&offered, wanted);
        assert_eq!(select("text/html"), Some("text/html"));
        assert_eq!(select("TEXT/HTML"), Some("text/html"));
        assert_eq!(select("text/plain"), Some("UTF8_STRING"));
        assert_eq!(select("text"), Some("UTF8_STRING"));
        assert_eq!(select("image"), Some("image/png"));
        assert_eq!(select("image/*"), Some("image/png"));
        assert_eq!(select("image/jpeg"), None);
        assert_eq!(select("audio"), None);
        let offered = list(&["text/html;charset=utf-8"]);
        let html = super::select(&offered, "text/html");
        assert_eq!(html, Some("text/html;charset=utf-8"));
        assert_eq!(super::select(&offered, "text"), html);
    }

    #[test]
    fn guesses_types() {
        assert_eq!(guess(b"\x89PNG\r\n\x1a\n..."), "image/png");
        assert_eq!(guess(b"RIFF1234WEBPVP8 "), "image/webp");
        assert_eq!(guess(b"RIFF1234WAVE"), PLAIN_TEXT[0]);
        assert_eq!(guess("né".as_bytes()), PLAIN_TEXT[0]);
        assert_eq!(guess(&"né".as_bytes()[..2]), PLAIN_TEXT[0]);
        assert_eq!(guess(b"n\xffe"), "application/octet-stream");
        assert_eq!(guess(b"a\0b"), "application/octet-stream");
        assert_eq!(guess(b"BMW is a car"), PLAIN_TEXT[0]);
    }

    #[test]
    fn text_is_offered_under_all_names() {
        assert_eq!(offers_for("STRING"), list(&PLAIN_TEXT));
        assert_eq!(offers_for("image/png"), ["image/png"]);
        let html = offers_for("text/html");
        assert_eq!((html.len(), html[0].as_str()), (6, "text/html"));
    }
}
