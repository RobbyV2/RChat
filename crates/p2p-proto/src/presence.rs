//! Presence of a room's members by gossip over its links: who was online, as heard through any
//! number of hops, kept for `ttl` and a `step` more per hop. An entry is a claim, as one hop's
//! report is: `[ik, age, hops]`, the age at the sender (so clocks needn't agree) and how many
//! members passed it on. Each link gets the sender's own entry, then entries newer than what it
//! last got on that link, the stalest first, at most `max` a frame. Claims travel at most
//! [`HOPS_MAX`] hops. Links are named by numbers the caller picks.

use std::collections::HashMap;

pub const HOPS_MAX: f64 = 8.0;
/// Entries a frame carries.
pub const PRESENCE_MAX: usize = 128;
/// What a claim signs.
pub const PRESENCE_TAG: &str = "rchat-p2p-presence1\0";

/// A member's own word that it is online: `n`, a number of its own that only grows (its
/// clock), signed with its device `dk`.
#[derive(Clone, Debug, PartialEq)]
pub struct Proof {
    pub n: f64,
    pub dk: String,
    pub sig: String,
}

/// `[ik, age, hops]`.
pub type Entry = (String, f64, f64);

/// `[ik, age, hops, n, dk, sig]`: an entry with the proof it rests on.
pub type Signed = (String, f64, f64, f64, String, String);

#[derive(Clone, Debug)]
struct Heard {
    at: f64,
    hops: f64,
    proof: Option<Proof>,
}

struct Link {
    /// The time of each entry it got from us last.
    sent: HashMap<String, f64>,
    salt: u32,
}

/// FNV-1a of a link's number and a member: an order of the members of its own.
fn spread(salt: u32, ik: &str) -> u32 {
    let mut h = 0x811c_9dc5u32 ^ salt;
    for unit in ik.encode_utf16() {
        h = (h ^ u32::from(unit)).wrapping_mul(0x0100_0193);
    }
    h
}

pub struct Presence {
    me: String,
    ttl: f64,
    max: usize,
    step: f64,
    /// In the order members were first heard of, as the client's table keeps them.
    heard: Vec<(String, Heard)>,
    /// The place of each member in `heard`.
    at: HashMap<String, usize>,
    links: HashMap<u32, Link>,
    made: u32,
}

impl Presence {
    pub fn new(me: &str, ttl: f64, max: usize, step: f64) -> Presence {
        Presence {
            me: me.to_string(),
            ttl,
            max,
            step,
            heard: Vec::new(),
            at: HashMap::new(),
            links: HashMap::new(),
            made: 0,
        }
    }

    fn alive(&self, h: &Heard, now: f64) -> bool {
        now - h.at <= self.ttl + h.hops * self.step
    }

    fn get(&self, ik: &str) -> Option<&Heard> {
        self.at.get(ik).map(|i| &self.heard[*i].1)
    }

    fn set(&mut self, ik: &str, h: Heard) {
        match self.at.get(ik) {
            Some(i) => self.heard[*i].1 = h,
            None => {
                self.at.insert(ik.to_string(), self.heard.len());
                self.heard.push((ik.to_string(), h));
            }
        }
    }

    pub fn seen(&mut self, ik: &str, at: f64, hops: f64) {
        if ik == self.me {
            return;
        }
        let held = self.get(ik).cloned();
        let newer = match &held {
            None => true,
            Some(h) => at > h.at || (at == h.at && hops < h.hops),
        };
        if newer {
            let proof = held.and_then(|h| h.proof);
            self.set(ik, Heard { at, hops, proof });
        }
    }

    /// Whether a claim of `ik` numbered `n` would be news: worth checking its proof.
    pub fn newer(&self, ik: &str, n: f64) -> bool {
        let held = self.get(ik).and_then(|h| h.proof.as_ref());
        ik != self.me && held.is_none_or(|p| n > p.n)
    }

    /// A claim with its proof, checked by the caller: heard when its `n` is newer than the one
    /// held. Whether it was.
    pub fn proven(&mut self, ik: &str, at: f64, hops: f64, proof: Proof) -> bool {
        if ik == self.me {
            return false;
        }
        let held = self.get(ik).cloned();
        if held
            .as_ref()
            .and_then(|h| h.proof.as_ref())
            .is_some_and(|p| proof.n <= p.n)
        {
            return false;
        }
        let keep = held
            .as_ref()
            .filter(|h| at < h.at || (at == h.at && hops >= h.hops));
        let heard = match keep {
            Some(h) => Heard {
                at: h.at,
                hops: h.hops,
                proof: Some(proof),
            },
            None => Heard {
                at,
                hops,
                proof: Some(proof),
            },
        };
        self.set(ik, heard);
        true
    }

    /// Members heard of within the ttl.
    pub fn online(&self, now: f64) -> Vec<String> {
        self.heard
            .iter()
            .filter(|(_, h)| self.alive(h, now))
            .map(|(ik, _)| ik.clone())
            .collect()
    }

    /// Every member heard of, in the order they were first heard of.
    pub fn members(&self) -> Vec<String> {
        self.heard.iter().map(|(ik, _)| ik.clone()).collect()
    }

    /// Drops what is too old; whether anything went.
    pub fn prune(&mut self, now: f64) -> bool {
        let before = self.heard.len();
        let (ttl, step) = (self.ttl, self.step);
        self.heard
            .retain(|(_, h)| now - h.at <= ttl + h.hops * step);
        if self.heard.len() == before {
            return false;
        }
        self.at = self
            .heard
            .iter()
            .enumerate()
            .map(|(i, (ik, _))| (ik.clone(), i))
            .collect();
        true
    }

    pub fn forget(&mut self, link: u32) {
        self.links.remove(&link);
    }

    /// The members whose entries go to `link` next, at most `room` of them. `only`: whom the
    /// link may hear of.
    fn turn(
        &mut self,
        link: u32,
        now: f64,
        room: usize,
        proven: bool,
        only: Option<&dyn Fn(&str) -> bool>,
    ) -> Vec<(String, Heard)> {
        if !self.links.contains_key(&link) {
            self.made += 1;
            let salt = self.made;
            self.links.insert(
                link,
                Link {
                    sent: HashMap::new(),
                    salt,
                },
            );
        }
        let salt = self.links[&link].salt;
        let mut gain: Vec<(String, Heard, f64)> = Vec::new();
        for (ik, h) in &self.heard {
            let allowed = only.is_none_or(|f| f(ik));
            if !self.alive(h, now)
                || h.hops >= HOPS_MAX
                || !allowed
                || (proven && h.proof.is_none())
            {
                continue;
            }
            let last = self.links[&link]
                .sent
                .get(ik)
                .copied()
                .unwrap_or(f64::NEG_INFINITY);
            if h.at > last {
                gain.push((ik.clone(), h.clone(), last));
            }
        }
        gain.sort_by(|a, b| match a.2 == b.2 {
            true => spread(salt, &a.0).cmp(&spread(salt, &b.0)),
            false => a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal),
        });
        let out: Vec<(String, Heard)> = gain
            .into_iter()
            .take(room)
            .map(|(ik, h, _)| (ik, h))
            .collect();
        let l = self.links.get_mut(&link).expect("the link");
        for (ik, h) in &out {
            l.sent.insert(ik.clone(), h.at);
        }
        let known = &self.at;
        l.sent.retain(|ik, _| known.contains_key(ik));
        out
    }

    /// The next frame for `link`: our own entry (unless `me` is false: we appear offline), then
    /// entries we know fresher than the link last got them from us.
    pub fn frame(
        &mut self,
        link: u32,
        now: f64,
        me: bool,
        only: Option<&dyn Fn(&str) -> bool>,
    ) -> Vec<Entry> {
        let mut out: Vec<Entry> = match me {
            true => vec![(self.me.clone(), 0.0, 0.0)],
            false => Vec::new(),
        };
        let room = self.max.saturating_sub(out.len());
        for (ik, h) in self.turn(link, now, room, false, only) {
            out.push((ik, now - h.at, h.hops + 1.0));
        }
        out
    }

    /// `frame` for a link that checks proofs: our own claim (none: we appear offline), then only
    /// what we hold a proof of.
    pub fn signed_frame(
        &mut self,
        link: u32,
        now: f64,
        me: Option<&Proof>,
        only: Option<&dyn Fn(&str) -> bool>,
    ) -> Vec<Signed> {
        let mut out: Vec<Signed> = match me {
            Some(p) => vec![(self.me.clone(), 0.0, 0.0, p.n, p.dk.clone(), p.sig.clone())],
            None => Vec::new(),
        };
        let room = self.max.saturating_sub(out.len());
        for (ik, h) in self.turn(link, now, room, true, only) {
            if let Some(p) = h.proof {
                out.push((ik, now - h.at, h.hops + 1.0, p.n, p.dk, p.sig));
            }
        }
        out
    }

    /// A frame from a neighbour: whether anything new was heard (worth relaying at once).
    pub fn take(&mut self, entries: &[Entry], now: f64, ok: Option<&dyn Fn(&str) -> bool>) -> bool {
        let mut fresh = false;
        for (ik, age, hops) in entries {
            if *hops > HOPS_MAX || *age > self.ttl + hops * self.step || ok.is_some_and(|f| !f(ik))
            {
                continue;
            }
            let before = self.get(ik).is_some();
            self.seen(ik, now - age, *hops);
            if !before && self.get(ik).is_some() {
                fresh = true;
            }
        }
        fresh
    }

    /// Whether a signed entry may be news, before its proof is checked: within the hops, not
    /// signed in the future, not too old, newer than the claim held.
    pub fn signed_news(&self, entry: &Signed, now: f64) -> Option<f64> {
        let (ik, age, hops, n, _, _) = entry;
        // A relay can lower the reported age: it is bounded by the signed time.
        let at = n.min(now - age);
        if *hops > HOPS_MAX || *n > now + self.ttl || now - at > self.ttl + hops * self.step {
            return None;
        }
        self.newer(ik, *n).then_some(at)
    }

    /// A frame of claims whose proofs `ok` checks: whether anything new was heard.
    pub fn take_signed(
        &mut self,
        entries: &[Signed],
        now: f64,
        ok: &dyn Fn(&Signed) -> bool,
    ) -> bool {
        let mut fresh = false;
        for entry in entries {
            let Some(at) = self.signed_news(entry, now) else {
                continue;
            };
            if !ok(entry) {
                continue;
            }
            fresh |= self.take_proven(entry, at);
        }
        fresh
    }

    /// Takes a signed entry whose proof was checked, at `at` ([`Presence::signed_news`]):
    /// whether it is a member not heard of before.
    pub fn take_proven(&mut self, entry: &Signed, at: f64) -> bool {
        let (ik, _, hops, n, dk, sig) = entry;
        let before = self.get(ik).is_some();
        let proof = Proof {
            n: *n,
            dk: dk.clone(),
            sig: sig.clone(),
        };
        self.proven(ik, at, *hops, proof) && !before
    }
}
