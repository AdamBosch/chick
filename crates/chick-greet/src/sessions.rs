//! The desktops to choose from.
//!
//! The daemon only checks that an ID is harmless. The files are read by the login screen,
//! to show the names, and by `chick-greet-session`, which runs as the user.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chick_common::desktop::{self, Entry};

/// Files in the first one replace those in the second one.
pub const DIRECTORIES: [&str; 2] = [
    "/usr/local/share/wayland-sessions",
    "/usr/share/wayland-sessions",
];

/// Real ones have a few kB.
const LARGEST_FILE: u64 = 1 << 20;
const LONGEST_ID: usize = 100;
/// In characters.
const LONGEST_NAME: usize = 60;

/// A desktop to offer.
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// The name of the file, without `.desktop`.
    pub id: String,
    pub name: String,
}

/// How to start a desktop.
#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    /// The program and its arguments.
    pub command: Vec<String>,
    /// For `XDG_CURRENT_DESKTOP`.
    pub desktops: Vec<String>,
}

/// Whether this can be the name of a session file, and nothing else: no path, no option
/// for a program, and nothing that means something in a shell.
pub fn is_id(text: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.+".contains(&byte);
    text.len() <= LONGEST_ID
        && text.starts_with(|first: char| first.is_ascii_alphanumeric() || first == '_')
        && text.bytes().all(allowed)
}

/// All sessions to show, sorted by name. `programs` are the directories of `PATH`.
pub fn find(directories: &[PathBuf], programs: &[PathBuf], locales: &[String]) -> Vec<Session> {
    let mut files = BTreeMap::new();
    for directory in directories {
        let Ok(entries) = fs::read_dir(directory) else {
            // Most systems have only one of them.
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let id = name.to_str().and_then(|name| name.strip_suffix(".desktop"));
            if let Some(id) = id.filter(|id| is_id(id)) {
                files.entry(id.to_owned()).or_insert_with(|| entry.path());
            }
        }
    }
    let show = |(id, path): (String, PathBuf)| {
        let entry = read(&path)
            .inspect_err(|error| tracing::warn!("cannot read {}: {error}", path.display()))
            .ok()?;
        let needs = entry.text("TryExec");
        let missing = !needs.is_empty() && !desktop::has_program(&needs, programs);
        if entry.is_true("Hidden") || entry.is_true("NoDisplay") || missing {
            return None;
        }
        if let Err(error) = command(&entry, &path) {
            tracing::warn!("not showing {}: {error}", path.display());
            return None;
        }
        let name = entry.translated("Name", locales);
        let name: String = name.replace(char::is_control, " ");
        let name: String = name.trim().chars().take(LONGEST_NAME).collect();
        let name = if name.is_empty() { id.clone() } else { name };
        Some(Session { id, name })
    };
    let mut sessions: Vec<Session> = files.into_iter().filter_map(show).collect();
    sessions.sort_by_cached_key(|session| session.name.to_lowercase());
    sessions
}

/// How to start the session with this ID. The error is for the user.
pub fn load(directories: &[PathBuf], id: &str) -> Result<Start, String> {
    if !is_id(id) {
        return Err(format!("{id:?} is not the name of a session"));
    }
    let paths = directories
        .iter()
        .map(|directory| directory.join(format!("{id}.desktop")));
    for path in paths {
        let entry = match read(&path) {
            Ok(entry) => entry,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        let command =
            command(&entry, &path).map_err(|error| format!("{}: {error}", path.display()))?;
        let mut desktops = entry.list("DesktopNames");
        // They are separated by `:` later.
        desktops.retain(|name| !name.contains([':', '\0']));
        return Ok(Start { command, desktops });
    }
    Err(format!("there is no session {id:?}"))
}

fn read(path: &Path) -> io::Result<Entry> {
    let info = fs::metadata(path)?;
    // Opening a pipe could block forever.
    if !info.is_file() || info.len() > LARGEST_FILE {
        return Err(io::Error::other("this is not a session file"));
    }
    Ok(Entry::parse(&String::from_utf8_lossy(&fs::read(path)?)))
}

fn command(entry: &Entry, path: &Path) -> Result<Vec<String>, String> {
    let (name, icon) = (entry.text("Name"), entry.text("Icon"));
    let command = desktop::command(&entry.text("Exec"), &name, &icon, path)?;
    if command.iter().any(|word| word.contains('\0')) {
        return Err("its Exec key has a null character".into());
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("chick-greet-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir_all(path.join("local")).unwrap();
            fs::create_dir_all(path.join("usr")).unwrap();
            Self(path)
        }

        fn write(&self, path: &str, lines: &str) {
            let text = format!("[Desktop Entry]\nType=Application\n{lines}\n");
            fs::write(self.0.join(path), text).unwrap();
        }

        fn directories(&self) -> [PathBuf; 3] {
            ["none", "local", "usr"].map(|name| self.0.join(name))
        }

        fn names(&self) -> Vec<(String, String)> {
            let sessions = find(&self.directories(), &["/bin".into()], &["de".into()]);
            sessions.into_iter().map(|s| (s.id, s.name)).collect()
        }

        fn load(&self, id: &str) -> Result<Start, String> {
            load(&self.directories(), id)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn ids_are_harmless() {
        for good in ["chick", "mango", "plasma-wayland", "gnome_1.2+x", "_a", "3"] {
            assert!(is_id(good), "{good}");
        }
        for bad in [
            "", ".", "..", ".hidden", "-option", "--", "a/b", "../a", "/a", "a b", "a;b", "$a",
            "a'b", "a\"b", "a\0", "a\n", "å", "a`b", "a\\b", "~a", "+a",
        ] {
            assert!(!is_id(bad), "{bad:?}");
        }
        assert!(is_id(&"a".repeat(LONGEST_ID)));
        assert!(!is_id(&"a".repeat(LONGEST_ID + 1)));
    }

    #[test]
    fn lists_what_can_be_chosen() {
        let folder = Folder::new("list");
        folder.write("local/chick.desktop", "Name=chick\nExec=chick-wm --session");
        folder.write("usr/chick.desktop", "Name=Old\nExec=old");
        folder.write(
            "usr/mango.desktop",
            "Name=Mango\nName[de]=Birne\nExec=mango",
        );
        folder.write("usr/noname.desktop", "Exec=x\nTryExec=sh");
        folder.write(
            "usr/long.desktop",
            &format!("Exec=x\nName={}", "z".repeat(500)),
        );
        // Hides the one in the other directory too.
        folder.write("local/hidden.desktop", "Hidden=true\nExec=x");
        folder.write("usr/hidden.desktop", "Name=Hidden\nExec=x");
        folder.write("usr/nodisplay.desktop", "NoDisplay=true\nExec=x");
        folder.write(
            "usr/missing.desktop",
            "Name=M\nExec=x\nTryExec=no-such-program",
        );
        folder.write("usr/noexec.desktop", "Name=N");
        folder.write("usr/badexec.desktop", "Name=N\nExec=a \"b");
        folder.write("usr/readme.txt", "Name=N\nExec=a");
        folder.write("usr/a b.desktop", "Name=N\nExec=a");
        symlink("/dev/zero", folder.0.join("usr/zero.desktop")).unwrap();
        fs::create_dir(folder.0.join("usr/folder.desktop")).unwrap();

        let long = "z".repeat(LONGEST_NAME);
        let expected = [
            ("mango", "Birne"),
            ("chick", "chick"),
            ("noname", "noname"),
            ("long", &long),
        ];
        let expected = expected.map(|(id, name)| (id.to_owned(), name.to_owned()));
        assert_eq!(folder.names(), expected);
    }

    #[test]
    fn loads_a_session() {
        let folder = Folder::new("load");
        folder.write(
            "usr/mango.desktop",
            "Name=Mango\nDesktopNames=mango;wl:x;wlroots\nExec=\"/opt/my mango\" --x %U",
        );
        folder.write("usr/broken.desktop", "Name=B");
        let expected = Start {
            command: vec!["/opt/my mango".into(), "--x".into()],
            desktops: vec!["mango".into(), "wlroots".into()],
        };
        assert_eq!(folder.load("mango"), Ok(expected));
        assert!(folder.load("broken").unwrap_err().contains("no program"));
        assert!(folder.load("other").unwrap_err().contains("no session"));
        assert!(folder.load("../usr/mango").is_err());
        folder.write("local/mango.desktop", "Exec=mine");
        assert_eq!(folder.load("mango").unwrap().command, ["mine"]);
    }

    #[test]
    fn reads_the_ones_in_this_repository() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../chick-wm/session");
        let start = load(&[folder.into()], "chick").unwrap();
        assert_eq!(start.command, ["chick-wm", "--session"]);
        assert_eq!(start.desktops, ["chick"]);
    }
}
