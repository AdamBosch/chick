//! Remembers how often applications are started.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// After this time a start counts half, so that habits can change.
const HALF_LIFE: f64 = 30.0 * 24.0 * 3600.0;
/// About half a year after a single start.
const FORGET_BELOW: f64 = 0.015;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Usage {
    /// How many starts it is worth, at the time of the last one.
    score: f64,
    /// Seconds since 1970.
    last: u64,
}

impl Usage {
    fn at(self, now: u64) -> f64 {
        // The clock may have been set back.
        let age = now.saturating_sub(self.last) as f64;
        self.score * 0.5f64.powf(age / HALF_LIFE)
    }
}

pub struct History {
    path: PathBuf,
    entries: BTreeMap<String, Usage>,
}

impl History {
    /// Without a readable file it starts out empty.
    pub fn load(path: PathBuf) -> Self {
        let text = fs::read(&path).unwrap_or_else(|error| {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!("cannot read {}: {error}", path.display());
            }
            Vec::new()
        });
        let entries = parse(&String::from_utf8_lossy(&text));
        Self { path, entries }
    }

    /// How often it was started lately. 0 is never.
    pub fn usage(&self, id: &str, now: u64) -> f64 {
        self.entries.get(id).map_or(0.0, |usage| usage.at(now))
    }

    pub fn add(&mut self, id: &str, now: u64) {
        let score = self.usage(id, now) + 1.0;
        self.entries.insert(id.into(), Usage { score, last: now });
        self.entries.retain(|_, usage| usage.at(now) > FORGET_BELOW);
    }

    pub fn save(&self) -> io::Result<()> {
        let directory = self.path.parent().unwrap_or(Path::new("/"));
        // Others should not see what the user does.
        let mut builder = DirBuilder::new();
        builder.recursive(true).mode(0o700).create(directory)?;
        // Being stopped halfway leaves the old file.
        let new = self.path.with_extension("new");
        fs::write(&new, format(&self.entries))?;
        fs::rename(new, &self.path)
    }
}

pub fn now() -> u64 {
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    time.map_or(0, |time| time.as_secs())
}

/// Each line has the score, the time and the application.
fn parse(text: &str) -> BTreeMap<String, Usage> {
    let entries = text.lines().filter_map(|line| {
        let mut parts = line.splitn(3, ' ');
        let score = parts.next()?.parse::<f64>().ok()?;
        let last = parts.next()?.parse().ok()?;
        let id = parts.next()?;
        let valid = score.is_finite() && score > 0.0;
        valid.then(|| (id.to_owned(), Usage { score, last }))
    });
    entries.collect()
}

fn format(entries: &BTreeMap<String, Usage>) -> String {
    let lines = entries.iter().filter(|(id, _)| !id.contains('\n'));
    lines
        .map(|(id, usage)| format!("{:.4} {} {id}\n", usage.score, usage.last))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 3600;

    fn empty() -> History {
        History {
            path: "/nonexistent/file".into(),
            entries: BTreeMap::new(),
        }
    }

    #[test]
    fn recent_starts_count_more() {
        let mut history = empty();
        for _ in 0..3 {
            history.add("old", 1000);
        }
        assert_eq!(history.usage("old", 1000), 3.0);
        let later = 1000 + 60 * DAY;
        assert_eq!(history.usage("old", later), 0.75);
        history.add("new", later);
        assert!(history.usage("new", later) > history.usage("old", later));
        assert_eq!(history.usage("other", later), 0.0);
        // As if the clock was set back.
        assert_eq!(history.usage("new", 0), 1.0);

        history.add("new", 1000 + 400 * DAY);
        assert!(!history.entries.contains_key("old"), "not forgotten");
    }

    #[test]
    fn survives_a_round_trip_and_damage() {
        let mut history = empty();
        history.add("a.desktop", 5);
        history.add("with space.desktop", 7);
        assert_eq!(parse(&format(&history.entries)), history.entries);
        assert!(parse("\nx\n1.0\n1.0 x y\nNaN 5 a\n-1 5 a\n1 5").is_empty());
    }

    #[test]
    fn saves_for_the_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let name = format!("chick-launch-history-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        let mut history = History::load(directory.join("history"));
        history.add("a", 5);
        history.save().unwrap();
        history.save().unwrap();
        let mode = fs::metadata(&directory).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(History::load(history.path.clone()).usage("a", 5), 1.0);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        fs::remove_dir_all(&directory).unwrap();
    }
}
