//! A direct call is bound to a conversation and one answering device. Media,
//! timers, user consent and session handles are owned by the host.
use crate::acl::reach::Map;
use serde_json::{Value, json};

const MINUTE: f64 = 60_000.;

#[derive(Default)]
pub struct Admission {
    rings: Map<String, Vec<f64>>,
    told: Map<usize, Vec<f64>>,
    answered: Vec<String>,
}

fn allow<K: std::hash::Hash + Eq>(
    windows: &mut Map<K, Vec<f64>>,
    key: K,
    now: f64,
    max: usize,
) -> bool {
    windows.retain(|_, times| {
        times.retain(|&t| now - t < MINUTE);
        !times.is_empty()
    });
    let times = windows.entry(key).or_default();
    if times.len() >= max {
        return false;
    }
    times.push(now);
    true
}

impl Admission {
    pub fn ring(&mut self, peer: String, now: f64, max: usize) -> bool {
        allow(&mut self.rings, peer, now, max)
    }
    /// Tell a session about a finished or unknown call at most once per id,
    /// even if it sends more negotiation frames or retries its answer.
    pub fn unknown(
        &mut self,
        session: usize,
        id: String,
        now: f64,
        max: usize,
        remember: usize,
    ) -> bool {
        if self.answered.contains(&id) || !allow(&mut self.told, session, now, max) {
            return false;
        }
        self.answered.push(id);
        if self.answered.len() > remember {
            self.answered.remove(0);
        }
        true
    }
}

pub struct Call<T> {
    id: String,
    room: String,
    peer: String,
    video: bool,
    start: f64,
    outgoing: bool,
    device: Option<String>,
    since: Option<f64>,
    held: Vec<T>,
}

impl<T> Call<T> {
    pub fn new(
        id: String,
        room: String,
        peer: String,
        video: bool,
        start: f64,
        source: Option<String>,
    ) -> Self {
        Self {
            id,
            room,
            peer,
            video,
            start,
            outgoing: source.is_none(),
            device: source,
            since: None,
            held: vec![],
        }
    }
    pub fn active(&self) -> bool {
        self.since.is_some()
    }
    pub fn bound(&self) -> bool {
        self.device.is_some()
    }
    pub fn matches(&self, peer: &str, dk: &str) -> bool {
        self.peer == peer && self.device.as_deref() == Some(dk)
    }
    pub fn view(&self) -> Value {
        json!({"id":self.id,"room":self.room,"peer":self.peer,"video":self.video,"startedAt":self.start,
            "dir":if self.outgoing{"out"}else{"in"},"state":if self.active(){"active"}else{"ringing"},
            "since":self.since})
    }
    pub fn pending(&self, now: f64) -> Value {
        json!({"id":self.id,"room":self.room,"peer":self.peer,"video":self.video,"startedAt":self.start,
            "answeredAt":self.since,"alive":now})
    }
    pub fn log(&self, outcome: &str, now: f64) -> Value {
        log(&self.id, self.video, outcome, self.since, now)
    }

    /// In a simultaneous call both sides keep the lower id. A repeat of the
    /// same incoming ring never tells the caller we're busy.
    pub fn incoming(&self, id: &str, peer: &str) -> &'static str {
        if self.outgoing && !self.bound() && peer == self.peer {
            if self.id.as_str() < id {
                "ignore"
            } else {
                "replace"
            }
        } else if id == self.id {
            "ignore"
        } else {
            "busy"
        }
    }

    /// The first answer binds the device while the host checks its relays.
    /// Other devices are told the call was taken, and can no longer end it.
    pub fn control(&mut self, id: &str, peer: &str, dk: &str, op: &str) -> &'static str {
        if id != self.id || peer != self.peer {
            return if op == "accept" { "unknown" } else { "ignore" };
        }
        if self.bound() && !self.matches(peer, dk) {
            return if self.outgoing && op == "accept" {
                "taken"
            } else {
                "ignore"
            };
        }
        match op {
            "accept" if self.outgoing && !self.bound() => {
                self.device = Some(dk.to_owned());
                "accept"
            }
            "decline" if self.outgoing && !self.active() => "decline",
            "busy" if self.outgoing && !self.active() => "busy",
            "taken" if !self.outgoing && !self.active() => "dismiss",
            "end" if !self.outgoing && !self.active() => "missed",
            "end" => "end",
            _ => "ignore",
        }
    }

    pub fn rtc(&mut self, id: &str, peer: &str, dk: &str, frame: T, max: usize) -> &'static str {
        if id != self.id || peer != self.peer {
            return "unknown";
        }
        if !self.matches(peer, dk) {
            return "ignore";
        }
        if self.active() {
            return "deliver";
        }
        if self.outgoing && self.held.len() < max {
            self.held.push(frame);
        }
        "ignore"
    }
    pub fn activate(&mut self, now: f64) -> Vec<T> {
        if self.bound() && !self.active() {
            self.since = Some(now);
        }
        std::mem::take(&mut self.held)
    }
}

/// Shared by live hangups and recovery from a persisted call record.
pub fn log(id: &str, video: bool, outcome: &str, since: Option<f64>, now: f64) -> Value {
    let mut row = json!({"id":id,"video":video,"outcome":outcome});
    if outcome == "ended" {
        if let Some(start) = since {
            row["dur"] = (((now - start) / 1000.).floor().max(0.) as u64).into();
        } else {
            row["outcome"] = "missed".into();
        }
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_answer_binds_device_and_holds_its_negotiation_until_consent() {
        let mut c = Call::new("b".into(), "r".into(), "peer".into(), true, 1., None);
        assert_eq!(c.incoming("a", "peer"), "replace");
        assert_eq!(c.incoming("c", "peer"), "ignore");
        assert_eq!(c.incoming("a", "other"), "busy");
        assert_eq!(c.control("b", "other", "desk", "accept"), "unknown");
        assert_eq!(c.control("b", "peer", "desk", "accept"), "accept");
        assert_eq!(c.control("b", "peer", "phone", "accept"), "taken");
        assert_eq!(c.control("b", "peer", "phone", "end"), "ignore");
        assert_eq!(c.rtc("b", "peer", "phone", 1, 1), "ignore");
        assert_eq!(c.rtc("b", "peer", "desk", 2, 1), "ignore");
        assert_eq!(c.rtc("b", "peer", "desk", 3, 1), "ignore");
        assert_eq!(c.log("ended", 100.)["outcome"], "missed");
        assert_eq!(c.activate(100.), [2]);
        assert_eq!(c.rtc("b", "peer", "desk", 4, 1), "deliver");
        assert_eq!(c.rtc("old", "peer", "desk", 5, 1), "unknown");
        assert_eq!(c.pending(110.)["answeredAt"], 100.);
        assert_eq!(c.control("b", "peer", "desk", "end"), "end");
        assert_eq!(c.log("ended", 2099.)["dur"], 1);
    }
    #[test]
    fn missed_is_distinct_from_another_device_answering() {
        let mut c = Call::<()>::new(
            "a".into(),
            "r".into(),
            "peer".into(),
            false,
            1.,
            Some("caller".into()),
        );
        assert_eq!(c.incoming("a", "peer"), "ignore");
        assert_eq!(c.control("a", "peer", "caller", "taken"), "dismiss");
        assert_eq!(c.control("a", "peer", "caller", "end"), "missed");
        c.activate(2.);
        assert_eq!(c.control("a", "peer", "caller", "taken"), "ignore");
        assert_eq!(c.control("a", "peer", "caller", "end"), "end");
    }
    #[test]
    fn ring_and_late_response_limits_expire_independently() {
        let mut a = Admission::default();
        assert!(a.ring("a".into(), 0., 1));
        assert!(!a.ring("a".into(), 1., 1));
        assert!(a.ring("b".into(), 1., 1));
        assert!(a.ring("a".into(), MINUTE, 1));
        assert!(a.unknown(1, "first".into(), 0., 1, 1));
        assert!(!a.unknown(2, "first".into(), 1., 1, 1));
        assert!(!a.unknown(1, "second".into(), 1., 1, 1));
        assert!(a.unknown(2, "second".into(), 2., 1, 1));
        assert!(a.unknown(1, "first".into(), MINUTE, 1, 1));
    }
}
