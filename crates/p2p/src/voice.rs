//! Voice seats learned from authenticated device announcements. The host supplies
//! arrival times, verifies membership and holds the actual media connections.
use crate::acl::{limits::AGREED, reach::Map};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize, Serialize)]
pub struct Start {
    joined: i64,
    sig: String,
}

#[derive(Deserialize, Serialize)]
pub struct Frame {
    ch: String,
    on: bool,
    n: i64,
    #[serde(default)]
    dk: String,
    #[serde(default)]
    sig: String,
    #[serde(default)]
    video: bool,
    #[serde(default)]
    relays: Vec<String>,
    seat: Option<Start>,
    #[serde(default)]
    aud: Value,
    #[serde(default)]
    vid: Value,
    #[serde(default)]
    sfu: Value,
}

#[derive(Serialize)]
pub struct Seat {
    #[serde(flatten)]
    frame: Frame,
    at: f64,
    since: f64,
    joined: f64,
    direct: bool,
}

/// Arrival priority when a signed start is missing or too far from our clock.
pub struct Arrival {
    pub now: f64,
    pub skew: f64,
    pub observed_start: f64,
    pub direct: bool,
}

struct Stamps {
    any: i64,
    // Remember each active device separately. A relayed stamp, even one far in
    // the future, must never prevent a fresh announcement on a direct session.
    direct: Map<String, i64>,
}

impl Stamps {
    fn remember(&mut self, f: &Frame, direct: bool) {
        self.any = self.any.max(f.n);
        if direct && !f.dk.is_empty() {
            self.direct.shift_remove(&f.dk);
            if self.direct.len() >= AGREED.dev_cap as usize {
                self.direct.shift_remove_index(0);
            }
            self.direct.insert(f.dk.clone(), f.n);
        }
    }
}

pub struct Roster {
    ttl: f64,
    rooms: Map<String, Map<String, Seat>>,
    // Expiring a seat doesn't let an old announcement bring it back.
    high: Map<String, Map<String, Stamps>>,
}

impl Roster {
    pub fn new(ttl: f64) -> Self {
        Self {
            ttl,
            rooms: Map::default(),
            high: Map::default(),
        }
    }

    pub fn apply(&mut self, room: String, ik: String, f: Frame, arrival: Arrival) -> bool {
        let Arrival {
            now,
            direct,
            skew,
            observed_start,
        } = arrival;
        let old = self.rooms.get(&room).and_then(|rows| rows.get(&ik));
        let fresh = old.filter(|s| now - s.at <= self.ttl);
        if !f.on
            && fresh.is_some_and(|s| {
                s.frame.on
                    && (f.ch != s.frame.ch
                        || (!f.dk.is_empty() && !s.frame.dk.is_empty() && f.dk != s.frame.dk))
            })
        {
            return false;
        }
        let stamps = self.high.get(&room).and_then(|rows| rows.get(&ik));
        if direct {
            if old.is_some_and(|s| s.direct && f.n <= s.frame.n)
                || stamps
                    .and_then(|h| h.direct.get(&f.dk))
                    .is_some_and(|&n| f.n <= n)
            {
                return false;
            }
        } else if fresh.is_some_and(|s| s.direct) || stamps.is_some_and(|h| f.n <= h.any) {
            return false;
        }
        let stays = fresh.filter(|s| s.frame.on && s.frame.ch == f.ch);
        let start = f
            .seat
            .as_ref()
            .map(|s| s.joined as f64)
            .filter(|&t| t >= now - self.ttl - skew && t <= now + skew);
        let since = stays.map_or(now, |s| s.since);
        let joined = stays.map_or(start.unwrap_or(observed_start), |s| s.joined);
        self.high
            .entry(room.clone())
            .or_default()
            .entry(ik.clone())
            .or_insert_with(|| Stamps {
                any: f.n,
                direct: Map::default(),
            })
            .remember(&f, direct);
        self.rooms.entry(room).or_default().insert(
            ik,
            Seat {
                frame: f,
                at: now,
                since,
                joined,
                direct,
            },
        );
        true
    }

    pub fn state(&self, room: &str, ik: &str, now: f64) -> Option<&Seat> {
        self.rooms
            .get(room)?
            .get(ik)
            .filter(|s| s.frame.on && now - s.at <= self.ttl)
    }

    fn live(&self, room: &str, now: f64) -> impl Iterator<Item = (&str, &Seat)> {
        self.rooms
            .get(room)
            .into_iter()
            .flatten()
            .filter(move |(_, s)| s.frame.on && now - s.at <= self.ttl)
            .map(|(ik, s)| (ik.as_str(), s))
    }

    pub fn entries(&self, room: &str, ch: &str, now: f64) -> impl Iterator<Item = (&str, &Seat)> {
        self.live(room, now).filter(move |(_, s)| s.frame.ch == ch)
    }

    fn ordered<'a>(mut states: Vec<(&'a str, &Seat)>) -> Vec<&'a str> {
        states.sort_unstable_by(|(a, x), (b, y)| x.since.total_cmp(&y.since).then(a.cmp(b)));
        states.into_iter().map(|(ik, _)| ik).collect()
    }

    pub fn channel(&self, room: &str, ch: &str, now: f64) -> Vec<&str> {
        Self::ordered(self.entries(room, ch, now).collect())
    }

    pub fn channels(&self, room: &str, now: f64) -> Vec<(&str, Vec<&str>)> {
        let mut by_channel: Map<&str, Vec<_>> = Map::default();
        for (ik, s) in self.live(room, now) {
            by_channel.entry(&s.frame.ch).or_default().push((ik, s));
        }
        by_channel
            .into_iter()
            .map(|(ch, list)| (ch, Self::ordered(list)))
            .collect()
    }

    pub fn demote(&mut self, room: &str, ik: &str) {
        if let Some(s) = self.rooms.get_mut(room).and_then(|rows| rows.get_mut(ik)) {
            s.direct = false;
        }
    }

    pub fn rooms_of(&self, ik: &str) -> Vec<&str> {
        self.rooms
            .iter()
            .filter(|(_, rows)| rows.contains_key(ik))
            .map(|(room, _)| room.as_str())
            .collect()
    }

    pub fn forget(&mut self, room: &str, ik: Option<&str>, gone: bool) {
        let Some(ik) = ik else {
            self.rooms.shift_remove(room);
            self.high.shift_remove(room);
            return;
        };
        if let Some(rows) = self.rooms.get_mut(room) {
            rows.shift_remove(ik);
        }
        if gone && let Some(stamps) = self.high.get_mut(room) {
            stamps.shift_remove(ik);
        }
    }

    pub fn prune(&mut self, now: f64) -> Vec<String> {
        let mut changed = vec![];
        self.rooms.retain(|room, seats| {
            let mut gone = false;
            seats.retain(|_, s| {
                let keep = now - s.at <= self.ttl;
                gone |= !keep && s.frame.on;
                keep
            });
            if gone {
                changed.push(room.clone());
            }
            !seats.is_empty()
        });
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    fn arrived(now: f64, direct: bool) -> Arrival {
        Arrival {
            now,
            skew: 2.,
            observed_start: now + 1.,
            direct,
        }
    }

    fn frame(dk: &str, n: i64) -> Frame {
        from_value(json!({"dk":dk, "n":n, "ch":"lobby", "on":true})).unwrap()
    }

    #[test]
    fn replay_checks_survive_expiry_and_device_changes() {
        let mut r = Roster::new(10.);
        let apply = |r: &mut Roster, dk: &str, n: i64, t: f64, direct: bool| {
            r.apply("r".into(), "a".into(), frame(dk, n), arrived(t, direct))
        };
        assert!(apply(&mut r, "desk", 100, 0., true));
        assert!(apply(&mut r, "phone", 101, 1., true));
        assert!(r.prune(11.).is_empty());
        assert_eq!(r.prune(12.), ["r"]);
        assert!(!apply(&mut r, "desk", 100, 12., true));
        assert!(!apply(&mut r, "phone", 101, 12., false));
        assert!(apply(&mut r, "desk", 102, 12., true));
        assert!(!apply(&mut r, "phone", 103, 13., false));
        r.demote("r", "a");
        assert!(apply(&mut r, "phone", 1 << 52, 13., false));
        assert!(apply(&mut r, "desk", 103, 14., true));
        r.forget("r", Some("a"), false);
        assert!(!apply(&mut r, "desk", 103, 14., true));
        r.forget("r", Some("a"), true);
        assert!(apply(&mut r, "desk", 103, 14., true));
        for n in 104..120 {
            assert!(apply(&mut r, &format!("device{n}"), n, 15., true));
        }
        assert_eq!(r.high["r"]["a"].direct.len(), AGREED.dev_cap as usize);
    }

    #[test]
    fn refresh_preserves_join_priority_and_channel_order() {
        let mut r = Roster::new(10.);
        for (ik, start) in [("b", 96), ("a", 87), ("c", 103)] {
            let mut f = frame("dk", 100);
            f.seat = Some(Start {
                joined: start,
                sig: "sig".into(),
            });
            assert!(r.apply("r".into(), ik.into(), f, arrived(100., true)));
        }
        assert!(r.apply(
            "r".into(),
            "b".into(),
            frame("dk", 101),
            arrived(105., true)
        ));
        assert_eq!(r.state("r", "b", 105.).unwrap().joined, 96.);
        for ik in ["a", "c"] {
            assert_eq!(r.state("r", ik, 105.).unwrap().joined, 101.);
        }
        assert_eq!(r.channels("r", 105.), [("lobby", vec!["a", "b", "c"])]);
        assert_eq!(r.channel("r", "lobby", 111.), ["b"]);
        r.forget("r", None, false);
        assert!(r.rooms_of("b").is_empty());
        assert!(r.high.is_empty());
    }
}
