//! What the config says about certain windows.

use serde::Deserialize;

/// Applies to a window when it opens, if everything that is set matches.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rule {
    pub app_id: Option<Pattern>,
    pub title: Option<Pattern>,

    /// Where it opens, without showing it. Counted from 1.
    pub workspace: Option<usize>,
    pub floating: Option<bool>,
    /// With the border, if it floats.
    pub size: Option<(u16, u16)>,
    pub fullscreen: Option<bool>,
}

/// Text in which `*` stands for anything. Upper and lower case are the same.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub struct Pattern(String);

impl From<String> for Pattern {
    fn from(text: String) -> Self {
        Self(text.to_lowercase())
    }
}

impl Pattern {
    pub fn matches(&self, text: &str) -> bool {
        let text = text.to_lowercase();
        let Some((start, rest)) = self.0.split_once('*') else {
            return self.0 == text;
        };
        let Some(mut text) = text.strip_prefix(start) else {
            return false;
        };
        let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
        for part in middle.split('*') {
            // The first place leaves the most for the others.
            let Some(index) = text.find(part) else {
                return false;
            };
            text = &text[index + part.len()..];
        }
        text.ends_with(end)
    }
}

/// What all rules together say about a window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wishes {
    pub workspace: Option<usize>,
    pub floating: Option<bool>,
    pub size: Option<(i32, i32)>,
    pub fullscreen: Option<bool>,
}

/// Later rules win.
pub fn wishes(rules: &[Rule], app_id: &str, title: &str) -> Wishes {
    let matches = |pattern: &Option<Pattern>, text| {
        let pattern = pattern.as_ref();
        pattern.is_none_or(|pattern| pattern.matches(text))
    };
    let mut all = Wishes::default();
    for rule in rules {
        if matches(&rule.app_id, app_id) && matches(&rule.title, title) {
            let size = rule.size.map(|(w, h)| (w.into(), h.into()));
            all = Wishes {
                workspace: rule.workspace.or(all.workspace),
                floating: rule.floating.or(all.floating),
                size: size.or(all.size),
                fullscreen: rule.fullscreen.or(all.fullscreen),
            };
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stars_stand_for_anything() {
        let matches = |pattern: &str, text| Pattern::from(pattern.to_owned()).matches(text);
        assert!(matches("firefox", "Firefox"));
        assert!(!matches("firefox", "firefox-esr"));
        assert!(matches("*", "") && matches("*", "any"));
        assert!(matches("fire*", "firefox") && !matches("fire*", "a fire"));
        assert!(matches("*fox", "firefox") && !matches("*fox", "foxes"));
        assert!(matches("*zilla*bird", "org.mozilla.Thunderbird"));
        assert!(matches("a*b*c", "a-b-b-c") && !matches("a*b*c", "a-c-b"));
        // The parts cannot overlap.
        assert!(!matches("aba*ba", "aba") && matches("aba*ba", "ababa"));
        assert!(matches("*é*", "caf\u{c9}s"));
    }

    #[test]
    fn later_rules_win() {
        let rule = |app_id: &str, workspace, floating| Rule {
            app_id: Some(Pattern::from(app_id.to_owned())),
            workspace,
            floating,
            ..Default::default()
        };
        let rules = [
            rule("*", Some(1), Some(true)),
            rule("a", Some(2), None),
            rule("b", Some(3), None),
        ];
        let expected = Wishes {
            workspace: Some(2),
            floating: Some(true),
            ..Default::default()
        };
        assert_eq!(wishes(&rules, "a", ""), expected);
        assert_eq!(wishes(&rules[1..], "c", ""), Wishes::default());
    }
}
