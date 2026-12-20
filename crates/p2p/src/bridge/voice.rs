//! The instance owns guest connections. The P2P bridge owns only seats,
//! renewals, and routing to the member device actually in the channel.
use super::View;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SEATS_MAX: usize = 1000;
pub const LIST_MAX: usize = 64;

#[derive(Clone)]
pub struct Seat {
    pub room: String,
    pub ch: String,
    hushed: bool,
}

#[derive(Default)]
pub struct Seats {
    current: BTreeMap<String, Seat>,
    sequence: i64,
}

impl Seats {
    pub fn get(&self, room: &str, g: &str) -> Option<&Seat> {
        self.current.get(g).filter(|s| s.room == room)
    }
    pub fn all(&self) -> impl Iterator<Item = (&String, &Seat)> {
        self.current.iter()
    }

    fn announce(&mut self, g: &str, s: &Seat, on: bool, now: i64) -> Value {
        self.sequence = now.max(self.sequence + 1);
        let mut event =
            json!({"t":"gvguest","room":s.room,"ch":s.ch,"g":g,"on":on,"n":self.sequence});
        if on && s.hushed {
            event["h"] = true.into()
        }
        event
    }

    pub fn join(
        &mut self,
        view: &View,
        msg: &Value,
        members: usize,
        now: i64,
    ) -> Option<Vec<Value>> {
        let (room, ch, g) = (
            msg["room"].as_str()?,
            msg["ch"].as_str()?,
            msg["g"].as_str()?,
        );
        view.voice(ch, g, now)?;
        let same = self.get(room, g).is_some_and(|s| s.ch == ch);
        let other = self
            .current
            .values()
            .filter(|s| s.room == room && s.ch == ch)
            .count();
        if !same
            && ((self.current.len() >= SEATS_MAX && !self.current.contains_key(g))
                || members + other >= LIST_MAX)
        {
            return None;
        }
        let seat = Seat {
            room: room.into(),
            ch: ch.into(),
            hushed: msg["hushed"] == true,
        };
        let mut frames = vec![];
        if let Some(old) = self.current.insert(g.into(), seat.clone())
            && !same
        {
            frames.push(self.announce(g, &old, false, now));
        }
        frames.push(self.announce(g, &seat, true, now));
        Some(frames)
    }

    pub fn leave(&mut self, room: &str, g: &str, now: i64) -> Option<Value> {
        self.get(room, g)?;
        let seat = self.current.remove(g)?;
        Some(self.announce(g, &seat, false, now))
    }

    pub fn refresh(&mut self, room: &str, g: &str, hush: Option<bool>, now: i64) -> Option<Value> {
        let seat = self.current.get_mut(g).filter(|s| s.room == room)?;
        if let Some(on) = hush {
            if seat.hushed == on {
                return None;
            }
            seat.hushed = on;
        }
        let seat = seat.clone();
        Some(self.announce(g, &seat, true, now))
    }

    pub fn users(&self, view: &View, room: &str, ch: &str, now: i64) -> Vec<Value> {
        self.current.iter().filter_map(|(g,s)|{
            if s.room!=room || s.ch!=ch{return None}
            let speak=view.voice(ch,g,now)?;
            let mut user=json!({"id":format!("@guest:{g}"),"name":format!("Guest {}",g.chars().take(4).collect::<String>()),"guest":true});
            if !speak || s.hushed{user["silenced"]=true.into()}
            Some(user)
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bridge::visits::fixture, proto::keys::KeyPair};
    #[test]
    fn moves_renewals_and_hushing_preserve_ownership_and_sequence() {
        let me = KeyPair::from_seed([6; 32]).id();
        let view = fixture(&me, true, true);
        let mut seats = Seats::default();
        let g = "1111222233334444";
        let mut ask = json!({"room":"r","ch":"voice","g":g});
        assert!(seats.join(&view, &ask, 64, 100).is_none());
        assert_eq!(seats.join(&view, &ask, 63, 100).unwrap()[0]["n"], 100);
        assert!(seats.leave("other", g, 100).is_none());
        assert_eq!(seats.refresh("r", g, Some(true), 100).unwrap()["h"], true);
        assert_eq!(seats.users(&view, "r", "voice", 100)[0]["silenced"], true);
        ask["room"] = json!("other");
        let events = seats.join(&view, &ask, 0, 100).unwrap();
        assert_eq!(events[0]["on"], false);
        assert_eq!(events[1]["n"], 103);
        assert!(seats.get("r", g).is_none());
        assert_eq!(seats.leave("other", g, 100).unwrap()["n"], 104);
        assert!(seats.all().next().is_none());
    }
}
