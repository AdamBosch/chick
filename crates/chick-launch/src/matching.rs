//! Fuzzy matching. Ignores case.

/// How well something fits. Later is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// The letters are there in this order, with others in between.
    Scattered,
    /// Only another field fits, such as a keyword.
    Extra,
    Inside,
    /// The first letters of words, such as `vsc` for "Visual Studio Code".
    Initials,
    WordStart,
    Start,
    Whole,
}

impl Kind {
    /// Within a group, what is used more often comes first.
    pub fn group(self) -> u8 {
        match self {
            Self::Scattered => 0,
            Self::Extra | Self::Inside => 1,
            Self::Initials | Self::WordStart | Self::Start | Self::Whole => 2,
        }
    }
}

/// More is better. `score` only compares matches of the same kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Quality {
    pub kind: Kind,
    pub score: i32,
}

/// What the user typed, ready for comparing.
#[derive(Debug, Default)]
pub struct Pattern {
    whole: Vec<char>,
    /// Each has to fit somewhere. Empty if there is only one.
    words: Vec<Vec<char>>,
}

/// Text to search in, with what is needed for it.
#[derive(Debug, Default)]
struct Text {
    /// One for each character of the original.
    lower: Vec<char>,
    /// Whether a word starts here.
    starts: Vec<bool>,
}

impl Text {
    fn set(&mut self, text: &str) {
        self.lower.clear();
        self.starts.clear();
        // Nearly all texts, and much faster than the general way.
        if text.is_ascii() {
            let lower = text
                .bytes()
                .map(|byte| char::from(byte.to_ascii_lowercase()));
            self.lower.extend(lower);
            let mut before = b' ';
            self.starts.extend(text.bytes().map(|byte| {
                let before = std::mem::replace(&mut before, byte);
                byte.is_ascii_alphanumeric()
                    && (!before.is_ascii_alphanumeric()
                        || (before.is_ascii_lowercase() && byte.is_ascii_uppercase()))
            }));
            return;
        }
        let mut before = ' ';
        for char in text.chars() {
            self.lower.push(lower(char));
            // Also the C in "LibreCalc".
            let start = char.is_alphanumeric()
                && (!before.is_alphanumeric() || (before.is_lowercase() && char.is_uppercase()));
            self.starts.push(start);
            before = char;
        }
    }
}

/// Keeps memory between texts, because there may be very many.
#[derive(Debug, Default)]
pub struct Matcher {
    text: Text,
    /// Where the characters of the last word are that was found.
    positions: Vec<usize>,
}

impl Pattern {
    pub fn new(query: &str) -> Self {
        let lower = |text: &str| text.chars().map(lower).collect::<Vec<_>>();
        let words: Vec<_> = query.split_whitespace().map(lower).collect();
        Self {
            whole: words.join(&' '),
            words: if words.len() > 1 { words } else { Vec::new() },
        }
    }

    pub fn is_empty(&self) -> bool {
        self.whole.is_empty()
    }

    /// Whether all that fits this one also fits `shorter`.
    pub fn narrows(&self, shorter: &Self) -> bool {
        // Every word then starts with one of the other, or is new.
        self.whole.starts_with(&shorter.whole)
    }
}

impl Matcher {
    /// Compares with a title, and with further fields for words that are not in
    /// it. `None` if it does not fit. Everything fits an empty pattern.
    pub fn quality(&mut self, pattern: &Pattern, title: &str, extra: &[String]) -> Option<Quality> {
        if pattern.is_empty() {
            return Some(Quality {
                kind: Kind::Whole,
                score: 0,
            });
        }
        // Most titles do not fit, and this is much faster than looking closer.
        let whole = if has_all(&pattern.whole, title) {
            self.text.set(title);
            self.find(&pattern.whole)
        } else {
            None
        };
        if whole.is_some_and(|quality| quality.kind > Kind::Scattered) {
            return whole;
        }
        if pattern.words.is_empty() {
            return self.in_extra(&pattern.whole, extra).or(whole);
        }
        let mut all: Option<Quality> = None;
        for word in &pattern.words {
            // The last word may have been looked for in another field.
            self.text.set(title);
            let quality = match self.find(word) {
                Some(quality) if quality.kind > Kind::Scattered => quality,
                other => self.in_extra(word, extra).or(other)?,
            };
            all = Some(match all {
                Some(all) => Quality {
                    kind: all.kind.min(quality.kind),
                    score: all.score + quality.score,
                },
                None => quality,
            });
        }
        all
    }

    fn in_extra(&mut self, word: &[char], extra: &[String]) -> Option<Quality> {
        let fits = extra.iter().any(|field| {
            has_all(word, field) && {
                self.text.set(field);
                (self.find(word)).is_some_and(|quality| quality.kind >= Kind::WordStart)
            }
        });
        fits.then_some(Quality {
            kind: Kind::Extra,
            score: 0,
        })
    }

    /// Which characters of the title fit, for highlighting them.
    pub fn marks(&mut self, pattern: &Pattern, title: &str) -> Vec<bool> {
        self.text.set(title);
        let mut marks = vec![false; self.text.lower.len()];
        let whole = self.find(&pattern.whole);
        if pattern.words.is_empty() || whole.is_some_and(|q| q.kind > Kind::Scattered) {
            self.positions.iter().for_each(|&place| marks[place] = true);
        } else {
            for word in &pattern.words {
                self.find(word);
                self.positions.iter().for_each(|&place| marks[place] = true);
            }
        }
        marks
    }

    /// The best place for a word in the text. The positions of its characters
    /// are in `positions`, which is empty if it does not fit.
    fn find(&mut self, word: &[char]) -> Option<Quality> {
        let Self { text, positions } = self;
        positions.clear();
        find(word, text, positions).map(|(kind, score)| Quality { kind, score })
    }
}

/// Whether all characters are there in this order.
fn has_all(word: &[char], text: &str) -> bool {
    fn check(word: &[char], mut text: impl Iterator<Item = char>) -> bool {
        word.iter().all(|&wanted| text.any(|char| char == wanted))
    }
    if text.is_ascii() {
        let bytes = text.bytes();
        check(
            word,
            bytes.map(|byte| char::from(byte.to_ascii_lowercase())),
        )
    } else {
        check(word, text.chars().map(lower))
    }
}

/// Always gives one character, so that positions stay the same.
fn lower(char: char) -> char {
    char.to_lowercase().next().unwrap_or(char)
}

fn find(word: &[char], text: &Text, positions: &mut Vec<usize>) -> Option<(Kind, i32)> {
    if word.is_empty() {
        return Some((Kind::Whole, 0));
    }

    let mut inside = None;
    // Fast, because the first character rarely fits.
    for start in (0..text.lower.len()).filter(|&start| text.lower[start] == word[0]) {
        if !text.lower[start..].starts_with(word) {
            continue;
        }
        let kind = if word.len() == text.lower.len() {
            Kind::Whole
        } else if start == 0 {
            Kind::Start
        } else if text.starts[start] {
            Kind::WordStart
        } else {
            inside.get_or_insert(start);
            continue;
        };
        positions.extend(start..start + word.len());
        return Some((kind, 0));
    }

    let starts = (0..text.lower.len()).filter(|&index| text.starts[index]);
    if in_order(word, starts, &text.lower, positions) {
        return Some((Kind::Initials, 0));
    }
    positions.clear();
    if let Some(start) = inside {
        positions.extend(start..start + word.len());
        return Some((Kind::Inside, 0));
    }

    let fits = in_order(word, 0..text.lower.len(), &text.lower, positions);
    let end = positions.last().map_or(0, |last| last + 1);
    positions.clear();
    if !fits {
        return None;
    }
    // Going back from the end gives a shorter piece than the first try.
    let mut rest = word.iter().rev().peekable();
    for index in (0..end).rev() {
        if rest.next_if(|&&char| char == text.lower[index]).is_some() {
            positions.push(index);
        }
    }
    positions.reverse();
    let length = positions.last()? - positions.first()? + 1;
    let starts = positions.iter().filter(|&&p| text.starts[p]).count();
    let score = 2 * starts as i32 - (length - word.len()) as i32;
    Some((Kind::Scattered, score))
}

/// Whether the characters are at some of these places, in order. Adds those
/// places to `positions`.
fn in_order(
    word: &[char],
    places: impl Iterator<Item = usize>,
    text: &[char],
    positions: &mut Vec<usize>,
) -> bool {
    let mut word = word.iter().peekable();
    positions.extend(places.filter(|&place| word.next_if_eq(&&text[place]).is_some()));
    word.peek().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quality(query: &str, title: &str, extra: &[&str]) -> Option<Quality> {
        let extra: Vec<String> = extra.iter().map(|&text| text.into()).collect();
        Matcher::default().quality(&Pattern::new(query), title, &extra)
    }

    fn kind(query: &str, title: &str) -> Option<Kind> {
        quality(query, title, &[]).map(|quality| quality.kind)
    }

    fn marked(query: &str, title: &str) -> String {
        let marks = Matcher::default().marks(&Pattern::new(query), title);
        let chars = title.chars().zip(marks);
        chars.map(|(c, mark)| if mark { c } else { '.' }).collect()
    }

    #[test]
    fn tells_kinds_apart() {
        for (query, title, expected) in [
            ("firefox", "Firefox", Some(Kind::Whole)),
            ("FIRE", "Firefox", Some(Kind::Start)),
            ("code", "Visual Studio Code", Some(Kind::WordStart)),
            ("calc", "LibreCalc", Some(Kind::WordStart)),
            ("vsc", "Visual Studio Code", Some(Kind::Initials)),
            ("fox", "Firefox", Some(Kind::Inside)),
            // The better place wins, not the first.
            ("an", "Banana an", Some(Kind::WordStart)),
            ("ffx", "Firefox", Some(Kind::Scattered)),
            ("xof", "Firefox", None),
            ("firefoxx", "Firefox", None),
            ("é", "École", Some(Kind::Start)),
            ("a", "", None),
            ("", "Firefox", Some(Kind::Whole)),
            ("  ", "Firefox", Some(Kind::Whole)),
        ] {
            assert_eq!(kind(query, title), expected, "{query:?} in {title:?}");
        }
    }

    #[test]
    fn words_fit_in_any_order() {
        assert_eq!(kind("studio code", "Studio Code X"), Some(Kind::Start));
        let title = "Visual Studio Code";
        assert_eq!(kind("code visual", title), Some(Kind::WordStart));
        assert_eq!(kind("code tudio", title), Some(Kind::Inside));
        assert_eq!(kind("code x", title), None);
    }

    #[test]
    fn searches_other_fields() {
        let extra = ["Web Browser", "internet"];
        let kind = |query| quality(query, "Firefox", &extra).map(|quality| quality.kind);
        assert_eq!(kind("browser"), Some(Kind::Extra));
        assert_eq!(kind("fire web"), Some(Kind::Extra));
        assert_eq!(kind("fire"), Some(Kind::Start));
        // Only where words start, or nearly everything would fit.
        assert_eq!(kind("rowser"), None);
        assert_eq!(kind("wbr"), None);
    }

    #[test]
    fn shorter_scattered_pieces_are_better() {
        let score = |title| quality("abc", title, &[]).unwrap();
        assert!(score("xaxbc") > score("xaxbxxc"));
        // The first a is not part of the best piece.
        assert_eq!(marked("abc", "xaxxabxc"), "....ab.c");
    }

    #[test]
    fn marks_what_fits() {
        assert_eq!(marked("fox", "Firefox"), "....fox");
        assert_eq!(marked("vsc", "Visual Studio Code"), "V......S......C...");
        assert_eq!(marked("code vis", "Visual Code"), "Vis....Code");
        assert_eq!(marked("browser", "Firefox"), ".......");
        assert_eq!(marked("fire web", "Firefox"), "Fire...");
        assert_eq!(marked("ß", "Straße İx"), "....ß....");
    }
}
