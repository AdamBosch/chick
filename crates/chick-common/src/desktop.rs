//! Files that describe an application or a session, following the desktop entry
//! specification.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The keys of the `[Desktop Entry]` group.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry(BTreeMap<String, String>);

impl Entry {
    /// Lines that make no sense are skipped.
    pub fn parse(text: &str) -> Self {
        let mut keys = BTreeMap::new();
        let mut in_entry = false;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                // Other groups are actions, with keys of the same names.
                in_entry = line == "[Desktop Entry]";
            } else if in_entry
                && !line.starts_with('#')
                && let Some((key, value)) = line.split_once('=')
            {
                keys.entry(key.trim_end().to_owned())
                    .or_insert_with(|| value.trim_start().to_owned());
            }
        }
        Self(keys)
    }

    pub fn has(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    /// As written. Empty if it is not there.
    fn raw(&self, key: &str) -> &str {
        self.0.get(key).map(String::as_str).unwrap_or_default()
    }

    fn raw_translated(&self, key: &str, locales: &[String]) -> &str {
        let mut locales = locales.iter();
        let value = locales.find_map(|locale| self.0.get(&format!("{key}[{locale}]")));
        value.map_or_else(|| self.raw(key), String::as_str)
    }

    pub fn is_true(&self, key: &str) -> bool {
        self.raw(key) == "true"
    }

    /// Empty if it is not there.
    pub fn text(&self, key: &str) -> String {
        unescape(self.raw(key))
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        list(self.raw(key))
    }

    /// `locales` are from [`locales`].
    pub fn translated(&self, key: &str, locales: &[String]) -> String {
        unescape(self.raw_translated(key, locales))
    }

    pub fn translated_list(&self, key: &str, locales: &[String]) -> Vec<String> {
        list(self.raw_translated(key, locales))
    }
}

/// The suffixes of translated keys, the best first.
///
/// `de_CH.UTF-8@euro` can use keys for `de_CH@euro`, `de_CH`, `de@euro`, `de`.
pub fn locales(locale: &str) -> Vec<String> {
    let (rest, modifier) = match locale.split_once('@') {
        Some((rest, modifier)) => (rest, Some(modifier)),
        None => (locale, None),
    };
    let rest = rest.split('.').next().unwrap_or_default();
    if matches!(rest, "" | "C" | "POSIX") {
        return Vec::new();
    }
    let language = rest.split('_').next().unwrap_or_default();
    let mut locales = Vec::new();
    for base in [rest, language] {
        locales.extend(modifier.map(|modifier| format!("{base}@{modifier}")));
        locales.push(base.into());
    }
    locales.dedup();
    locales
}

/// Whether there is such a program. Takes a name or an absolute path.
pub fn has_program(name: &str, directories: &[PathBuf]) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let runs = |path: &Path| {
        fs::metadata(path).is_ok_and(|i| i.is_file() && i.permissions().mode() & 0o111 != 0)
    };
    if name.contains('/') {
        runs(Path::new(name))
    } else {
        directories.iter().any(|path| runs(&path.join(name)))
    }
}

fn unescape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(char) = chars.next() {
        if char != '\\' {
            text.push(char);
            continue;
        }
        match chars.next() {
            Some('s') => text.push(' '),
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('r') => text.push('\r'),
            Some('\\') | None => text.push('\\'),
            Some(other) => text.extend(['\\', other]),
        }
    }
    text
}

/// Values are separated by `;`, and `\;` is part of a value.
fn list(value: &str) -> Vec<String> {
    let mut values = vec![String::new()];
    let mut escaped = false;
    for char in value.chars() {
        let last = values.len() - 1;
        match char {
            ';' if escaped => {
                values[last].pop();
                values[last].push(';');
            }
            ';' => values.push(String::new()),
            _ => values[last].push(char),
        }
        escaped = char == '\\' && !escaped;
    }
    let values = values.iter().map(|value| unescape(value));
    values.filter(|value| !value.is_empty()).collect()
}

/// The program and its arguments in an `Exec` key. The others are what the key can
/// refer to. The error is for the user.
pub fn command(exec: &str, name: &str, icon: &str, path: &Path) -> Result<Vec<String>, String> {
    let mut command = Vec::new();
    for word in split(exec)? {
        match word.as_str() {
            // For files to open, of which there are none.
            "%f" | "%F" | "%u" | "%U" => {}
            "%i" if icon.is_empty() => {}
            "%i" => command.extend(["--icon".into(), icon.into()]),
            _ => command.push(expand(&word, name, path)?),
        }
    }
    match command.first() {
        Some(program) if !program.is_empty() => Ok(command),
        _ => Err("its Exec key has no program".into()),
    }
}

fn expand(word: &str, name: &str, path: &Path) -> Result<String, String> {
    let mut text = String::new();
    let mut chars = word.chars();
    while let Some(char) = chars.next() {
        if char != '%' {
            text.push(char);
            continue;
        }
        match chars.next() {
            Some('%') => text.push('%'),
            Some('c') => text.push_str(name),
            Some('k') => text.push_str(&path.to_string_lossy()),
            // The second line has those of old versions.
            Some('f' | 'F' | 'u' | 'U' | 'i') => {}
            Some('d' | 'D' | 'n' | 'N' | 'v' | 'm') => {}
            // The specification forbids to run these.
            Some(code) => return Err(format!("its Exec key has the unknown code %{code}")),
            None => return Err("its Exec key ends with %".into()),
        }
    }
    Ok(text)
}

/// Splits a command into words. Only quotes and backslashes are special, and
/// they mean the same as in a shell.
fn split(command: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = command.chars().peekable();
    while let Some(char) = chars.next() {
        match (quote, char) {
            (Some(open), _) if char == open => quote = None,
            (Some('"'), '\\') => {
                let next = chars.next_if(|next| matches!(next, '"' | '`' | '$' | '\\'));
                word.get_or_insert_default().push(next.unwrap_or('\\'));
            }
            (Some(_), _) => word.get_or_insert_default().push(char),
            (None, '"' | '\'') => {
                quote = Some(char);
                word.get_or_insert_default();
            }
            (None, '\\') => word.get_or_insert_default().extend(chars.next()),
            (None, ' ' | '\t' | '\n') => words.extend(word.take()),
            (None, _) => word.get_or_insert_default().push(char),
        }
    }
    if quote.is_some() {
        return Err("its Exec key has a quote without an end".into());
    }
    words.extend(word);
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_the_right_group() {
        let entry = Entry::parse(
            "Name=before\n[Desktop Entry]\n# Name=no\nName = A\\sb\nName[de]=C\nName=twice\n\
             odd line\nNames=x;y\\;z;\nYes=true\n[Desktop Action a]\nName=D\nOther=1\n",
        );
        assert_eq!(entry.text("Name"), "A b");
        assert_eq!(entry.translated("Name", &["fr".into(), "de".into()]), "C");
        assert_eq!(entry.translated("Name", &["fr".into()]), "A b");
        assert_eq!(entry.list("Names"), ["x", "y;z"]);
        assert!(entry.is_true("Yes") && !entry.is_true("Name"));
        assert!(!entry.has("Other"));
        assert_eq!(entry.text("Other"), "");
    }

    #[test]
    fn orders_locales() {
        assert_eq!(
            locales("de_CH.UTF-8@euro"),
            ["de_CH@euro", "de_CH", "de@euro", "de"]
        );
        assert_eq!(locales("sv"), ["sv"]);
        for none in ["", "C", "C.UTF-8", "POSIX"] {
            assert!(locales(none).is_empty(), "{none}");
        }
    }

    fn built(exec: &str) -> Result<Vec<String>, String> {
        command(exec, "My App", "pic", Path::new("/a.desktop"))
    }

    #[test]
    fn builds_commands() {
        for (exec, expected) in [
            ("a %U", &["a"][..]),
            ("a --url=%u -- %f", &["a", "--url=", "--"]),
            ("a  \"b c\"  ''", &["a", "b c", ""]),
            (r#"a "\"\$\\\x""#, &["a", r#""$\\x"#]),
            (r#"env X="b c" a"#, &["env", "X=b c", "a"]),
            (r"a C:\\b\ c", &["a", r"C:\b c"]),
            ("a 100%% %c %k", &["a", "100%", "My App", "/a.desktop"]),
            ("a %i %m", &["a", "--icon", "pic", ""]),
            // Nothing for a shell to do.
            ("a $HOME;b | c", &["a", "$HOME;b", "|", "c"]),
        ] {
            assert_eq!(built(exec).unwrap(), expected, "{exec}");
        }
        for bad in ["", "%f", "\"\"", "a \"b", "a %x", "a %"] {
            assert!(built(bad).is_err(), "{bad}");
        }
    }
}
