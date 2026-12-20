//! Bridge guests. Bridges can only move their own seats. A departed seat remembers
//! the last sequence for one refresh lifetime, without counting as a participant.
use crate::{acl::reach::Map, proto::registers};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn active(rows: &[Value], now: f64, voice: bool) -> Vec<Value> {
    rows.iter()
        .filter_map(|v| {
            let m = registers::guest_mod_of(v.as_object()?)?;
            let until = |field: &str| m.get(field).and_then(Value::as_f64).filter(|&at| at > now);
            if !voice {
                return Some(json!({"g":m["g"],"until":until("chat_until")?}));
            }
            let mut row = json!({"g":m["g"]});
            if let Some(out) = until("voice_until") {
                row["out"] = out.into();
            }
            if let Some(muted) = until("muted_until") {
                row["muted"] = muted.into();
            }
            (row.get("out").is_some() || row.get("muted").is_some()).then_some(row)
        })
        .collect()
}

#[derive(Deserialize)]
pub struct Frame {
    ch: String,
    g: String,
    n: i64,
    on: bool,
    #[serde(default)]
    h: bool,
}

#[derive(Serialize)]
pub struct Seat {
    ch: String,
    n: i64,
    at: f64,
    since: f64,
    via: String,
    hushed: bool,
    #[serde(skip)]
    on: bool,
}

pub struct Roster {
    ttl: f64,
    rooms: Map<String, Map<String, Seat>>,
}

impl Roster {
    pub fn new(ttl: f64) -> Self {
        Self {
            ttl,
            rooms: Map::default(),
        }
    }

    pub fn apply(&mut self, room: String, frame: Frame, via: String, now: f64) -> bool {
        let old = self.rooms.get(&room).and_then(|seats| seats.get(&frame.g));
        let fresh = old.filter(|s| now - s.at <= self.ttl);
        if fresh.is_some_and(|s| (s.on && s.via != via) || (s.via == via && frame.n <= s.n)) {
            return false;
        }
        // A departure from another bridge cannot cancel or replace a known seat.
        if !frame.on && !old.is_some_and(|s| s.on && s.via == via) {
            return false;
        }
        let since = fresh
            .filter(|s| s.on && s.ch == frame.ch)
            .map_or(now, |s| s.since);
        self.rooms.entry(room).or_default().insert(
            frame.g,
            Seat {
                ch: frame.ch,
                n: frame.n,
                at: now,
                since,
                via,
                hushed: frame.h,
                on: frame.on,
            },
        );
        true
    }

    pub fn state(&self, room: &str, guest: &str, now: f64) -> Option<&Seat> {
        self.rooms
            .get(room)?
            .get(guest)
            .filter(|s| s.on && now - s.at <= self.ttl)
    }

    pub fn all(&self, room: &str, now: f64) -> impl Iterator<Item = (&String, &Seat)> {
        self.rooms
            .get(room)
            .into_iter()
            .flatten()
            .filter(move |(_, s)| s.on && now - s.at <= self.ttl)
    }

    pub fn channel(&self, room: &str, ch: &str, now: f64) -> Vec<&str> {
        let mut seats: Vec<_> = self.all(room, now).filter(|(_, s)| s.ch == ch).collect();
        seats.sort_unstable_by(|(g, a), (h, b)| a.since.total_cmp(&b.since).then(g.cmp(h)));
        seats.into_iter().map(|(g, _)| g.as_str()).collect()
    }

    pub fn count(&self, room: &str, ch: &str, now: f64) -> usize {
        self.all(room, now).filter(|(_, s)| s.ch == ch).count()
    }

    pub fn vias(&self, room: &str, ch: &str, now: f64) -> Vec<&str> {
        self.all(room, now)
            .filter(|(_, s)| s.ch == ch)
            .map(|(_, s)| s.via.as_str())
            .collect()
    }

    pub fn forget(&mut self, room: &str, guest: Option<&str>) {
        if let Some(g) = guest
            && let Some(m) = self.rooms.get_mut(room)
        {
            m.shift_remove(g);
            if !m.is_empty() {
                return;
            }
        }
        self.rooms.shift_remove(room);
    }

    pub fn prune(&mut self, now: f64) -> Vec<String> {
        let mut changed = vec![];
        self.rooms.retain(|room, seats| {
            let mut gone = false;
            seats.retain(|_, s| {
                let keep = now - s.at <= self.ttl;
                gone |= !keep && s.on;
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
    fn frame(n: i64, on: bool) -> Frame {
        Frame {
            ch: "lobby".into(),
            g: "guest".into(),
            n,
            on,
            h: false,
        }
    }
    #[test]
    fn departure_rejects_old_seats_until_a_new_join_or_expiry() {
        let mut roster = Roster::new(100.);
        assert!(roster.apply("r".into(), frame(1, true), "b".into(), 0.));
        assert!(roster.apply("r".into(), frame(3, false), "b".into(), 5.));
        assert!(!roster.apply("r".into(), frame(2, true), "b".into(), 10.));
        assert_eq!(roster.count("r", "lobby", 10.), 0);
        assert!(roster.apply("r".into(), frame(4, true), "b".into(), 11.));
        assert_eq!(roster.state("r", "guest", 14.).unwrap().since, 11.);
        assert!(!roster.apply("r".into(), frame(5, false), "other".into(), 15.));
        assert!(roster.apply("r".into(), frame(5, false), "b".into(), 16.));
        assert!(roster.prune(117.).is_empty());
        assert!(roster.rooms.is_empty());
    }
}
