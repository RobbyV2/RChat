//! Schedules: when the next slot comes due. Times are unix seconds; slots follow the wall clock
//! of the automation's time zone.

use crate::validate::{Check, Problem, Reason};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

/// A wall-clock time, written `HH:MM`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Clock {
    pub hour: u8,
    pub minute: u8,
}

impl Clock {
    pub fn ok(self) -> bool {
        self.hour < 24 && self.minute < 60
    }
}

impl FromStr for Clock {
    type Err = String;

    fn from_str(s: &str) -> Result<Clock, String> {
        let two = |part: &str| match part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit()) {
            true => part.parse::<u8>().ok(),
            false => None,
        };
        let clock = s
            .split_once(':')
            .and_then(|(h, m)| Some((two(h)?, two(m)?)))
            .map(|(hour, minute)| Clock { hour, minute });
        match clock {
            Some(c) if c.ok() => Ok(c),
            _ => Err(format!("not a time: {s}")),
        }
    }
}

impl TryFrom<String> for Clock {
    type Error = String;

    fn try_from(s: String) -> Result<Clock, String> {
        s.parse()
    }
}

impl fmt::Display for Clock {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

impl From<Clock> for String {
    fn from(c: Clock) -> String {
        c.to_string()
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Repeat {
    /// Once, at a unix time.
    Once {
        at: i64,
    },
    /// Every N minutes, counted from `from` or from the unix epoch.
    Every {
        minutes: u32,
    },
    /// At `minute` past every hour of the day that `every` divides.
    Hourly {
        every: u8,
        minute: u8,
    },
    /// Every N days, counted from the day of `from` or from 1970-01-01.
    Daily {
        every: u16,
        at: Clock,
    },
    Weekly {
        days: Vec<Day>,
        at: Clock,
    },
    /// On a day of the month; the last day when the month is shorter.
    Monthly {
        day: u8,
        at: Clock,
    },
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Schedule {
    #[serde(flatten)]
    pub repeat: Repeat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
}

pub const EVERY_MAX_MINUTES: u32 = 525_600;

/// Every problem of a schedule. `floor_minutes` is the shortest interval the instance allows.
pub fn problems(s: &Schedule, floor_minutes: u32) -> Vec<Problem> {
    let mut check = Check::default();
    let clock = |check: &mut Check, at: Clock| {
        if !at.ok() {
            check.add("at", Reason::OutOfRange);
        }
    };
    match &s.repeat {
        Repeat::Once { .. } => {}
        Repeat::Every { minutes } => check.range(
            "minutes",
            u64::from(*minutes),
            u64::from(floor_minutes),
            u64::from(EVERY_MAX_MINUTES),
        ),
        Repeat::Hourly { every, minute } => {
            let floor = u64::from(floor_minutes.div_ceil(60).max(1));
            check.range("every", u64::from(*every), floor, 24);
            check.range("minute", u64::from(*minute), 0, 59);
        }
        Repeat::Daily { every, at } => {
            check.range("every", u64::from(*every), 1, 366);
            clock(&mut check, *at);
        }
        Repeat::Weekly { days, at } => {
            let mut seen: Vec<Day> = days.clone();
            seen.sort();
            seen.dedup();
            if days.is_empty() || seen.len() != days.len() {
                check.add("days", Reason::OutOfRange);
            }
            clock(&mut check, *at);
        }
        Repeat::Monthly { day, at } => {
            check.range("day", u64::from(*day), 1, 31);
            clock(&mut check, *at);
        }
    }
    if let (Some(from), Some(until)) = (s.from, s.until)
        && until < from
    {
        check.add("until", Reason::OutOfRange);
    }
    check.done()
}

/// Whether a string could be an IANA time zone name. The database decides whether it is one.
pub fn zone_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'+' | b'-'))
}

/// A slot missed by more than this is skipped after an outage.
pub const CATCH_UP_SECS: i64 = 3600;

const DAY_SECS: i64 = 86_400;

/// A time zone as the slots read it.
pub trait Zone {
    /// Seconds east of UTC at the unix time `at`.
    fn offset(&self, at: i64) -> Option<i32>;
}

/// A calendar day, counted from 1970-01-01.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Date(i64);

impl Date {
    fn of(year: i64, month: i64, day: i64) -> Date {
        let y = match month <= 2 {
            true => year - 1,
            false => year,
        };
        let era = y.div_euclid(400);
        let of_era = y.rem_euclid(400);
        let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
        Date(era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468)
    }

    /// The year, the month from 1 and the day of the month.
    fn civil(self) -> (i64, i64, i64) {
        let z = self.0 + 719_468;
        let era = z.div_euclid(146_097);
        let of_era = z.rem_euclid(146_097);
        let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted = (5 * of_year + 2) / 153;
        let day = of_year - (153 * shifted + 2) / 5 + 1;
        let month = match shifted < 10 {
            true => shifted + 3,
            false => shifted - 9,
        };
        (year_of_era + era * 400 + i64::from(month <= 2), month, day)
    }

    fn weekday(self) -> Day {
        match (self.0 + 3).rem_euclid(7) {
            0 => Day::Mon,
            1 => Day::Tue,
            2 => Day::Wed,
            3 => Day::Thu,
            4 => Day::Fri,
            5 => Day::Sat,
            _ => Day::Sun,
        }
    }
}

fn month_days(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn local_date<Z: Zone>(zone: &Z, t: i64) -> Option<Date> {
    Some(Date((t + i64::from(zone.offset(t)?)).div_euclid(DAY_SECS)))
}

/// The first instant after `lo`, no later than `hi`, where the offset is not the one at `lo`.
fn change<Z: Zone>(zone: &Z, lo: i64, hi: i64) -> Option<i64> {
    let from = zone.offset(lo)?;
    let (mut lo, mut hi) = (lo, hi);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        match zone.offset(mid)? == from {
            true => lo = mid,
            false => hi = mid,
        }
    }
    Some(hi)
}

/// The instant of a wall-clock time. A time the clock skips runs when the gap ends; a time
/// the clock repeats runs the first time.
fn instant<Z: Zone>(zone: &Z, date: Date, at: Clock) -> Option<i64> {
    let wall = date.0 * DAY_SECS + i64::from(at.hour) * 3600 + i64::from(at.minute) * 60;
    let mut around = Vec::with_capacity(3);
    for probe in [wall - DAY_SECS, wall, wall + DAY_SECS] {
        let offset = i64::from(zone.offset(probe)?);
        if !around.contains(&offset) {
            around.push(offset);
        }
    }
    let shows = |offset: &i64| zone.offset(wall - offset).map(i64::from) == Some(*offset);
    let first = around.iter().filter(|o| shows(o)).map(|o| wall - o).min();
    let (least, most) = (*around.iter().min()?, *around.iter().max()?);
    match first {
        Some(t) => Some(t),
        None if least < most => change(zone, wall - most, wall - least),
        None => None,
    }
}

/// The wall-clock slots from two days before `start`, far enough ahead to hold the next one.
fn slots<Z: Zone>(repeat: &Repeat, zone: &Z, start: Date, anchor: Date) -> Vec<i64> {
    let first = Date(start.0 - 2);
    let dates = |n: i64| (0..n).map(move |d| Date(first.0 + d));
    let mut out = Vec::new();
    match repeat {
        Repeat::Once { .. } | Repeat::Every { .. } => {}
        Repeat::Hourly { every, minute } => {
            for date in dates(6) {
                for hour in (0..24u8).filter(|h| h % (*every).max(1) == 0) {
                    out.extend(instant(
                        zone,
                        date,
                        Clock {
                            hour,
                            minute: *minute,
                        },
                    ));
                }
            }
        }
        Repeat::Daily { every, at } => {
            let every = i64::from((*every).max(1));
            for date in dates(2 * every + 6).filter(|d| (d.0 - anchor.0).rem_euclid(every) == 0) {
                out.extend(instant(zone, date, *at));
            }
        }
        Repeat::Weekly { days, at } => {
            for date in dates(14).filter(|d| days.contains(&d.weekday())) {
                out.extend(instant(zone, date, *at));
            }
        }
        Repeat::Monthly { day, at } => {
            let (mut year, mut month, _) = first.civil();
            for _ in 0..4 {
                let day = i64::from(*day).clamp(1, month_days(year, month));
                out.extend(instant(zone, Date::of(year, month, day), *at));
                (year, month) = match month {
                    12 => (year + 1, 1),
                    m => (year, m + 1),
                };
            }
        }
    }
    out
}

/// The first slot after `after`, inside `from` and `until`.
pub fn next<Z: Zone>(s: &Schedule, zone: &Z, after: i64) -> Option<i64> {
    let slot = match &s.repeat {
        Repeat::Once { at } => Some(*at).filter(|at| *at > after),
        Repeat::Every { minutes } => {
            let step = i64::from((*minutes).max(1)) * 60;
            let anchor = s.from.unwrap_or(0);
            let k = ((after - anchor).div_euclid(step) + 1).max(0);
            Some(anchor + k * step)
        }
        repeat => {
            let start = local_date(zone, s.from.map_or(after, |from| from.max(after)))?;
            let anchor = match s.from {
                Some(from) => local_date(zone, from)?,
                None => Date(0),
            };
            slots(repeat, zone, start, anchor)
                .into_iter()
                .filter(|t| *t > after && s.from.is_none_or(|from| *t >= from))
                .min()
        }
    }?;
    match s.from.is_some_and(|from| slot < from) || s.until.is_some_and(|until| slot > until) {
        true => None,
        false => Some(slot),
    }
}

/// The slot to run when the worker comes back at `now` with `due` pending: `due` itself, as
/// the one catch-up, unless it is more than an hour old, and then the next slot after `now`.
pub fn resume<Z: Zone>(s: &Schedule, zone: &Z, due: i64, now: i64) -> Option<i64> {
    match now - due > CATCH_UP_SECS {
        true => next(s, zone, now),
        false => Some(due),
    }
}

/// The slot a runner that keeps no queue owes at `now` for a schedule set at `since`: the latest
/// one that came due after `since`, as the one catch-up, unless it is more than an hour old.
pub fn owed<Z: Zone>(s: &Schedule, zone: &Z, since: i64, now: i64) -> Option<i64> {
    let mut slot = None;
    let mut after = since.max(now - CATCH_UP_SECS - 1);
    while let Some(t) = next(s, zone, after).filter(|t| *t <= now) {
        slot = Some(t);
        after = t;
    }
    slot
}

#[cfg(feature = "tz")]
pub use zoned::{local, zone};

#[cfg(feature = "tz")]
mod zoned {
    use super::{Clock, DAY_SECS, Date, Day, Zone, zone_name_ok};
    use jiff::Timestamp;
    use jiff::tz::TimeZone;

    impl Zone for TimeZone {
        fn offset(&self, at: i64) -> Option<i32> {
            Some(self.to_offset(Timestamp::from_second(at).ok()?).seconds())
        }
    }

    /// The time zone of an IANA name, from the system's database or the bundled one.
    pub fn zone(name: &str) -> Option<TimeZone> {
        match zone_name_ok(name) {
            true => TimeZone::get(name).ok(),
            false => None,
        }
    }

    /// The day and wall-clock time of `at` in the time zone named `tz`.
    pub fn local(tz: &str, at: i64) -> Option<(Day, Clock)> {
        let wall = at + i64::from(zone(tz)?.offset(at)?);
        let of_day = wall.rem_euclid(DAY_SECS);
        Some((
            Date(wall.div_euclid(DAY_SECS)).weekday(),
            Clock {
                hour: u8::try_from(of_day / 3600).ok()?,
                minute: u8::try_from(of_day % 3600 / 60).ok()?,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daily(at: &str) -> Schedule {
        Schedule {
            repeat: Repeat::Daily {
                every: 1,
                at: at.parse().expect("clock"),
            },
            from: None,
            until: None,
        }
    }

    fn paths(s: &Schedule, floor: u32) -> Vec<String> {
        problems(s, floor).into_iter().map(|p| p.path).collect()
    }

    #[test]
    fn a_clock_is_written_as_hours_and_minutes() {
        let c: Clock = "02:30".parse().expect("clock");
        assert_eq!((c.hour, c.minute), (2, 30));
        assert_eq!(c.to_string(), "02:30");
        assert_eq!(serde_json::to_string(&c).expect("json"), r#""02:30""#);
        assert_eq!(
            serde_json::from_str::<Clock>(r#""23:59""#)
                .expect("clock")
                .hour,
            23
        );
        for bad in [
            "24:00", "12:60", "2:30", "0230", "02:3", "ab:cd", "", "02:30:00",
        ] {
            assert!(bad.parse::<Clock>().is_err(), "{bad}");
            assert!(
                serde_json::from_str::<Clock>(&format!("\"{bad}\"")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_schedule_has_a_stored_shape() {
        let s: Schedule = serde_json::from_str(
            r#"{"kind":"weekly","days":["mon","thu"],"at":"18:00","from":10,"until":20}"#,
        )
        .expect("schedule");
        assert_eq!(
            s,
            Schedule {
                repeat: Repeat::Weekly {
                    days: vec![Day::Mon, Day::Thu],
                    at: Clock {
                        hour: 18,
                        minute: 0
                    }
                },
                from: Some(10),
                until: Some(20),
            }
        );
        assert_eq!(
            serde_json::to_string(&daily("09:00")).expect("json"),
            r#"{"kind":"daily","every":1,"at":"09:00"}"#
        );
    }

    #[test]
    fn every_kind_has_its_limits() {
        let of = |repeat: Repeat| Schedule {
            repeat,
            from: None,
            until: None,
        };
        let at = Clock { hour: 9, minute: 0 };
        assert_eq!(
            paths(&of(Repeat::Every { minutes: 10 }), 10),
            [] as [&str; 0]
        );
        assert_eq!(paths(&of(Repeat::Every { minutes: 9 }), 10), ["minutes"]);
        assert_eq!(paths(&of(Repeat::Every { minutes: 9 }), 5), [] as [&str; 0]);
        assert_eq!(
            paths(&of(Repeat::Every { minutes: 525_601 }), 10),
            ["minutes"]
        );
        assert_eq!(
            paths(
                &of(Repeat::Hourly {
                    every: 24,
                    minute: 59
                }),
                10
            ),
            [] as [&str; 0]
        );
        assert_eq!(
            paths(
                &of(Repeat::Hourly {
                    every: 0,
                    minute: 0
                }),
                10
            ),
            ["every"]
        );
        assert_eq!(
            paths(
                &of(Repeat::Hourly {
                    every: 25,
                    minute: 60
                }),
                10
            ),
            ["every", "minute"]
        );
        assert_eq!(
            paths(
                &of(Repeat::Hourly {
                    every: 1,
                    minute: 0
                }),
                61
            ),
            ["every"]
        );
        assert_eq!(
            paths(&of(Repeat::Daily { every: 366, at }), 10),
            [] as [&str; 0]
        );
        assert_eq!(paths(&of(Repeat::Daily { every: 0, at }), 10), ["every"]);
        assert_eq!(paths(&of(Repeat::Daily { every: 367, at }), 10), ["every"]);
        assert_eq!(
            paths(&of(Repeat::Weekly { days: vec![], at }), 10),
            ["days"]
        );
        assert_eq!(
            paths(
                &of(Repeat::Weekly {
                    days: vec![Day::Mon, Day::Mon],
                    at
                }),
                10
            ),
            ["days"]
        );
        assert_eq!(
            paths(&of(Repeat::Monthly { day: 31, at }), 10),
            [] as [&str; 0]
        );
        assert_eq!(paths(&of(Repeat::Monthly { day: 0, at }), 10), ["day"]);
        assert_eq!(paths(&of(Repeat::Monthly { day: 32, at }), 10), ["day"]);
        let backwards = Schedule {
            from: Some(20),
            until: Some(10),
            ..daily("09:00")
        };
        assert_eq!(paths(&backwards, 10), ["until"]);
        let bad_clock = of(Repeat::Daily {
            every: 1,
            at: Clock {
                hour: 24,
                minute: 0,
            },
        });
        assert_eq!(paths(&bad_clock, 10), ["at"]);
    }

    #[test]
    fn zone_names_have_a_shape() {
        assert!(zone_name_ok("UTC"));
        assert!(zone_name_ok("America/Argentina/Buenos_Aires"));
        assert!(zone_name_ok("Etc/GMT+5"));
        assert!(!zone_name_ok(""));
        assert!(!zone_name_ok("Europe/Ber lin"));
        assert!(!zone_name_ok(&"a".repeat(65)));
    }

    struct Utc;

    impl Zone for Utc {
        fn offset(&self, _: i64) -> Option<i32> {
            Some(0)
        }
    }

    /// Berlin's clock in 2024: an hour ahead of UTC, and two from the last Sunday of March to
    /// the last Sunday of October.
    struct Berlin;

    impl Zone for Berlin {
        fn offset(&self, at: i64) -> Option<i32> {
            Some(match (1_711_846_800..1_729_990_800).contains(&at) {
                true => 7200,
                false => 3600,
            })
        }
    }

    #[test]
    fn days_count_from_1970_and_keep_the_calendar() {
        assert_eq!(Date::of(1970, 1, 1), Date(0));
        assert_eq!(Date(0).weekday(), Day::Thu);
        assert_eq!(Date::of(2024, 2, 29).civil(), (2024, 2, 29));
        assert_eq!(Date::of(2024, 3, 31).weekday(), Day::Sun);
        assert_eq!(Date::of(1969, 12, 31), Date(-1));
        assert_eq!(Date(-1).weekday(), Day::Wed);
        assert_eq!(
            [
                month_days(2024, 2),
                month_days(2023, 2),
                month_days(1900, 2),
                month_days(2000, 2),
                month_days(2024, 4),
                month_days(2024, 12)
            ],
            [29, 28, 28, 29, 30, 31]
        );
        let mut day = Date(-800_000);
        let mut before = day.civil();
        while day.0 < 800_000 {
            day = Date(day.0 + 1);
            let (year, month, of_month) = day.civil();
            assert_eq!(Date::of(year, month, of_month), day);
            let next = match before {
                (y, 12, 31) => (y + 1, 1, 1),
                (y, m, d) if d == month_days(y, m) => (y, m + 1, 1),
                (y, m, d) => (y, m, d + 1),
            };
            assert_eq!((year, month, of_month), next);
            before = next;
        }
    }

    #[test]
    fn a_skipped_time_runs_when_the_gap_ends_and_a_repeated_time_the_first_time() {
        let s = daily("02:30");
        assert_eq!(next(&s, &Berlin, 1_711_800_000), Some(1_711_846_800));
        assert_eq!(next(&s, &Berlin, 1_729_944_000), Some(1_729_989_000));
        assert_eq!(next(&s, &Berlin, 1_729_989_000), Some(1_730_079_000));
        let hourly = Schedule {
            repeat: Repeat::Hourly {
                every: 1,
                minute: 30,
            },
            from: None,
            until: None,
        };
        let mut slots = Vec::new();
        let mut t = 1_711_839_600;
        while let Some(slot) = next(&hourly, &Berlin, t).filter(|slot| *slot < 1_711_854_000) {
            slots.push(slot);
            t = slot;
        }
        assert_eq!(
            slots,
            [
                1_711_841_400,
                1_711_845_000,
                1_711_846_800,
                1_711_848_600,
                1_711_852_200
            ],
            "00:30, 01:30, the skipped 02:30 at 03:00, 03:30, 04:30"
        );
    }

    #[test]
    fn a_runner_without_a_queue_owes_the_latest_slot_of_the_last_hour() {
        let s = daily("09:00");
        let slot = 1_714_554_000;
        assert_eq!(owed(&s, &Utc, 0, slot - 1), None);
        assert_eq!(owed(&s, &Utc, 0, slot), Some(slot));
        assert_eq!(owed(&s, &Utc, 0, slot + 3600), Some(slot));
        assert_eq!(owed(&s, &Utc, 0, slot + 3601), None);
        assert_eq!(owed(&s, &Utc, slot - 1, slot + 10), Some(slot));
        assert_eq!(
            owed(&s, &Utc, slot, slot + 10),
            None,
            "a schedule set at the slot's time starts after it"
        );
        let every = Schedule {
            repeat: Repeat::Every { minutes: 10 },
            from: None,
            until: None,
        };
        assert_eq!(owed(&every, &Utc, 0, 1_700_000_000), Some(1_699_999_800));
        assert_eq!(owed(&every, &Utc, 1_699_999_800, 1_700_000_000), None);
        assert_eq!(
            owed(&every, &Utc, 1_699_999_000, 1_700_000_000),
            Some(1_699_999_800),
            "the slots before the latest are not made up"
        );
    }

    #[cfg(feature = "tz")]
    #[test]
    fn zones_come_from_the_time_zone_database() {
        assert!(zone("Europe/Berlin").is_some());
        assert!(zone("UTC").is_some());
        assert!(zone("Mars/Olympus").is_none());
        assert!(zone("").is_none());
    }

    #[cfg(feature = "tz")]
    #[test]
    fn a_daily_slot_on_the_spring_forward_day_runs_at_03_00_and_once_on_the_fall_back_day() {
        let berlin = zone("Europe/Berlin").expect("zone");
        let s = daily("02:30");
        assert_eq!(next(&s, &berlin, 1_711_800_000), Some(1_711_846_800));
        assert_eq!(next(&s, &berlin, 1_729_944_000), Some(1_729_989_000));
        assert_eq!(next(&s, &berlin, 1_729_989_000), Some(1_730_079_000));
    }

    #[cfg(feature = "tz")]
    #[test]
    fn a_slot_is_always_after_the_asked_time_and_slots_never_repeat() {
        let zones = [
            "UTC",
            "Europe/Berlin",
            "America/New_York",
            "Asia/Kolkata",
            "Australia/Lord_Howe",
        ];
        let at = Clock {
            hour: 2,
            minute: 30,
        };
        let repeats = [
            Repeat::Every { minutes: 45 },
            Repeat::Hourly {
                every: 1,
                minute: 30,
            },
            Repeat::Hourly {
                every: 5,
                minute: 0,
            },
            Repeat::Daily { every: 1, at },
            Repeat::Daily { every: 7, at },
            Repeat::Weekly {
                days: vec![Day::Sun, Day::Wed],
                at,
            },
            Repeat::Monthly { day: 31, at },
        ];
        for name in zones {
            let tz = zone(name).expect("zone");
            for repeat in &repeats {
                let s = Schedule {
                    repeat: repeat.clone(),
                    from: None,
                    until: None,
                };
                for start in [1_709_000_000, 1_711_840_000, 1_729_980_000, 1_735_600_000] {
                    let mut t = start;
                    for _ in 0..40 {
                        let n = next(&s, &tz, t).expect("slot");
                        assert!(n > t, "{name} {repeat:?} {t}");
                        t = n;
                    }
                }
            }
        }
    }

    #[cfg(feature = "tz")]
    #[test]
    fn after_an_outage_a_slot_missed_by_more_than_an_hour_is_skipped() {
        let utc = zone("UTC").expect("zone");
        let s = daily("09:00");
        let due = 1_714_554_000;
        assert_eq!(resume(&s, &utc, due, due + 1200), Some(due));
        assert_eq!(resume(&s, &utc, due, due + 3600), Some(due));
        assert_eq!(resume(&s, &utc, due, due + 3601), Some(due + 86_400));
        assert_eq!(resume(&s, &utc, due, due - 500), Some(due));
        assert_eq!(CATCH_UP_SECS, 3600);
    }
}

#[cfg(all(test, feature = "tz"))]
mod local_tests {
    use super::{Clock, Day, local};

    #[test]
    fn local_time_follows_the_zone() {
        let at = 1_700_000_000;
        assert_eq!(
            local("UTC", at),
            Some((
                Day::Tue,
                Clock {
                    hour: 22,
                    minute: 13
                }
            ))
        );
        assert_eq!(
            local("Asia/Tokyo", at),
            Some((
                Day::Wed,
                Clock {
                    hour: 7,
                    minute: 13
                }
            ))
        );
        assert_eq!(local("Not/AZone", at), None);
    }
}
