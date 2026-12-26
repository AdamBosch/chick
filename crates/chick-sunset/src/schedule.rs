//! The config file, and which look belongs to which moment.

use jiff::civil::{DateTime, Time};
use jiff::{SignedDuration, Timestamp, ToSpan, ZonedDateTime};
use serde::{Deserialize, Deserializer, de};

use crate::color::{COLDEST, Look, NEUTRAL, WARMEST};

/// A transition is made of this many steps, so that none can be seen.
const STEPS: i32 = 120;
const SHORTEST_STEP: SignedDuration = SignedDuration::from_millis(100);
/// Changing the time zone does not wake the program. This limits how long that
/// can go unnoticed.
const LONGEST_WAIT: SignedDuration = SignedDuration::from_hours(1);

/// A checked config file.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "Config")]
pub struct Schedule {
    /// At least one, sorted by time.
    profiles: Vec<Profile>,
    transition: SignedDuration,
}

/// The config file as written.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    /// In seconds.
    transition: u32,
    profiles: Vec<Profile>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    /// When it starts, in local time. It lasts until the next one.
    #[serde(deserialize_with = "time")]
    time: Time,
    #[serde(default = "neutral", deserialize_with = "temperature")]
    temperature: u32,
    #[serde(default = "normal_gamma", deserialize_with = "gamma")]
    gamma: f64,
}

/// What to do at some moment.
#[derive(Debug, PartialEq)]
pub struct Step {
    pub look: Look,
    /// When to ask again.
    pub until: Timestamp,
}

impl Default for Config {
    fn default() -> Self {
        let profile = |hour, temperature| Profile {
            time: Time::constant(hour, 0, 0, 0),
            temperature,
            gamma: 1.0,
        };
        Self {
            transition: 60,
            profiles: vec![profile(6, NEUTRAL), profile(21, 4000)],
        }
    }
}

impl Default for Schedule {
    fn default() -> Self {
        let Config {
            transition,
            profiles,
        } = Config::default();
        Self {
            profiles,
            transition: SignedDuration::from_secs(transition.into()),
        }
    }
}

impl TryFrom<Config> for Schedule {
    type Error = String;

    fn try_from(config: Config) -> Result<Self, String> {
        let mut profiles = config.profiles;
        profiles.sort_by_key(|profile| profile.time);
        let transition = SignedDuration::from_secs(config.transition.into());

        let Some(first) = profiles.first() else {
            return Err("`profiles` is empty, but at least one is needed".into());
        };
        // Each profile with the one after it. The first follows the last.
        let next = profiles[1..].iter().chain([first]);
        for (profile, next) in profiles.iter().zip(next) {
            let mut gap = profile.time.duration_until(next.time);
            if gap.is_negative() {
                gap += SignedDuration::from_hours(24);
            }
            let (from, to) = (profile.time, next.time);
            if profiles.len() > 1 && gap.is_zero() {
                return Err(format!("two profiles start at {from}"));
            }
            if profiles.len() > 1 && gap < transition {
                return Err(format!(
                    "`transition` is longer than the time from {from} to {to}"
                ));
            }
        }
        Ok(Self {
            profiles,
            transition,
        })
    }
}

impl Profile {
    fn look(&self) -> Look {
        Look {
            temperature: self.temperature.into(),
            gamma: self.gamma,
        }
    }
}

impl Schedule {
    /// Only looks at the given time, never at earlier calls. That way it is
    /// right after a suspend or a clock change too.
    pub fn at(&self, now: &ZonedDateTime) -> Step {
        let starts = self.starts_around(now);
        let now = now.timestamp();
        let split = starts.partition_point(|(start, _)| *start <= now);
        let (past, future) = starts.split_at(split);

        let mut wait = LONGEST_WAIT;
        if let Some((next, _)) = future.first() {
            wait = wait.min(next.duration_since(now));
        }
        let look = match past {
            [.., (_, previous), (start, current)] => {
                let elapsed = now.duration_since(*start);
                if elapsed < self.transition {
                    let step = (self.transition / STEPS).max(SHORTEST_STEP);
                    wait = wait.min(step).min(self.transition - elapsed);
                    let progress = elapsed.as_secs_f64() / self.transition.as_secs_f64();
                    previous.look().towards(current.look(), progress)
                } else {
                    current.look()
                }
            }
            // Only at the very first dates that exist.
            _ => Look::NEUTRAL,
        };
        let until = now.saturating_add(wait).unwrap_or(Timestamp::MAX);
        Step { look, until }
    }

    /// Every start from two days ago, so that there are always two in the past,
    /// until tomorrow. Sorted.
    fn starts_around(&self, now: &ZonedDateTime) -> Vec<(Timestamp, &Profile)> {
        let days = (-2..=1).filter_map(|days: i64| now.date().checked_add(days.days()).ok());
        let mut starts: Vec<_> = days
            .flat_map(|date| self.profiles.iter().map(move |profile| (date, profile)))
            .filter_map(|(date, profile)| {
                // A time skipped by daylight saving starts an hour later.
                let start = DateTime::from_parts(date, profile.time);
                let start = start.to_zoned_datetime(now.time_zone().clone()).ok()?;
                Some((start.timestamp(), profile))
            })
            .collect();
        starts.sort_by_key(|(start, _)| *start);
        starts
    }
}

fn neutral() -> u32 {
    NEUTRAL
}

fn normal_gamma() -> f64 {
    1.0
}

fn time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Time, D::Error> {
    let text = String::deserialize(deserializer)?;
    Time::strptime("%H:%M", &text)
        .map_err(|_| de::Error::custom(format!("invalid time {text:?}, expected \"HH:MM\"")))
}

fn temperature<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    check_temperature(u32::deserialize(deserializer)?).map_err(de::Error::custom)
}

pub fn check_temperature(kelvin: u32) -> Result<u32, String> {
    if (WARMEST..=COLDEST).contains(&kelvin) {
        Ok(kelvin)
    } else {
        Err(format!(
            "the temperature must be from {WARMEST} to {COLDEST} kelvin, not {kelvin}"
        ))
    }
}

fn gamma<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let gamma = f64::deserialize(deserializer)?;
    // Beyond this the screen is hard to read, and so is the config to repair it.
    if (0.3..=3.0).contains(&gamma) {
        Ok(gamma)
    } else {
        Err(de::Error::custom("gamma must be from 0.3 to 3"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(schedule: &Schedule, time: &str) -> (u32, String) {
        let now: ZonedDateTime = format!("{time}[Europe/Amsterdam]").parse().unwrap();
        let step = schedule.at(&now);
        let until = step.until.to_zoned_datetime(now.time_zone().clone());
        let until = until.strftime("%d %H:%M:%S%.f").to_string();
        (step.look.temperature.round() as u32, until)
    }

    fn parse(text: &str) -> Result<Schedule, String> {
        toml::from_str(text).map_err(|error| error.message().to_owned())
    }

    #[test]
    fn follows_the_default_schedule() {
        let schedule = Schedule::default();
        let cases = [
            ("2026-12-26T00:00", 4000, "26 01:00:00"),
            ("2026-12-26T05:59:59", 4000, "26 06:00:00"),
            // The start and the end of a transition.
            ("2026-12-26T06:00", 4000, "26 06:00:00.5"),
            ("2026-12-26T06:00:59.9", 6493, "26 06:01:00"),
            ("2026-12-26T06:01", 6500, "26 07:01:00"),
            ("2026-12-26T20:30", 6500, "26 21:00:00"),
            ("2026-12-26T21:00:30", 4952, "26 21:00:30.5"),
            ("2026-12-26T21:01", 4000, "26 22:01:00"),
            ("2026-12-26T23:30", 4000, "27 00:30:00"),
        ];
        for (time, temperature, until) in cases {
            assert_eq!(at(&schedule, time), (temperature, until.into()), "{time}");
        }
    }

    #[test]
    fn is_right_after_sleeping_through_a_change() {
        // Asleep from 20:59 to 23:00: the answer only depends on the new time.
        let schedule = Schedule::default();
        assert_eq!(at(&schedule, "2026-12-26T20:59").0, 6500);
        assert_eq!(at(&schedule, "2026-12-26T23:00").0, 4000);
    }

    #[test]
    fn one_profile_lasts_all_day() {
        let schedule = parse("[[profiles]]\ntime = \"12:00\"\ntemperature = 3000").unwrap();
        for time in ["2026-12-26T11:59", "2026-12-26T12:00", "2026-12-26T12:01"] {
            assert_eq!(at(&schedule, time).0, 3000);
        }
    }

    #[test]
    fn transitions_cross_midnight() {
        let text = "transition = 3600
            [[profiles]]
            time = \"23:30\"
            temperature = 4000
            [[profiles]]
            time = \"08:00\"";
        let schedule = parse(text).unwrap();
        let expected = (4952, "27 00:00:30".into());
        assert_eq!(at(&schedule, "2026-12-27T00:00"), expected);
    }

    #[test]
    fn follows_daylight_saving() {
        let text = "transition = 0
            [[profiles]]
            time = \"02:30\"
            temperature = 3000
            [[profiles]]
            time = \"12:00\"";
        let schedule = parse(text).unwrap();
        // 02:00 to 03:00 does not exist on this day.
        let spring = at(&schedule, "2026-03-29T01:59");
        assert_eq!(spring, (6500, "29 03:30:00".into()));
        assert_eq!(at(&schedule, "2026-03-29T03:30").0, 3000);
        // 02:30 comes twice on this day. The first one counts.
        assert_eq!(at(&schedule, "2026-10-25T02:30+02:00").0, 3000);
        assert_eq!(at(&schedule, "2026-10-25T02:00+01:00").0, 3000);
    }

    #[test]
    fn empty_config_is_the_default() {
        assert_eq!(parse("").unwrap(), Schedule::default());
        assert_eq!(parse("transition = 60").unwrap(), Schedule::default());
    }

    #[test]
    fn profiles_may_be_in_any_order_and_leave_out_keys() {
        let text = "[[profiles]]
            time = \"21:00\"
            temperature = 4000
            [[profiles]]
            time = \"6:00\"";
        assert_eq!(parse(text).unwrap(), Schedule::default());
    }

    #[test]
    fn rejects_bad_configs() {
        let profile = |keys: &str| format!("[[profiles]]\n{keys}");
        let twice = profile("time = \"06:00\"\n").repeat(2);
        let close =
            "transition = 601\n[[profiles]]\ntime = \"23:55\"\n[[profiles]]\ntime = \"00:05\"";
        for (text, expected) in [
            ("profiles = []", "at least one"),
            (&twice, "two profiles"),
            (close, "longer than"),
            ("transition = -1", "invalid value"),
            (&profile("temperature = 4000"), "missing field `time`"),
            (&profile("time = \"25:00\""), "invalid time"),
            (&profile("time = \"evening\""), "invalid time"),
            (&profile("time = \"06:00\"\ntemperature = 400"), "from 1700"),
            (&profile("time = \"06:00\"\ngamma = 0"), "gamma must"),
            (&profile("time = \"06:00\"\ngamma = nan"), "gamma must"),
            (&profile("time = \"06:00\"\ntemp = 4000"), "unknown field"),
        ] {
            let error = parse(text).unwrap_err();
            assert!(error.contains(expected), "{text}: {error}");
        }
    }
}
