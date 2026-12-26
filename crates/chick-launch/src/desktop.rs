//! Finds the installed applications, following the desktop entry specification.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Real ones have a few kB, most of it translations.
const LARGEST_FILE: u64 = 1 << 20;
/// Against links that lead back.
const DEEPEST: usize = 8;

/// An application to offer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct App {
    /// The file name, such as `org.kde.dolphin.desktop`. Subdirectories are
    /// part of it, with `-` in place of `/`.
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub generic_name: String,
    pub keywords: Vec<String>,
    pub icon: String,
    /// As written, with quotes and field codes.
    pub exec: String,
    pub directory: String,
    pub terminal: bool,
}

/// What decides which entries to show, and in which language.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    /// From `XDG_CURRENT_DESKTOP`.
    pub desktops: Vec<String>,
    /// Suffixes of translated keys, the best first.
    pub locales: Vec<String>,
    /// From `PATH`.
    pub programs: Vec<PathBuf>,
}

impl Environment {
    pub fn current() -> Self {
        let text = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
        let desktops = text("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(text);
        let programs = std::env::var_os("PATH").unwrap_or_default();
        Self {
            desktops: desktops.split(':').map(Into::into).collect(),
            locales: locales(&locale.unwrap_or_default()),
            programs: std::env::split_paths(&programs).collect(),
        }
    }

    /// Whether there is such a program. Takes a name or an absolute path.
    pub fn has_program(&self, name: &str) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let runs = |path: &Path| {
            fs::metadata(path).is_ok_and(|i| i.is_file() && i.permissions().mode() & 0o111 != 0)
        };
        if name.contains('/') {
            runs(Path::new(name))
        } else {
            self.programs.iter().any(|path| runs(&path.join(name)))
        }
    }
}

/// `de_CH.UTF-8@euro` can use keys for `de_CH@euro`, `de_CH`, `de@euro`, `de`.
fn locales(locale: &str) -> Vec<String> {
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

/// All applications to show, sorted by name. In `directories`, earlier ones
/// replace entries of later ones.
pub fn find(directories: &[PathBuf], environment: &Environment) -> Vec<App> {
    let mut files = BTreeMap::new();
    for directory in directories {
        collect(directory, "", 0, &mut files);
    }
    let read = |(id, path): (String, PathBuf)| {
        let info = fs::metadata(&path).ok()?;
        // Opening a pipe could block forever.
        if !info.is_file() || info.len() > LARGEST_FILE {
            return None;
        }
        let text = fs::read(&path)
            .inspect_err(|error| tracing::warn!("cannot read {}: {error}", path.display()))
            .ok()?;
        let app = parse(&String::from_utf8_lossy(&text), environment)?;
        Some(App { id, path, ..app })
    };
    let mut apps: Vec<App> = files.into_iter().filter_map(read).collect();
    apps.sort_by_cached_key(|app| app.name.to_lowercase());
    apps
}

fn collect(directory: &Path, prefix: &str, depth: usize, files: &mut BTreeMap<String, PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        let id = format!("{prefix}{}", name.to_string_lossy());
        if id.ends_with(".desktop") {
            files.entry(id).or_insert(path);
        } else if depth < DEEPEST && path.is_dir() {
            collect(&path, &format!("{id}-"), depth + 1, files);
        }
    }
}

/// `None` if it should not be shown.
fn parse(text: &str, environment: &Environment) -> Option<App> {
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
            keys.entry(key.trim_end()).or_insert(value.trim_start());
        }
    }

    let get = |key: &str| keys.get(key).copied().unwrap_or_default();
    let is_true = |key| get(key) == "true";
    if get("Type") != "Application" || is_true("NoDisplay") || is_true("Hidden") {
        return None;
    }
    let lists = |key, desktop: &String| list(get(key)).contains(desktop);
    let decision = environment.desktops.iter().find_map(|desktop| {
        let only = lists("OnlyShowIn", desktop).then_some(true);
        only.or(lists("NotShowIn", desktop).then_some(false))
    });
    if !decision.unwrap_or(!keys.contains_key("OnlyShowIn")) {
        return None;
    }
    let needs = unescape(get("TryExec"));
    if !needs.is_empty() && !environment.has_program(&needs) {
        return None;
    }

    let translated = |key: &str| {
        let mut locales = environment.locales.iter();
        let value = locales.find_map(|locale| keys.get(format!("{key}[{locale}]").as_str()));
        value.copied().unwrap_or(get(key))
    };
    let app = App {
        name: unescape(translated("Name")),
        generic_name: unescape(translated("GenericName")),
        keywords: list(translated("Keywords")),
        icon: unescape(translated("Icon")),
        exec: unescape(get("Exec")),
        directory: unescape(get("Path")),
        terminal: is_true("Terminal"),
        ..App::default()
    };
    (!app.name.is_empty() && !app.exec.trim().is_empty()).then_some(app)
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

impl App {
    /// The program and its arguments, without a terminal.
    pub fn command(&self) -> Result<Vec<String>, String> {
        let mut command = Vec::new();
        for word in split(&self.exec)? {
            match word.as_str() {
                // For files to open, of which there are none.
                "%f" | "%F" | "%u" | "%U" => {}
                "%i" if self.icon.is_empty() => {}
                "%i" => command.extend(["--icon".into(), self.icon.clone()]),
                _ => command.push(self.expand(&word)?),
            }
        }
        match command.first() {
            Some(program) if !program.is_empty() => Ok(command),
            _ => Err("its Exec key has no program".into()),
        }
    }

    fn expand(&self, word: &str) -> Result<String, String> {
        let mut text = String::new();
        let mut chars = word.chars();
        while let Some(char) = chars.next() {
            if char != '%' {
                text.push(char);
                continue;
            }
            match chars.next() {
                Some('%') => text.push('%'),
                Some('c') => text.push_str(&self.name),
                Some('k') => text.push_str(&self.path.to_string_lossy()),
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

    fn environment() -> Environment {
        Environment {
            desktops: vec!["mango".into(), "wlroots".into()],
            locales: locales("de_CH.UTF-8"),
            programs: vec!["/bin".into()],
        }
    }

    fn entry(lines: &str) -> Option<App> {
        let text = format!("[Desktop Entry]\nType=Application\nName=A\nExec=a\n{lines}");
        parse(&text, &environment())
    }

    fn command(exec: &str) -> Result<Vec<String>, String> {
        let app = App {
            name: "My App".into(),
            icon: "pic".into(),
            path: "/a.desktop".into(),
            exec: exec.into(),
            ..App::default()
        };
        app.command()
    }

    #[test]
    fn reads_an_entry() {
        let app = entry(
            "# comment\nGenericName = Thing\nGenericName[de]=Ding\nGenericName[fr]=Chose\n\
             Keywords=one;t\\;wo;\nIcon=pic\nTerminal=true\nPath=/a\\sb\n\
             [Desktop Action x]\nName=Other\nNoDisplay=true\n",
        );
        let expected = App {
            name: "A".into(),
            generic_name: "Ding".into(),
            keywords: vec!["one".into(), "t;wo".into()],
            icon: "pic".into(),
            exec: "a".into(),
            directory: "/a b".into(),
            terminal: true,
            ..App::default()
        };
        assert_eq!(app, Some(expected));
    }

    #[test]
    fn hides_what_should_be_hidden() {
        for shown in [
            "OnlyShowIn=GNOME;mango;",
            "NotShowIn=GNOME;",
            "NoDisplay=false",
            "TryExec=sh",
            "TryExec=/bin/sh",
            // The first desktop decides.
            "OnlyShowIn=mango;\nNotShowIn=wlroots;",
        ] {
            assert!(entry(shown).is_some(), "{shown}");
        }
        for hidden in [
            "NoDisplay=true",
            "Hidden=true",
            "OnlyShowIn=GNOME;",
            "OnlyShowIn=",
            "NotShowIn=wlroots",
            "TryExec=no-such-program",
            "TryExec=/etc/passwd",
        ] {
            assert!(entry(hidden).is_none(), "{hidden}");
        }
        for broken in ["", "[Desktop Entry]", "Type=Application\nName=A\nExec=a"] {
            assert_eq!(parse(broken, &environment()), None);
        }
        let link = "[Desktop Entry]\nType=Link\nName=A\nExec=a";
        assert_eq!(parse(link, &environment()), None);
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
            assert_eq!(command(exec).unwrap(), expected, "{exec}");
        }
        for bad in ["", "%f", "\"\"", "a \"b", "a %x", "a %"] {
            assert!(command(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn earlier_directories_win() {
        let name = format!("chick-launch-apps-{}", std::process::id());
        let base = std::env::temp_dir().join(name);
        let write = |path: &str, text: &str| {
            let path = base.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("[Desktop Entry]\nType=Application\n{text}")).unwrap();
        };
        write("home/a.desktop", "Name=z\nExec=mine");
        write("home/hidden.desktop", "Hidden=true");
        write("shared/a.desktop", "Name=a\nExec=other");
        write("shared/hidden.desktop", "Name=b\nExec=b");
        write("shared/kde/c.desktop", "Name=C\nExec=c");
        write("shared/kde/readme.txt", "Name=d\nExec=d");
        std::os::unix::fs::symlink(base.join("shared"), base.join("shared/loop")).unwrap();

        let directories = [base.join("none"), base.join("home"), base.join("shared")];
        let apps = find(&directories, &environment());
        let mut found: Vec<_> = apps.iter().map(|a| (&*a.id, &*a.exec)).collect();
        found.retain(|(id, _)| !id.starts_with("loop-"));
        assert_eq!(found, [("kde-c.desktop", "c"), ("a.desktop", "mine")]);
        fs::remove_dir_all(&base).unwrap();
    }
}
