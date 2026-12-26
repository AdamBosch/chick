//! Finds the installed applications, following the desktop entry specification.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chick_common::desktop::{self, Entry};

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
            locales: desktop::locales(&locale.unwrap_or_default()),
            programs: std::env::split_paths(&programs).collect(),
        }
    }

    /// Whether there is such a program. Takes a name or an absolute path.
    pub fn has_program(&self, name: &str) -> bool {
        desktop::has_program(name, &self.programs)
    }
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
    let entry = Entry::parse(text);
    if entry.text("Type") != "Application" || entry.is_true("NoDisplay") || entry.is_true("Hidden")
    {
        return None;
    }
    let lists = |key, desktop: &String| entry.list(key).contains(desktop);
    let decision = environment.desktops.iter().find_map(|desktop| {
        let only = lists("OnlyShowIn", desktop).then_some(true);
        only.or(lists("NotShowIn", desktop).then_some(false))
    });
    if !decision.unwrap_or(!entry.has("OnlyShowIn")) {
        return None;
    }
    let needs = entry.text("TryExec");
    if !needs.is_empty() && !environment.has_program(&needs) {
        return None;
    }

    let translated = |key| entry.translated(key, &environment.locales);
    let app = App {
        name: translated("Name"),
        generic_name: translated("GenericName"),
        keywords: entry.translated_list("Keywords", &environment.locales),
        icon: translated("Icon"),
        exec: entry.text("Exec"),
        directory: entry.text("Path"),
        terminal: entry.is_true("Terminal"),
        ..App::default()
    };
    (!app.name.is_empty() && !app.exec.trim().is_empty()).then_some(app)
}

impl App {
    /// The program and its arguments, without a terminal.
    pub fn command(&self) -> Result<Vec<String>, String> {
        desktop::command(&self.exec, &self.name, &self.icon, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment() -> Environment {
        Environment {
            desktops: vec!["mango".into(), "wlroots".into()],
            locales: desktop::locales("de_CH.UTF-8"),
            programs: vec!["/bin".into()],
        }
    }

    fn entry(lines: &str) -> Option<App> {
        let text = format!("[Desktop Entry]\nType=Application\nName=A\nExec=a\n{lines}");
        parse(&text, &environment())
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
