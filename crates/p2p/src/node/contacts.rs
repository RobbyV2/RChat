//! Contact subscriptions and device history. A contact may acquire fields in a newer client.
//! Updates preserve those fields and replace only the ones this version understands.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::cmp::Reverse;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use crate::proto::{bytes::trim, keys};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Outgoing,
    Incoming,
    Mutual,
    Blocked,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub intro_max: usize,
    pub intros_max: usize,
    pub petname_max: usize,
    pub certs_kept: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub ik: String,
    pub state: State,
    pub name: String,
    pub petname: Option<String>,
    pub profile: Option<Value>,
    pub certs: Vec<Value>,
    pub revocations: Vec<Value>,
    pub ignored: bool,
    pub intros: Vec<String>,
    pub verified: bool,
    pub verified_at: Option<f64>,
    pub warning: Option<String>,
    pub notice: Option<Value>,
    pub host: String,
    pub added: f64,
    pub last_seen: Option<f64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

pub fn clean_intro(s: &str, max: usize) -> String {
    s.nfc()
        .filter(|c| {
            !matches!(c, '\0'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}' |
        '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(max)
        .collect()
}

/// The same deliberately small look-alike alphabet as the first contact roster. It affects
/// warnings only. The identity key always determines who a contact is.
pub fn fold(raw: &str) -> String {
    let visible: String = raw
        .nfkd()
        .filter(|c| {
            !is_combining_mark(*c)
                && c.general_category() != GeneralCategory::Format
                && (!c.is_whitespace() || *c == '\u{85}')
        })
        .collect();
    visible
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'а' | 'α' => 'a',
            'в' | 'β' => 'b',
            'с' => 'c',
            'ԁ' => 'd',
            'е' | 'ё' | 'ε' => 'e',
            'ɡ' => 'g',
            'н' => 'h',
            'і' | 'ї' | 'ɩ' | 'ι' | 'ı' => 'i',
            'ј' => 'j',
            'к' | 'κ' => 'k',
            '1' | '|' => 'l',
            'м' => 'm',
            'η' => 'n',
            'о' | 'ο' | '0' => 'o',
            'р' | 'ρ' => 'p',
            'ԛ' => 'q',
            'ѕ' => 's',
            'т' | 'τ' => 't',
            'υ' => 'u',
            'ν' => 'v',
            'ԝ' | 'ω' => 'w',
            'х' | 'χ' => 'x',
            'у' => 'y',
            _ => c,
        })
        .collect()
}

#[derive(Deserialize)]
pub struct Name {
    pub ik: String,
    pub name: String,
    pub petname: Option<String>,
    pub state: State,
    pub ignored: bool,
}

pub fn lookalike(others: &[Name], contact: &Name, before: Option<&Name>) -> Option<String> {
    let name = fold(&contact.name);
    if before.is_some_and(|b| fold(&b.name) == name) {
        return None;
    }
    let pet = fold(contact.petname.as_deref().unwrap_or_default());
    let matches = |s: &str| {
        let other = fold(s);
        !other.is_empty() && (name == other || pet == other)
    };
    let hit = others.iter().find(|other| {
        other.ik != contact.ik
            && !before.is_some_and(|b| b.ik == other.ik)
            && other.state != State::Blocked
            && !other.ignored
            && (matches(&other.name) || other.petname.as_deref().is_some_and(matches))
    })?;
    Some(hit.ik.clone())
}

pub fn merge_certs(
    have: Vec<Value>,
    add: Vec<Value>,
    ik: &str,
    revs: &[Value],
    max: usize,
) -> Vec<Value> {
    let revoked = |c: &Value| revs.iter().any(|r| r["dk"] == c["dk"]);
    let mut out: Vec<_> = have.into_iter().filter(|c| !revoked(c)).collect();
    for c in add {
        if !revoked(&c)
            && !out.iter().any(|old| old["dk"] == c["dk"])
            && keys::verify_cert(&c, Some(ik))
        {
            out.push(c);
        }
    }
    out.sort_by_key(|c| Reverse(c["created"].as_u64().unwrap_or_default()));
    out.truncate(max);
    out
}

pub fn merge_revocations(
    mut have: Vec<Value>,
    add: Vec<Value>,
    ik: &str,
    max: usize,
) -> Vec<Value> {
    for r in add {
        // Keep two distinct successors as evidence of a fork, and a disowning alongside them.
        let same = || have.iter().filter(|old| old["dk"] == r["dk"]);
        if same().any(|old| old.get("successor") == r.get("successor"))
            || (r.get("successor").is_some()
                && same().filter(|old| old.get("successor").is_some()).count() >= 2)
        {
            continue;
        }
        if keys::verify_revocation(&r, Some(ik)) {
            have.push(r);
        }
    }
    have.drain(..have.len().saturating_sub(max.saturating_mul(2)));
    have
}

impl Contact {
    pub fn blank(ik: String, added: f64, host: String) -> Self {
        Self {
            ik,
            state: State::Outgoing,
            name: String::new(),
            petname: None,
            profile: None,
            certs: Vec::new(),
            revocations: Vec::new(),
            ignored: false,
            intros: Vec::new(),
            verified: false,
            verified_at: None,
            warning: None,
            notice: None,
            host,
            added,
            last_seen: None,
            extra: Map::new(),
        }
    }

    pub fn profile(&mut self, next: Value) -> bool {
        if !keys::verify_profile(&next, Some(&self.ik))
            || self
                .profile
                .as_ref()
                .is_some_and(|old| old["updated"].as_u64() >= next["updated"].as_u64())
        {
            return false;
        }
        self.name = next["name"].as_str().unwrap_or_default().to_owned();
        self.profile = Some(next);
        true
    }

    pub fn devices(&mut self, certs: Vec<Value>, revocations: Vec<Value>, now: f64, max: usize) {
        let revs = merge_revocations(self.revocations.clone(), revocations, &self.ik, max);
        self.certs = merge_certs(std::mem::take(&mut self.certs), certs, &self.ik, &revs, max);
        if revs.iter().any(|r| {
            r["successor"].is_string() && !self.revocations.iter().any(|old| old["dk"] == r["dk"])
        }) {
            self.notice = Some(json!({"kind": "moved", "at": now}));
        }
        self.revocations = revs;
    }

    pub fn accept(&mut self) {
        if self.state == State::Incoming {
            self.state = State::Mutual;
            self.ignored = false;
            self.intros.clear();
        }
    }

    pub fn card(&mut self, name: String, host: String, certs: Vec<Value>, max: usize) {
        if self.profile.is_none() {
            self.name = name;
        }
        self.certs = merge_certs(
            std::mem::take(&mut self.certs),
            certs,
            &self.ik,
            &self.revocations,
            max,
        );
        self.host = host;
        self.ignored = false;
        self.accept();
    }

    pub fn merge(&mut self, other: Contact, now: f64, max: usize) {
        self.devices(other.certs, other.revocations, now, max);
        if let Some(profile) = other.profile {
            self.profile(profile);
        }
        if other.state == State::Blocked {
            self.state = State::Blocked;
        } else if self.state != State::Blocked && other.state == State::Mutual {
            self.state = State::Mutual;
        }
        if self.state != State::Incoming {
            self.intros.clear();
            self.ignored = false;
        }
        self.petname = self.petname.take().or(other.petname);
        self.verified |= other.verified;
        self.verified_at = self.verified_at.or(other.verified_at);
        self.warning = self.warning.take().or(other.warning);
        let seen = self
            .last_seen
            .unwrap_or_default()
            .max(other.last_seen.unwrap_or_default());
        self.last_seen = (seen != 0.0).then_some(seen);
    }

    pub fn reset(&mut self, ik: String, certs: Vec<Value>, profile: Value, now: f64, max: usize) {
        self.ik = ik;
        self.profile = None;
        self.certs = merge_certs(vec![], certs, &self.ik, &[], max);
        self.revocations.clear();
        self.verified = false;
        self.verified_at = None;
        self.warning = None;
        self.notice = Some(json!({"kind":"reset", "at":now}));
        self.profile(profile);
    }
}

#[derive(Deserialize)]
pub struct Request {
    pub ik: String,
    pub certs: Vec<Value>,
    pub profile: Value,
    pub intro: String,
}

pub fn request(
    have: Option<Contact>,
    hello: Request,
    now: f64,
    limits: &Limits,
) -> Result<(&'static str, Contact), &'static str> {
    let new = have.is_none();
    let mut contact = have.unwrap_or_else(|| Contact::blank(hello.ik, now, String::new()));
    if contact.state == State::Blocked {
        return Err("blocked");
    }
    if contact.ignored {
        return Err("ignored");
    }
    contact.profile(hello.profile);
    contact.certs = merge_certs(
        contact.certs,
        hello.certs,
        &contact.ik,
        &contact.revocations,
        limits.certs_kept,
    );
    if new {
        contact.state = State::Incoming;
    } else if contact.state == State::Outgoing {
        contact.state = State::Mutual;
        contact.intros.clear();
        return Ok(("mutual", contact));
    }
    if contact.state == State::Incoming {
        let intro = trim(&clean_intro(&hello.intro, limits.intro_max)).to_owned();
        if !intro.is_empty() && !contact.intros.contains(&intro) {
            if !new && contact.intros.len() >= limits.intros_max {
                return Err("limit");
            }
            contact.intros.push(intro);
        }
    }
    Ok((if new { "new" } else { "updated" }, contact))
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Change {
    Accept,
    Ignore,
    Block,
    Unfriended,
    Rename {
        petname: String,
        max: usize,
    },
    Verified {
        now: f64,
    },
    Devices {
        certs: Vec<Value>,
        revs: Vec<Value>,
        now: f64,
        max: usize,
    },
    Merge {
        other: Box<Contact>,
        now: f64,
        max: usize,
    },
    Reset {
        next: String,
        certs: Vec<Value>,
        profile: Value,
        now: f64,
        max: usize,
    },
    Profile {
        profile: Value,
    },
    Card {
        name: String,
        host: String,
        certs: Vec<Value>,
        max: usize,
    },
}

impl Contact {
    pub fn apply(mut self, change: Change) -> Option<Self> {
        match change {
            Change::Accept => self.accept(),
            Change::Ignore => {
                self.ignored = true;
                self.intros.clear();
            }
            Change::Block => {
                self.state = State::Blocked;
                self.intros.clear();
            }
            Change::Unfriended => {
                if self.state == State::Mutual {
                    self.state = State::Outgoing;
                }
            }
            Change::Rename { petname, max } => {
                let mut units: Vec<_> = keys::clean_name(&petname)
                    .encode_utf16()
                    .take(max)
                    .collect();
                if units.last().is_some_and(|u| (0xd800..=0xdbff).contains(u)) {
                    units.pop();
                }
                self.petname = (!units.is_empty()).then(|| String::from_utf16_lossy(&units));
            }
            Change::Verified { now } => {
                self.verified = true;
                self.verified_at = Some(now);
                self.warning = None;
            }
            Change::Devices {
                certs,
                revs,
                now,
                max,
            } => self.devices(certs, revs, now, max),
            Change::Merge { other, now, max } => self.merge(*other, now, max),
            Change::Reset {
                next,
                certs,
                profile,
                now,
                max,
            } => self.reset(next, certs, profile, now, max),
            Change::Profile { profile } => {
                if !self.profile(profile) {
                    return None;
                }
            }
            Change::Card {
                name,
                host,
                certs,
                max,
            } => self.card(name, host, certs, max),
        }
        Some(self)
    }
}

#[derive(Deserialize)]
pub struct Row {
    pub ik: String,
    pub state: State,
    #[serde(default)]
    pub ignored: bool,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub added: f64,
}

pub fn overflow(rows: &[Row], max: usize) -> Vec<&str> {
    let mut pending: Vec<_> = rows
        .iter()
        .filter(|c| c.state == State::Incoming && !c.ignored && !c.verified)
        .collect();
    pending.sort_by(|a, b| a.added.total_cmp(&b.added));
    pending.truncate(pending.len().saturating_sub(max));
    pending.into_iter().map(|c| c.ik.as_str()).collect()
}
