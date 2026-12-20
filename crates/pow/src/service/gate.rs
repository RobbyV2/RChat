use serde::Serialize;

use super::{Cost, Error, Id, Issued, Purpose, Request, Session, Token, Trust, identifier, live};

#[derive(Clone, Copy)]
pub enum Action<'a> {
    Read,
    Write,
    /// A gateway can upload authenticated frames without an account.
    GatewayWrite,
    Create,
    Search,
    Upload,
    Media,
    Realtime,
    Signin(Option<&'a str>),
    Register(&'a str),
    Bulk(crate::BulkAsk),
}

impl Action<'_> {
    fn purpose(self) -> Purpose {
        match self {
            Self::Signin(_) | Self::Register(_) => Purpose::Signin,
            _ => Purpose::General,
        }
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Signin(username) => *username,
            Self::Register(username) => Some(username),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Rate {
    pub accounts: bool,
    pub guests: bool,
    pub cost: u32,
}

impl Rate {
    fn both(cost: u32) -> Self {
        Self {
            accounts: true,
            guests: true,
            cost,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Rates {
    pub read: Rate,
    pub write: Rate,
    pub create: Rate,
    pub search: Rate,
    pub upload: Rate,
    pub media: Rate,
    pub realtime: Rate,
    pub signin: Rate,
    pub bulk: Rate,
}

impl Default for Rates {
    fn default() -> Self {
        Self {
            read: Rate::both(1),
            write: Rate::both(2),
            create: Rate::both(20),
            search: Rate::both(5),
            upload: Rate::both(10),
            media: Rate::both(2),
            realtime: Rate::both(5),
            signin: Rate::both(1),
            bulk: Rate::both(1),
        }
    }
}

impl Rates {
    pub const COST_MAX: u32 = 10_000;

    fn class(&mut self, name: &str) -> Option<&mut Rate> {
        Some(match name {
            "read" => &mut self.read,
            "write" => &mut self.write,
            "create" => &mut self.create,
            "search" => &mut self.search,
            "upload" => &mut self.upload,
            "media" => &mut self.media,
            "realtime" => &mut self.realtime,
            "signin" => &mut self.signin,
            "bulk" => &mut self.bulk,
            _ => return None,
        })
    }

    /// These rates with the classes a JSON object names laid over them. A class gives any of
    /// `guests`, `accounts` and `cost`; the error names the first class or field it refuses.
    pub fn merged(mut self, json: &str) -> Result<Rates, String> {
        if json.trim().is_empty() {
            return Ok(self);
        }
        let classes: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(json).map_err(|_| "expected a JSON object of classes")?;
        for (name, fields) in &classes {
            let rate = self
                .class(name)
                .ok_or_else(|| format!("unknown class {name}"))?;
            let fields = fields
                .as_object()
                .ok_or_else(|| format!("{name}: expected an object"))?;
            for (field, value) in fields {
                match (field.as_str(), value.as_bool(), value.as_u64()) {
                    ("guests", Some(on), _) => rate.guests = on,
                    ("accounts", Some(on), _) => rate.accounts = on,
                    ("cost", _, Some(cost)) if cost <= u64::from(Self::COST_MAX) => {
                        rate.cost = cost as u32
                    }
                    ("cost", _, _) => {
                        return Err(format!("{name}.cost: expected 0 to {}", Self::COST_MAX));
                    }
                    ("guests" | "accounts", _, _) => {
                        return Err(format!("{name}.{field}: expected true or false"));
                    }
                    _ => return Err(format!("{name}: unknown field {field}")),
                }
            }
        }
        Ok(self)
    }

    pub(super) fn valid(&self) -> bool {
        [
            self.read,
            self.write,
            self.create,
            self.search,
            self.upload,
            self.media,
            self.realtime,
            self.signin,
            self.bulk,
        ]
        .iter()
        .all(|rate| rate.cost <= Self::COST_MAX)
    }

    pub(super) fn charge(self, action: Action<'_>, account: bool) -> Option<Cost> {
        let rate = match action {
            Action::Media if account => return None,
            Action::Read => self.read,
            Action::Write | Action::GatewayWrite => self.write,
            Action::Create => self.create,
            Action::Search => self.search,
            Action::Upload => self.upload,
            Action::Media => self.media,
            Action::Realtime => self.realtime,
            Action::Signin(_) | Action::Register(_) => self.signin,
            Action::Bulk(_) => self.bulk,
        };
        if (account && !rate.accounts) || (!account && !rate.guests) {
            return None;
        }
        Some(match action {
            Action::Register(_) => Cost::All,
            Action::Bulk(ask) => Cost::Units(rate.cost.saturating_mul(ask.cost().max(1))),
            _ => Cost::Units(rate.cost),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Needs {
    pub general: bool,
    pub signin: bool,
}

#[derive(Serialize)]
pub struct Status {
    pub kind: Purpose,
    pub expires_at: u64,
    pub remaining: u32,
    pub level: u64,
    #[serde(skip)]
    id: Id,
    #[serde(skip)]
    budget: u32,
}

impl Status {
    /// Units spent from this verified trust token's budget.
    pub fn used(&self) -> u32 {
        self.budget.saturating_sub(self.remaining)
    }

    /// Only a token verified for this caller can name a shared meter.
    pub fn meter_id(&self) -> &Id {
        &self.id
    }
}

pub struct Payment {
    status: Status,
    renew: bool,
    owner: Id,
    kid: String,
}

impl Payment {
    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn renew(&self) -> bool {
        self.renew
    }

    /// The paying token's single-use key and when it may be forgotten, for a set every copy
    /// shares.
    pub fn spent_key(&self) -> (String, u64) {
        (
            format!("t:{}", crate::hex(&self.status.id)),
            self.status.expires_at.saturating_add(super::SKEW),
        )
    }
}

/// A successful trust payment gives no authority over a server or an account.
pub enum Decision {
    NotNeeded,
    Paid(Payment),
}

impl Decision {
    pub fn require_level(&self, minimum: u64) -> Result<(), Error> {
        match self {
            Self::NotNeeded => Err(Error::NoToken),
            Self::Paid(p) if p.status.kind != Purpose::General => Err(Error::NoToken),
            Self::Paid(p) if p.status.level < minimum => {
                Err(Error::Required(Purpose::General, Some(minimum)))
            }
            Self::Paid(_) => Ok(()),
        }
    }
}

impl Trust {
    pub(super) fn authenticate(
        &self,
        req: &Request<'_>,
        wire: &str,
        purpose: Purpose,
        username: Option<&str>,
        now: u64,
    ) -> Option<(Token, Id)> {
        let (key, token) = self.keys.open::<Token>("t1", wire)?;
        if token.v != 1
            || token.cls != purpose
            || purpose == Purpose::Page
            || username.is_some_and(|u| u.len() > 16_384)
            || !live(token.iat, token.exp, now)
            || token.bud == 0
            || token.sub != req.subject(key.bytes(), purpose, username, false)
        {
            return None;
        }
        let id = identifier(&token.id)?;
        Some((token, id))
    }

    /// The state of the token `wire` for this caller: a general one, or a sign-in one that
    /// names no username.
    pub fn status(
        &mut self,
        req: &Request<'_>,
        wire: &str,
        now: u64,
    ) -> Result<Option<Status>, Error> {
        self.bootstrap(super::Bootstrap::Status, req, now)?;
        let Some((token, id)) = [Purpose::General, Purpose::Signin]
            .into_iter()
            .find_map(|purpose| self.authenticate(req, wire, purpose, None, now))
        else {
            return Ok(None);
        };
        let remaining = self.meter.remaining(&id, token.bud, now);
        Ok(Some(Status {
            kind: token.cls,
            expires_at: token.exp,
            remaining,
            level: token.lvl,
            id,
            budget: token.bud,
        }))
    }

    /// Include the shared count, even on a copy that has never charged this token.
    pub fn meter_seen(&mut self, status: &mut Status, total: u32) {
        let until = status.expires_at.saturating_add(super::SKEW);
        let used = self.meter.seen(status.id, total, until);
        status.remaining = status.budget.saturating_sub(used);
    }

    /// Which tokens the settings ask of this caller.
    pub fn needs(&self, req: &Request<'_>) -> Needs {
        let account = req.session.is_some();
        Needs {
            general: self.settings.needed(Purpose::General, account),
            signin: self.settings.needed(Purpose::Signin, account),
        }
    }

    pub(super) fn owner(&self, req: &Request<'_>) -> Id {
        let subject = req.subject(&self.secret[..], Purpose::General, None, false);
        let hash = crate::hmac_of(&self.secret[..], &[b"trust-owner\0", subject.as_bytes()]);
        hash[..16].try_into().expect("fixed digest prefix")
    }

    pub(super) fn pay(
        &mut self,
        req: &Request<'_>,
        wire: &str,
        action: Action<'_>,
        cost: Cost,
        minimum: u64,
        now: u64,
    ) -> Result<Payment, Error> {
        let purpose = action.purpose();
        let required = Error::Required(purpose, None);
        let (token, id) = self
            .authenticate(req, wire, purpose, action.name(), now)
            .ok_or(required)?;
        if token.lvl < minimum {
            return Err(Error::Required(purpose, Some(minimum)));
        }
        let remaining = self
            .meter
            .charge(id, token.bud, token.exp, cost, now)
            .map_err(|e| match e {
                Error::Unavailable => e,
                _ => required,
            })?;
        let renew = u64::from(remaining) * 5 <= u64::from(token.bud)
            || u128::from(now.saturating_sub(token.iat))
                >= u128::from(token.exp - token.iat) * 4 / 5;
        Ok(Payment {
            status: Status {
                kind: purpose,
                expires_at: token.exp,
                remaining,
                level: token.lvl,
                id,
                budget: token.bud,
            },
            renew,
            owner: self.owner(req),
            kid: crate::kid_of("t1", wire).ok_or(required)?.to_owned(),
        })
    }

    /// Invoke after ordinary route selection and policy, before the handler.
    pub fn gate(
        &mut self,
        req: &Request<'_>,
        wire: Option<&str>,
        action: Action<'_>,
        minimum: u64,
        now: u64,
    ) -> Result<Decision, Error> {
        let account = req.session.is_some();
        if !self.settings.needed(action.purpose(), account) {
            return Ok(Decision::NotNeeded);
        }
        let Some(cost) = self.settings.rates.charge(action, account) else {
            return Ok(Decision::NotNeeded);
        };
        self.advance(now)?;
        let token = wire.ok_or(Error::Required(action.purpose(), None))?;
        self.pay(req, token, action, cost, minimum, now)
            .map(Decision::Paid)
    }

    /// Like `gate`, but asks a token of the caller whatever the settings say of its kind and
    /// class, for a request a policy rule challenges. A class the settings leave free for this
    /// caller costs one unit.
    pub fn demand(
        &mut self,
        req: &Request<'_>,
        wire: Option<&str>,
        action: Action<'_>,
        minimum: u64,
        now: u64,
    ) -> Result<Decision, Error> {
        if !self.settings.enabled {
            return Ok(Decision::NotNeeded);
        }
        let account = req.session.is_some();
        let cost = self
            .settings
            .rates
            .charge(action, account)
            .unwrap_or(Cost::Units(1));
        self.advance(now)?;
        let token = wire.ok_or(Error::Required(action.purpose(), None))?;
        self.pay(req, token, action, cost, minimum, now)
            .map(Decision::Paid)
    }

    /// Consume a paid sign-in only after the login handler created its new session. The grant
    /// spends what the sign-in token has left, so one sign-in token buys one general token, and
    /// none is given for a sign-in that proved less work than a general token asks.
    pub fn after_signin(
        &mut self,
        original: &Request<'_>,
        payment: Payment,
        session: Session<'_>,
        now: u64,
    ) -> Result<Issued, Error> {
        if !self.settings.enabled {
            return Err(Error::Disabled);
        }
        self.advance(now)?;
        if payment.status.kind != Purpose::Signin
            || payment.owner != self.owner(original)
            || payment.status.expires_at.saturating_add(super::SKEW) <= now
            || !self.keys.contains(&payment.kid)
            || payment.status.level < self.settings.work_general
        {
            return Err(Error::Invalid);
        }
        let until = payment.status.expires_at;
        self.spent
            .claim(&self.secret, original, payment.status.id, until, now)
            .map_err(|_| Error::Exhausted)?;
        let _ = self.meter.charge(
            payment.status.id,
            payment.status.budget,
            until,
            super::Cost::All,
            now,
        );
        let key = self.keys.sealing(now).ok_or(Error::Unavailable)?;
        let subject = crate::binding(key.bytes(), crate::Caller::Session(session.stored));
        self.issue(Purpose::General, true, subject, payment.status.level, now)
    }
}
