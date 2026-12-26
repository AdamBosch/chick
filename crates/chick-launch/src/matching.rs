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
}

impl Matcher {
    /// Compares with a title, and with further fields for words that are not in
    /// it. `None` if it does not fit. Everything fits an empty pattern.
    pub fn quality(&mut self, pattern: &Pattern, title: &str, extra: &[String]) -> Option<Quality> {
        self.text.set(title);
        let whole = find(&pattern.whole, &self.text).map(|(quality, _)| quality);
        if whole.is_some_and(|quality| quality.kind > Kind::Scattered) {
            return whole;
        }
        if pattern.words.is_empty() {
            return self.in_extra(&pattern.whole, extra).or(whole);
        }
        let in_title: Vec<_> = (pattern.words.iter())
            .map(|word| find(word, &self.text).map(|(quality, _)| quality))
            .collect();
        let mut all: Option<Quality> = None;
        for (word, quality) in pattern.words.iter().zip(in_title) {
            let quality = match quality {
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
            self.text.set(field);
            find(word, &self.text).is_some_and(|(quality, _)| quality.kind >= Kind::WordStart)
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
        let mut mark = |positions: Vec<usize>| positions.iter().for_each(|&p| marks[p] = true);
        match find(&pattern.whole, &self.text) {
            Some((quality, positions))
                if quality.kind > Kind::Scattered || pattern.words.is_empty() =>
            {
                mark(positions);
            }
            _ => {
                for word in &pattern.words {
                    if let Some((_, positions)) = find(word, &self.text) {
                        mark(positions);
                    }
                }
            }
        }
        marks
    }
}

/// Always gives one character, so that positions stay the same.
fn lower(char: char) -> char {
    char.to_lowercase().next().unwrap_or(char)
}

/// The best place for a word, with the positions of its characters.
fn find(word: &[char], text: &Text) -> Option<(Quality, Vec<usize>)> {
    let found = |kind, score, positions| Some((Quality { kind, score }, positions));
    if word.is_empty() {
        return found(Kind::Whole, 0, Vec::new());
    }

    let mut inside = None;
    // Fast, because the first character rarely fits.
    for start in (0..text.lower.len()).filter(|&start| text.lower[start] == word[0]) {
        if !text.lower[start..].starts_with(word) {
            continue;
        }
        let positions = || (start..start + word.len()).collect();
        if word.len() == text.lower.len() {
            return found(Kind::Whole, 0, positions());
        } else if start == 0 {
            return found(Kind::Start, 0, positions());
        } else if text.starts[start] {
            return found(Kind::WordStart, 0, positions());
        }
        inside.get_or_insert(start);
    }
    let end = scattered_end(word, &text.lower);
    // Without this, no kind can fit.
    end?;

    let starts = (0..text.lower.len()).filter(|&index| text.starts[index]);
    if let Some(positions) = in_order(word, starts, &text.lower) {
        return found(Kind::Initials, 0, positions);
    }
    if let Some(start) = inside {
        return found(Kind::Inside, 0, (start..start + word.len()).collect());
    }

    // Going back from the end gives a shorter piece than the first try.
    let mut positions = Vec::with_capacity(word.len());
    let mut rest = word.iter().rev().peekable();
    for index in (0..end?).rev() {
        if rest.next_if(|&&char| char == text.lower[index]).is_some() {
            positions.push(index);
        }
    }
    positions.reverse();
    let length = positions.last()? - positions.first()? + 1;
    let starts = positions.iter().filter(|&&p| text.starts[p]).count();
    let score = 2 * starts as i32 - (length - word.len()) as i32;
    found(Kind::Scattered, score, positions)
}

/// The position after the last character, if all are there in order.
fn scattered_end(word: &[char], text: &[char]) -> Option<usize> {
    let mut word = word.iter().peekable();
    for (index, char) in text.iter().enumerate() {
        word.next_if_eq(&char);
        if word.peek().is_none() {
            return Some(index + 1);
        }
    }
    None
}

fn in_order(
    word: &[char],
    places: impl Iterator<Item = usize>,
    text: &[char],
) -> Option<Vec<usize>> {
    let mut word = word.iter().peekable();
    let fits = places.filter(|&place| word.next_if_eq(&&text[place]).is_some());
    let positions: Vec<usize> = fits.collect();
    word.peek().is_none().then_some(positions)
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
