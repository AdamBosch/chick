//! The last user and session, to offer them again.

use std::fs;
use std::io;
use std::path::Path;

use chick_greet::sessions::is_id;

/// Only root can write there.
const FILE: &str = "/var/lib/chick-greet/last";

/// Both can be empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Last {
    pub user: String,
    pub session: String,
}

impl Last {
    pub fn load() -> Self {
        Self::load_from(Path::new(FILE))
    }

    fn load_from(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                tracing::warn!("cannot read {}: {error}", path.display());
                Self::default()
            }
        }
    }

    fn parse(text: &str) -> Self {
        let mut lines = text.lines();
        let mut line = || lines.next().unwrap_or_default().to_owned();
        let (user, session) = (line(), line());
        let session = if is_id(&session) {
            session
        } else {
            String::new()
        };
        Self { user, session }
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(Path::new(FILE))
    }

    fn save_to(&self, path: &Path) -> io::Result<()> {
        // A crash in between must not leave half a file.
        let new = path.with_extension("new");
        fs::write(&new, format!("{}\n{}\n", self.user, self.session))?;
        fs::rename(&new, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers() {
        let name = format!("chick-greet-last-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        assert_eq!(Last::load_from(&path), Last::default());
        let last = Last {
            user: "anna".into(),
            session: "mango".into(),
        };
        last.save_to(&path).unwrap();
        assert_eq!(Last::load_from(&path), last);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_broken_file_is_no_problem() {
        assert_eq!(Last::parse(""), Last::default());
        assert_eq!(Last::parse("anna\n../x").session, "");
        assert_eq!(Last::parse("anna").user, "anna");
    }
}
