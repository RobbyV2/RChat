use std::collections::BTreeSet;

use rchat_fed::call::Origin;
use rchat_route::{Policy, Route, Tag, Target, route_conn};

use super::wire::route::{Kind, Surface};
use super::{Address, Book, Error};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preference {
    #[default]
    Automatic,
    HttpsOnly,
    PreferTor,
    TorOnly,
    PreferI2p,
    I2pOnly,
}

impl Preference {
    pub fn hides_ip(self) -> bool {
        matches!(self, Self::TorOnly | Self::I2pOnly)
    }

    fn order(self) -> &'static [Kind] {
        use Kind::{Https, I2p, Onion};
        match self {
            Self::Automatic => &[Https, Onion, I2p],
            Self::HttpsOnly => &[Https],
            Self::PreferTor => &[Onion, Https, I2p],
            Self::TorOnly => &[Onion],
            Self::PreferI2p => &[I2p, Onion, Https],
            Self::I2pOnly => &[I2p],
        }
    }
}

pub struct Attempt<'a> {
    address: &'a Address,
    instance: &'a str,
    route: Route,
    deadline_secs: u16,
    preferred: bool,
    card_hash: [u8; 32],
}

impl<'a> Attempt<'a> {
    pub fn address(&self) -> &'a Address {
        self.address
    }

    pub fn route(&self) -> &Route {
        &self.route
    }

    pub fn deadline_secs(&self) -> u16 {
        self.deadline_secs
    }
}

struct Kept {
    address: String,
    until: i64,
    probe: i64,
}

pub struct Session {
    book: Book,
    tag: Tag,
    own_domain: Origin,
    preference: Preference,
    kept: Option<Kept>,
    mismatches: BTreeSet<String>,
    exhausted: bool,
}

impl Session {
    pub fn new(book: Book, tag: Tag, own_domain: Origin, preference: Preference) -> Self {
        Self {
            book,
            tag,
            own_domain,
            preference,
            kept: None,
            mismatches: BTreeSet::new(),
            exhausted: false,
        }
    }

    pub fn update_card(&mut self, bytes: &[u8], now: i64) -> Result<bool, Error> {
        self.book.update(bytes, now)
    }

    pub fn set_preference(&mut self, preference: Preference) {
        if self.preference != preference {
            self.kept = None;
            self.preference = preference;
        }
    }

    pub fn attempts(&self, policy: &Policy, now: i64, starting_i2p: bool) -> Vec<Attempt<'_>> {
        if self.exhausted {
            return vec![];
        }
        let Some(card) = self.book.current(now) else {
            return vec![];
        };
        let order = self.preference.order();
        let mut options: Vec<_> = card
            .routes
            .iter()
            .filter(|a| a.serves(Surface::Client) && !self.mismatches.contains(&a.raw))
            .filter_map(|a| {
                let rank = order.iter().position(|kind| *kind == a.kind)?;
                let route = route_conn(
                    policy,
                    Target {
                        destination: a.destination.clone(),
                        tag: Some(self.tag.clone()),
                    },
                );
                if route.held().is_some() {
                    return None;
                }
                let deadline_secs = match a.kind {
                    Kind::Https => 10,
                    Kind::Onion => 45,
                    Kind::I2p if starting_i2p => 300,
                    Kind::I2p => 90,
                    _ => return None,
                };
                let attempt = Attempt {
                    address: a,
                    instance: &card.id,
                    route,
                    deadline_secs,
                    preferred: false,
                    card_hash: card.digest,
                };
                let key = (
                    rank,
                    a.raw != self.own_domain.as_str(),
                    std::cmp::Reverse(a.weight),
                );
                Some((key, attempt))
            })
            .collect();
        options.sort_by_key(|(key, _)| *key);
        if let Some((_, first)) = options.first_mut() {
            first.preferred = true;
        }
        if let Some(kept) = &self.kept
            && now < kept.until
            && let Some(index) = options
                .iter()
                .position(|(_, a)| a.address.raw == kept.address)
        {
            options[..=index].rotate_right(1);
        }
        options.into_iter().map(|(_, attempt)| attempt).collect()
    }

    pub fn probe(&self, policy: &Policy, now: i64) -> Option<Attempt<'_>> {
        let kept = self.kept.as_ref()?;
        if now < kept.probe || now >= kept.until {
            return None;
        }
        self.attempts(policy, now, false)
            .into_iter()
            .find(|a| a.preferred && a.address.raw != kept.address)
    }

    pub fn outcome(&mut self, result: Outcome, policy: &Policy, now: i64) -> Result<(), Error> {
        let card = self.book.current(now).ok_or(Error::Clock)?;
        if result.tag != self.tag
            || result.card_hash != card.digest
            || !self
                .attempts(policy, now, false)
                .iter()
                .any(|a| a.address.raw == result.address && a.route == result.route)
        {
            return Err(Error::Route);
        }
        match result.status {
            Status::Authenticated => {
                self.kept = Some(Kept {
                    address: result.address,
                    until: now.saturating_add(24 * 3600),
                    probe: now.saturating_add(1800),
                });
                Ok(())
            }
            Status::Failed | Status::Mismatch => {
                if let Some(kept) = &mut self.kept {
                    if kept.address == result.address {
                        self.kept = None;
                    } else if result.preferred {
                        kept.probe = now.saturating_add(1800);
                    }
                }
                if result.status == Status::Mismatch {
                    if self.mismatches.len() >= 64 {
                        self.kept = None;
                        self.exhausted = true;
                    } else {
                        self.mismatches.insert(result.address);
                    }
                    return Err(Error::Identity);
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Authenticated,
    Failed,
    Mismatch,
}

pub struct Outcome {
    status: Status,
    tag: Tag,
    route: Route,
    address: String,
    card_hash: [u8; 32],
    preferred: bool,
}

impl Attempt<'_> {
    pub fn failed(self) -> Outcome {
        self.result(Status::Failed)
    }

    pub fn answered(self, authenticated_origin: &str, instance_id: &str) -> Outcome {
        let matches = authenticated_origin == self.address.raw && instance_id == self.instance;
        self.result(if matches {
            Status::Authenticated
        } else {
            Status::Mismatch
        })
    }

    fn result(self, status: Status) -> Outcome {
        Outcome {
            status,
            tag: self.route.target().tag.clone().expect("session route"),
            route: self.route,
            address: self.address.raw.clone(),
            card_hash: self.card_hash,
            preferred: self.preferred,
        }
    }
}
