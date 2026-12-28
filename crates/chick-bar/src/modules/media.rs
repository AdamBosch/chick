//! What is playing, from any player with an MPRIS interface.

use std::io;

use chick_ui::client::protocol::wl_output::WlOutput;
use chick_ui::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, Span, markup};
use zbus::message::Type;
use zbus::{Connection, MatchRule};

use super::{Item, Look, Module, Slot};
use crate::bus::{self, Bus, Values, Watcher, get};
use crate::config;

const PREFIX: &str = "org.mpris.MediaPlayer2";
const PATH: &str = "/org/mpris/MediaPlayer2";
const INTERFACE: &str = "org.mpris.MediaPlayer2.Player";
const LONGEST_TEXT: usize = 200;

pub struct Media {
    max_length: usize,
    track: Option<Track>,
    watcher: Watcher,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Track {
    /// The player, without the start that all have.
    player: String,
    playing: bool,
    title: String,
    artist: String,
    album: String,
}

impl Media {
    pub fn start(slot: Slot<Self>, config: &config::Media) -> io::Result<Self> {
        let tracks = slot.receive(|media: &mut Self, track| media.track = track)?;
        let signals = MatchRule::builder()
            .msg_type(Type::Signal)
            .path(PATH)
            .interface("org.freedesktop.DBus.Properties")
            .build()
            .map_err(io::Error::other)?;
        let rules = config.clone();
        let read = async move |connection: &Connection| read(connection, &rules).await;
        Ok(Self {
            max_length: config.max_length,
            track: None,
            watcher: bus::watch(&slot.bus, Bus::Session, PREFIX, signals, tracks, read)?,
        })
    }
}

async fn read(connection: &Connection, rules: &config::Media) -> zbus::Result<Option<Track>> {
    let place = (
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    );
    let names: Vec<String> = bus::ask(connection, place, "ListNames", &()).await?;
    let mut tracks = Vec::new();
    for name in names {
        let Some(player) = name
            .strip_prefix(PREFIX)
            .and_then(|name| name.strip_prefix('.'))
        else {
            continue;
        };
        if rank(player, rules).is_none() {
            continue;
        }
        // One that does not answer must not hide the others.
        match bus::properties(connection, &name, PATH, INTERFACE).await {
            Ok(values) => tracks.extend(parse(player, &values)),
            Err(error) => tracing::debug!("cannot ask {name}: {error}"),
        }
    }
    Ok(choose(tracks, rules))
}

/// Whether `player` is `name`, or one of several copies of it.
fn is_player(player: &str, name: &str) -> bool {
    let rest = player.strip_prefix(name);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Lower is better. `None` if it should not be shown.
fn rank(player: &str, rules: &config::Media) -> Option<usize> {
    // `playerctld` repeats what the others say.
    let ignored = rules.ignore.iter().any(|name| is_player(player, name));
    if ignored || is_player(player, "playerctld") {
        return None;
    }
    if rules.players.is_empty() {
        return Some(0);
    }
    (rules.players.iter()).position(|name| is_player(player, name))
}

/// `None` if it is stopped.
fn parse(player: &str, values: &Values) -> Option<Track> {
    let playing = match get::<String>(values, "PlaybackStatus")?.as_str() {
        "Playing" => true,
        "Paused" => false,
        _ => return None,
    };
    let metadata: Values = get(values, "Metadata")?;
    let text = |name| get::<String>(&metadata, name).unwrap_or_default();
    let artists: Vec<String> = get(&metadata, "xesam:artist").unwrap_or_default();
    let clean = |text: &str| markup::clean(text, LONGEST_TEXT).replace('\n', " ");
    Some(Track {
        player: player.into(),
        playing,
        title: clean(&text("xesam:title")),
        artist: clean(&artists.join(", ")),
        album: clean(&text("xesam:album")),
    })
}

/// What plays comes first, then what the user prefers.
fn choose(tracks: Vec<Track>, rules: &config::Media) -> Option<Track> {
    let order = |track: &Track| {
        let rank = rank(&track.player, rules);
        (!track.playing, rank, track.player.clone())
    };
    tracks.into_iter().min_by_key(order)
}

impl Module for Media {
    fn view(&self, _: &WlOutput) -> Vec<Item> {
        let show = |track: &Track| {
            let icon = if track.playing {
                '\u{f04b}'
            } else {
                '\u{f04c}'
            };
            let mut item = Item::new(format!("{icon} "));
            item.text.push(Span {
                text: shorten(&describe(track), self.max_length),
                italic: !track.playing,
                ..Span::default()
            });
            let look = if track.playing {
                Look::Normal
            } else {
                Look::Muted
            };
            item.look(look).clickable(true)
        };
        self.track.iter().map(show).collect()
    }

    fn tooltip(&self, _: u32) -> Option<Vec<Span>> {
        let track = self.track.as_ref()?;
        let title = Span {
            text: track.title.clone(),
            bold: true,
            ..Span::default()
        };
        let lines = [&track.artist, &track.album];
        let lines = lines.into_iter().filter(|line| !line.is_empty());
        let rest: String = lines.map(|line| format!("\n{line}")).collect();
        let rest = Span {
            text: rest,
            ..Span::default()
        };
        Some(vec![title, rest])
    }

    fn press(&mut self, _: u32, button: u32) {
        let method = match button {
            BTN_LEFT => "PlayPause",
            BTN_MIDDLE => "Previous",
            BTN_RIGHT => "Next",
            _ => return,
        };
        if let Some(track) = &self.track {
            let service = format!("{PREFIX}.{}", track.player);
            (self.watcher).call((service, PATH.into(), INTERFACE), method, ());
        }
    }
}

fn describe(track: &Track) -> String {
    match (track.artist.as_str(), track.title.as_str()) {
        ("", "") => track.player.clone(),
        ("", title) => title.into(),
        (artist, "") => artist.into(),
        (artist, title) => format!("{artist} - {title}"),
    }
}

/// Cuts off text after `limit` characters.
fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.into();
    }
    let start: String = text.chars().take(limit.saturating_sub(1)).collect();
    format!("{}…", start.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use zbus::{OwnedVariant, Variant};

    fn track(player: &str, playing: bool) -> Track {
        Track {
            player: player.into(),
            playing,
            ..Track::default()
        }
    }

    #[test]
    fn chooses_a_player() {
        let any = config::Media::default();
        let all = vec![track("a", false), track("vlc.instance1", true)];
        assert_eq!(choose(all.clone(), &any).unwrap().player, "vlc.instance1");
        assert_eq!(choose(vec![], &any), None);
        assert_eq!(rank("playerctld", &any), None);

        let rules = config::Media {
            players: vec!["spotify".into(), "vlc".into()],
            ignore: vec!["firefox".into()],
            ..config::Media::default()
        };
        assert_eq!(rank("vlc.instance1", &rules), Some(1));
        assert_eq!(rank("vlcx", &rules), None);
        assert_eq!(rank("firefox.instance_1_15", &rules), None);
        let both = vec![track("vlc", true), track("spotify", true)];
        assert_eq!(choose(both, &rules).unwrap().player, "spotify");
    }

    #[test]
    fn reads_a_track() {
        let metadata: HashMap<String, Variant<'static>> = HashMap::from([
            ("xesam:title".into(), Variant::from("One\nTwo")),
            ("xesam:artist".into(), Variant::from(vec!["A", "B"])),
            ("mpris:length".into(), Variant::from(5i64)),
        ]);
        let own = |value: Variant<'static>| OwnedVariant::try_from(value).unwrap();
        let mut values = Values::from([
            ("PlaybackStatus".into(), own(Variant::from("Paused"))),
            ("Metadata".into(), own(Variant::from(metadata))),
        ]);
        let track = parse("x", &values).unwrap();
        assert_eq!(describe(&track), "A, B - One Two");
        assert!(!track.playing);
        values.insert("PlaybackStatus".into(), own(Variant::from("Stopped")));
        assert_eq!(parse("x", &values), None);
    }

    #[test]
    fn shortens() {
        assert_eq!(shorten("åäö", 3), "åäö");
        assert_eq!(shorten("ab cdef", 4), "ab…");
        assert_eq!(shorten("ab", 0), "…");
    }
}
