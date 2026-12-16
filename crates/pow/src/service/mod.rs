//! Instance-local trust state. Supply a resolved session and the client's address group and
//! wider network.
//! Every exchange for the instance must use the same state and server clock.

mod gate;
mod keys;
mod settings;
mod socket;
mod tables;

use std::net::IpAddr;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Caller, Redeemer, binding, client_id_ok};
pub use gate::{Action, Decision, Needs, Payment, Rate, Rates, Status};
pub use keys::{Keys, Reload};
pub use settings::{Settings, Signals, Terms, Who};
pub use socket::{Advice, Socket};
pub use tables::{Bootstrap, Spend};
use tables::{Cost, Limits, Meter, Spent};

const SKEW: u64 = 30;
const DAY: u64 = 86_400;
pub type Id = [u8; 16];

fn random() -> Result<Id, Error> {
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|_| Error::Unavailable)?;
    Ok(id)
}

fn identifier(text: &str) -> Option<Id> {
    if text.len() != 22 {
        return None;
    }
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}

fn live(iat: u64, exp: u64, now: u64) -> bool {
    exp > iat
        && iat <= now.saturating_add(SKEW)
        && exp.checked_add(SKEW).is_some_and(|end| now < end)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Disabled,
    Invalid,
    Settings,
    Algorithm,
    Unavailable,
    Wait(u32),
    Exhausted,
    Required(Purpose, Option<u64>),
    NoToken,
}

impl Error {
    pub fn status(self) -> u16 {
        match self {
            Self::Disabled => 404,
            Self::Invalid | Self::Algorithm | Self::NoToken | Self::Settings => 400,
            Self::Wait(_) | Self::Required(_, _) | Self::Exhausted => 429,
            Self::Unavailable => 503,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Disabled => "Not found",
            Self::Invalid => "Invalid or expired challenge",
            Self::Algorithm => "No supported algorithm",
            Self::Settings => "Invalid trust settings",
            Self::Wait(_) => "Too many requests. Try again later",
            Self::Required(_, _) | Self::Exhausted => {
                "This instance needs a newer version of the app"
            }
            Self::NoToken => "This needs a newer version of the app",
            Self::Unavailable => "Try again soon",
        }
    }

    pub fn retry_after(self) -> Option<u32> {
        match self {
            Self::Wait(seconds) => Some(seconds),
            Self::Required(_, _) | Self::Exhausted => Some(300),
            _ => None,
        }
    }

    pub fn required(self) -> Option<String> {
        let Self::Required(purpose, level) = self else {
            return None;
        };
        Some(match level {
            Some(n) => format!("{}; level={n}", purpose.name()),
            None => purpose.name().to_owned(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Purpose {
    General,
    Signin,
    Page,
}

impl Purpose {
    pub fn name(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Signin => "signin",
            Self::Page => "page",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Session<'a> {
    stored: &'a str,
    created: u64,
    sso: bool,
}

impl<'a> Session<'a> {
    pub fn resolved(stored: &'a str, created: u64, sso: bool) -> Option<Self> {
        let digest = stored.strip_prefix("h:")?;
        (digest.len() == 64
            && digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
        .then_some(Self {
            stored,
            created,
            sso,
        })
    }
}

pub struct Request<'a> {
    group: String,
    wide: String,
    client: Option<&'a str>,
    ua: &'a str,
    session: Option<Session<'a>>,
}

impl<'a> Request<'a> {
    pub fn new(
        group: IpAddr,
        wide: IpAddr,
        client: Option<&'a str>,
        ua: &'a str,
        session: Option<Session<'a>>,
    ) -> Result<Self, Error> {
        if ua.len() > 8192 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            group: group.to_string(),
            wide: wide.to_string(),
            client: client.filter(|id| client_id_ok(id)),
            ua,
            session,
        })
    }

    fn subject(
        &self,
        key: &[u8],
        purpose: Purpose,
        username: Option<&str>,
        bind_ip: bool,
    ) -> String {
        let caller = match purpose {
            Purpose::General => match self.session {
                Some(s) => Caller::Session(s.stored),
                None => Caller::Guest {
                    group: &self.group,
                    client: self.client,
                },
            },
            Purpose::Signin => Caller::Signin {
                group: &self.group,
                username,
                client: self.client,
            },
            Purpose::Page => Caller::Page {
                ua: self.ua,
                group: bind_ip.then_some(&self.group),
            },
        };
        binding(key, caller)
    }
}

#[derive(Serialize, Deserialize)]
struct Puzzle {
    v: u8,
    alg: String,
    cls: Purpose,
    sub: String,
    k: u32,
    w: u64,
    iat: u64,
    exp: u64,
    r: String,
}

#[derive(Serialize, Deserialize)]
struct Token {
    v: u8,
    id: String,
    sub: String,
    cls: Purpose,
    lvl: u64,
    iat: u64,
    exp: u64,
    bud: u32,
}

#[derive(Serialize, Deserialize)]
struct Pass {
    v: u8,
    id: String,
    sub: String,
    lvl: u64,
    iat: u64,
    exp: u64,
}

#[derive(Serialize)]
pub struct Challenge {
    pub challenge: String,
    pub alg: &'static str,
    pub k: u32,
    pub target: String,
    pub work: u64,
    pub expires_at: u64,
    pub estimate: Estimate,
}

#[derive(Serialize)]
pub struct Estimate {
    pub laptop_ms: u64,
    pub phone_ms: u64,
    pub slow_phone_ms: u64,
}

#[derive(Serialize)]
pub struct Issued {
    pub token: String,
    pub kind: Purpose,
    pub expires_at: u64,
    pub budget: u32,
    pub renew_at: u64,
    pub level: u64,
}

pub struct PagePass {
    pub cookie: String,
    pub expires_at: u64,
}

#[derive(Debug)]
pub struct Solved {
    r: String,
    level: u64,
    expires_at: u64,
}

impl Solved {
    pub fn nonce(&self) -> &str {
        &self.r
    }
    pub fn level(&self) -> u64 {
        self.level
    }
    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
}

pub struct Ask<'a> {
    pub purpose: Purpose,
    pub algorithms: &'a [&'a str],
    pub username: Option<&'a str>,
    pub min_work: u64,
    pub page_cookie: Option<&'a str>,
}

impl Default for Ask<'_> {
    fn default() -> Self {
        Self {
            purpose: Purpose::General,
            algorithms: &["s256"],
            username: None,
            min_work: 0,
            page_cookie: None,
        }
    }
}

pub struct Solution<'a> {
    pub challenge: &'a str,
    pub nonces: &'a str,
    pub username: Option<&'a str>,
}

struct Verified {
    purpose: Purpose,
    nonce: Id,
    expires_at: u64,
    level: u64,
    subject: String,
}

pub struct Trust {
    keys: Keys,
    settings: Settings,
    secret: Zeroizing<Id>,
    spent: Spent,
    meter: Meter,
    limits: Limits,
    last: u64,
}

impl Trust {
    pub fn new(settings: Settings, keys: Keys) -> Result<Self, Error> {
        settings.validate()?;
        Ok(Self {
            settings,
            keys,
            secret: Zeroizing::new(random()?),
            spent: Spent::default(),
            meter: Meter::new(settings.meter_limit),
            limits: Limits::default(),
            last: 0,
        })
    }

    pub fn configure(&mut self, settings: Settings) -> Result<(), Error> {
        settings.validate()?;
        if settings.meter_limit != self.settings.meter_limit {
            return Err(Error::Settings);
        }
        self.settings = settings;
        Ok(())
    }

    /// Whether this copy shares its token counts with other copies. Off, nothing is kept for
    /// `meter_drain`.
    pub fn share_meter(&mut self, on: bool) {
        self.meter.share(on);
    }

    /// What this copy's tokens spent since the last flush, to add to the counts every copy
    /// shares.
    pub fn meter_drain(&mut self) -> Vec<Spend> {
        self.meter.drain()
    }

    /// A flush that failed: its units count as unflushed again.
    pub fn meter_restore(&mut self, spends: &[Spend]) {
        self.meter.restore(spends);
    }

    /// The shared count of the token `id` after a flush.
    pub fn meter_settle(&mut self, id: Id, total: u32) {
        self.meter.settle(id, total);
    }

    /// The single-use key of a challenge this ring sealed, with when it may be forgotten: for
    /// a set of used solutions that every copy shares. Read only after the solution passed.
    pub fn spent_key(&self, challenge: &str) -> Option<(String, u64)> {
        let (_, puzzle) = self.keys.open::<Puzzle>("c1", challenge)?;
        Some((puzzle.r, puzzle.exp.checked_add(SKEW)?))
    }

    pub fn reload(&mut self, keys: Keys) {
        self.keys = keys;
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn keys(&self) -> &Keys {
        &self.keys
    }

    /// Whether a sealed string names a key this ring doesn't hold: a reason to read the stored
    /// keys again.
    pub fn unknown_key(&self, sealed: &str) -> bool {
        ["c1", "t1", "g1"]
            .into_iter()
            .find_map(|kind| crate::kid_of(kind, sealed))
            .is_some_and(|kid| !self.keys.contains(kid))
    }

    fn advance(&mut self, now: u64) -> Result<(), Error> {
        if now < self.last || now > u64::MAX - 2 * DAY {
            return Err(Error::Unavailable);
        }
        self.last = now;
        Ok(())
    }

    pub fn bootstrap(&mut self, path: Bootstrap, req: &Request<'_>, now: u64) -> Result<(), Error> {
        if (!self.settings.enabled && !matches!(path, Bootstrap::NetworkSelf))
            || (matches!(path, Bootstrap::Pass) && !self.settings.pages)
        {
            return Err(Error::Disabled);
        }
        self.advance(now)?;
        self.limits.check(&self.secret, req, path, now)
    }

    pub fn page_ok(&self, req: &Request<'_>, cookie: &str, now: u64) -> bool {
        if !self.settings.enabled || !self.settings.pages || now < self.last {
            return false;
        }
        self.keys
            .open::<Pass>("g1", cookie)
            .is_some_and(|(key, pass)| {
                pass.v == 1
                    && identifier(&pass.id).is_some()
                    && live(pass.iat, pass.exp, now)
                    && pass.sub
                        == req.subject(
                            key.bytes(),
                            Purpose::Page,
                            None,
                            self.settings.page_bind_address,
                        )
            })
    }

    pub fn challenge(
        &mut self,
        req: &Request<'_>,
        ask: Ask<'_>,
        signals: Signals,
        now: u64,
    ) -> Result<Challenge, Error> {
        self.bootstrap(Bootstrap::Challenge, req, now)?;
        let settings = self.settings;
        let Ask {
            purpose,
            algorithms,
            username,
            min_work,
            page_cookie,
        } = ask;
        if purpose == Purpose::Page && !settings.pages {
            return Err(Error::Disabled);
        }
        if algorithms.len() > 32 || !algorithms.contains(&"s256") {
            return Err(Error::Algorithm);
        }
        if username.is_some_and(|name| purpose != Purpose::Signin || name.len() > 16_384) {
            return Err(Error::Invalid);
        }
        let discounted = settings.page_bind_address
            && page_cookie.is_some_and(|cookie| self.page_ok(req, cookie, now));
        let score = signals.score(purpose, username.is_some(), req, discounted, now);
        let load = if signals.in_flight >= (settings.load_high * 3).div_ceil(4) {
            4
        } else {
            0
        };
        let base = match purpose {
            Purpose::Signin => settings.work_signin,
            Purpose::General | Purpose::Page => settings.work_general,
        };
        let Some(work) = crate::work_with_load(base, score, load, 8, settings.work_max)
            .map(|n| n.max(min_work))
            .filter(|n| *n <= settings.work_max)
        else {
            return Err(self.limits.wait(&self.secret, req, now));
        };
        let key = self.keys.sealing(now).ok_or(Error::Unavailable)?;
        let life = crate::life_secs(work, settings.slow_rate);
        let expires_at = now.checked_add(life + SKEW).ok_or(Error::Unavailable)? - SKEW;
        let k = settings.k;
        let challenge = key.seal(
            "c1",
            &Puzzle {
                v: 1,
                alg: "s256".into(),
                cls: purpose,
                sub: req.subject(key.bytes(), purpose, username, settings.page_bind_address),
                k,
                w: work,
                iat: now,
                exp: expires_at,
                r: URL_SAFE_NO_PAD.encode(random()?),
            },
        )?;
        Ok(Challenge {
            challenge,
            k,
            work,
            alg: "s256",
            target: crate::target_for(k, work).to_string(),
            expires_at,
            estimate: Estimate {
                laptop_ms: work.div_ceil(20_000),
                phone_ms: work.div_ceil(6_000),
                slow_phone_ms: work.div_ceil(2_000),
            },
        })
    }
}

/// The standard redeem body carries no username. Preserve the authenticated
/// username commitment, checking the address and client against this request.
fn same_signin_device(subject: &str, expected: &str) -> bool {
    let Some((group, rest)) = subject.split_once(',') else {
        return false;
    };
    let (user, client) = rest
        .split_once(',')
        .map_or((rest, None), |(u, c)| (u, Some(c)));
    let Some(name) = user.strip_prefix("u:") else {
        return false;
    };
    let (address, id) = expected
        .split_once(',')
        .map_or((expected, None), |(a, c)| (a, Some(c)));
    name.len() == 20
        && name
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && group == address
        && client == id
}

impl Trust {
    fn verify_solution(
        &self,
        req: &Request<'_>,
        solution: Solution<'_>,
        redeem: Redeemer,
        now: u64,
    ) -> Result<Verified, Error> {
        let Solution {
            challenge,
            nonces,
            username,
        } = solution;
        let (original, proof) = self
            .keys
            .open::<Puzzle>("c1", challenge)
            .ok_or(Error::Invalid)?;
        if proof.v != 1
            || proof.alg != "s256"
            || !crate::accepts(redeem, proof.cls.name())
            || !(1..=crate::K_MAX).contains(&proof.k)
            || !(1024..=1 << 40).contains(&proof.w)
            || !live(proof.iat, proof.exp, now)
            || username.is_some_and(|name| proof.cls != Purpose::Signin || name.len() > 16_384)
        {
            return Err(Error::Invalid);
        }
        let nonce = identifier(&proof.r).ok_or(Error::Invalid)?;
        let current = self.keys.sealing(now).ok_or(Error::Unavailable)?;
        let subject = |key: &keys::Key| {
            req.subject(
                key.bytes(),
                proof.cls,
                username,
                self.settings.page_bind_address,
            )
        };
        let expected = subject(original);
        let bound = if proof.sub == expected {
            subject(current)
        } else if proof.cls == Purpose::Signin
            && username.is_none()
            && std::ptr::eq(original, current)
            && same_signin_device(&proof.sub, &expected)
        {
            proof.sub
        } else {
            return Err(Error::Invalid);
        };
        let winners = crate::decode_nonces(nonces, proof.k).ok_or(Error::Invalid)?;
        let target = crate::target_for(proof.k, proof.w);
        if !crate::verify(&crate::seed_of(challenge), proof.k, target, &winners) {
            return Err(Error::Invalid);
        }
        Ok(Verified {
            purpose: proof.cls,
            nonce,
            expires_at: proof.exp,
            level: proof.w,
            subject: bound,
        })
    }

    fn issue(
        &self,
        purpose: Purpose,
        account: bool,
        subject: String,
        level: u64,
        now: u64,
    ) -> Result<Issued, Error> {
        let terms = self
            .settings
            .terms(purpose, account)
            .ok_or(Error::Invalid)?;
        let expires_at = now
            .checked_add(terms.life + SKEW)
            .ok_or(Error::Unavailable)?
            - SKEW;
        let key = self.keys.sealing(now).ok_or(Error::Unavailable)?;
        let token = key.seal(
            "t1",
            &Token {
                v: 1,
                id: URL_SAFE_NO_PAD.encode(random()?),
                sub: subject,
                cls: purpose,
                lvl: level,
                iat: now,
                exp: expires_at,
                bud: terms.budget,
            },
        )?;
        Ok(Issued {
            token,
            kind: purpose,
            expires_at,
            budget: terms.budget,
            renew_at: now + terms.life * 4 / 5,
            level,
        })
    }

    pub fn token(
        &mut self,
        req: &Request<'_>,
        solution: Solution<'_>,
        now: u64,
    ) -> Result<Issued, Error> {
        self.bootstrap(Bootstrap::Token, req, now)?;
        let proof = self.verify_solution(req, solution, Redeemer::Token, now)?;
        let answer = self.issue(
            proof.purpose,
            req.session.is_some(),
            proof.subject,
            proof.level,
            now,
        )?;
        self.spent
            .claim(&self.secret, req, proof.nonce, proof.expires_at, now)?;
        Ok(answer)
    }

    pub fn pass(
        &mut self,
        req: &Request<'_>,
        solution: Solution<'_>,
        now: u64,
    ) -> Result<PagePass, Error> {
        self.bootstrap(Bootstrap::Pass, req, now)?;
        let proof = self.verify_solution(req, solution, Redeemer::Pass, now)?;
        let life = u64::from(self.settings.page_days) * DAY;
        let expires_at = now.checked_add(life + SKEW).ok_or(Error::Unavailable)? - SKEW;
        let key = self.keys.sealing(now).ok_or(Error::Unavailable)?;
        let cookie = key.seal(
            "g1",
            &Pass {
                v: 1,
                id: URL_SAFE_NO_PAD.encode(random()?),
                sub: proof.subject,
                lvl: proof.level,
                iat: now,
                exp: expires_at,
            },
        )?;
        self.spent
            .claim(&self.secret, req, proof.nonce, proof.expires_at, now)?;
        Ok(PagePass { cookie, expires_at })
    }

    /// The onboarding write must also persist the unique nonce in its transaction.
    pub fn redeem(
        &mut self,
        req: &Request<'_>,
        solution: Solution<'_>,
        minimum: u64,
        now: u64,
    ) -> Result<Solved, Error> {
        if !self.settings.enabled {
            return Err(Error::Disabled);
        }
        self.advance(now)?;
        let proof = self.verify_solution(req, solution, Redeemer::Redeem, now)?;
        if proof.level < minimum {
            return Err(Error::Invalid);
        }
        self.spent
            .claim(&self.secret, req, proof.nonce, proof.expires_at, now)?;
        Ok(Solved {
            r: URL_SAFE_NO_PAD.encode(proof.nonce),
            level: proof.level,
            expires_at: proof.expires_at,
        })
    }
}

#[cfg(test)]
mod tests;
