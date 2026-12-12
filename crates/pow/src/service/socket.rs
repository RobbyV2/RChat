use super::{Action, Cost, Decision, Error, Id, Payment, Purpose, Request, Trust, Zeroizing};

const PERIOD: u64 = 300;
const GRACE: u64 = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Advice {
    None,
    TrustLow,
    Reconnect { after_ms: u32, close: u16 },
}

struct Lease {
    wire: Zeroizing<String>,
    expires_at: u64,
}

pub struct Socket {
    owner: Id,
    guest: bool,
    lease: Option<Lease>,
    next: u64,
    warned: bool,
    deadline: Option<u64>,
    closed: bool,
    viewing_at: u64,
    viewing_credits: u64,
}

impl Trust {
    pub fn connect(
        &mut self,
        req: &Request<'_>,
        wire: Option<&str>,
        now: u64,
    ) -> Result<Socket, Error> {
        let next = now.checked_add(PERIOD).ok_or(Error::Unavailable)?;
        let lease = match self.gate(req, wire, Action::Realtime, 0, now)? {
            Decision::NotNeeded => None,
            Decision::Paid(paid) => Some(Lease {
                wire: Zeroizing::new(wire.ok_or(Error::Invalid)?.to_owned()),
                expires_at: paid.status().expires_at,
            }),
        };
        Ok(Socket {
            owner: self.owner(req),
            guest: req.session.is_none(),
            lease,
            next,
            warned: false,
            deadline: None,
            closed: false,
            viewing_at: now.saturating_mul(1000),
            viewing_credits: 10_000,
        })
    }
}

impl Socket {
    fn current(&self, trust: &Trust, req: &Request<'_>) -> bool {
        !self.closed && self.guest == req.session.is_none() && self.owner == trust.owner(req)
    }

    fn required(&self, trust: &Trust) -> bool {
        trust.settings.needed(Purpose::General, !self.guest)
            && trust
                .settings
                .rates
                .charge(Action::Realtime, !self.guest)
                .is_some()
    }

    /// Each half-second restores one viewing frame. Excess frames have no strike.
    pub fn viewing(&mut self, millis: u64) -> bool {
        let added = millis.saturating_sub(self.viewing_at).saturating_mul(2);
        self.viewing_at = self.viewing_at.max(millis);
        self.viewing_credits = self.viewing_credits.saturating_add(added).min(10_000);
        if self.closed || self.viewing_credits < 1000 {
            return false;
        }
        self.viewing_credits -= 1000;
        true
    }

    fn due(&self, now: u64) -> u32 {
        if now < self.next {
            0
        } else {
            u32::try_from(1 + (now - self.next) / PERIOD).unwrap_or(u32::MAX)
        }
    }

    fn advance(&mut self, periods: u32) {
        self.next = self.next.saturating_add(u64::from(periods) * PERIOD);
    }

    /// A replacement must belong to the socket owner. Replaying a token never
    /// defers rent or the reconnect deadline.
    pub fn renew(&mut self, trust: &mut Trust, req: &Request<'_>, wire: &str, now: u64) -> bool {
        if !self.current(trust, req)
            || !self.required(trust)
            || self.deadline.is_some_and(|until| now >= until)
            || self.lease.as_ref().is_some_and(|l| l.wire.as_str() == wire)
            || trust.advance(now).is_err()
        {
            return false;
        }
        let due = self.due(now);
        let Some((candidate, id)) = trust.authenticate(req, wire, Purpose::General, None, now)
        else {
            return false;
        };
        if candidate.exp <= now || trust.meter.remaining(&id, candidate.bud, now) <= due {
            return false;
        }
        if trust
            .meter
            .charge(id, candidate.bud, candidate.exp, Cost::Units(due), now)
            .is_err()
        {
            return false;
        }
        self.advance(due);
        self.lease = Some(Lease {
            wire: Zeroizing::new(wire.to_owned()),
            expires_at: candidate.exp,
        });
        self.warned = false;
        self.deadline = None;
        true
    }

    /// Run after the socket parser's ordinary subscription list bound.
    pub fn subscribe(
        &mut self,
        trust: &mut Trust,
        req: &Request<'_>,
        servers: usize,
        now: u64,
    ) -> bool {
        if !self.current(trust, req) || self.deadline.is_some_and(|until| now >= until) {
            return false;
        }
        if !self.guest || !self.required(trust) || servers == 0 {
            return true;
        }
        let Ok(units) = u32::try_from(servers) else {
            return false;
        };
        self.charge(trust, req, units, now).is_ok()
    }

    fn charge(
        &mut self,
        trust: &mut Trust,
        req: &Request<'_>,
        units: u32,
        now: u64,
    ) -> Result<Payment, Error> {
        trust.advance(now)?;
        let lease = self
            .lease
            .as_ref()
            .filter(|l| l.expires_at > now)
            .ok_or(Error::Exhausted)?;
        let due = self.due(now);
        let cost = Cost::Units(due.checked_add(units).ok_or(Error::Exhausted)?);
        let payment = trust.pay(req, &lease.wire, Action::Realtime, cost, 0, now)?;
        self.advance(due);
        Ok(payment)
    }

    fn close(&mut self) -> Advice {
        self.closed = true;
        self.lease = None;
        let mut jitter = [0; 4];
        let _ = getrandom::fill(&mut jitter);
        Advice::Reconnect {
            after_ms: u32::from_le_bytes(jitter) % 30_001,
            close: 4029,
        }
    }

    /// One timer tick can settle multiple periods after a delayed wakeup.
    pub fn tick(&mut self, trust: &mut Trust, req: &Request<'_>, now: u64) -> Advice {
        if self.closed {
            return Advice::None;
        }
        if !self.current(trust, req) {
            return self.close();
        }
        if !self.required(trust) {
            self.warned = false;
            self.deadline = None;
            self.lease = None;
            self.next = now.saturating_add(PERIOD);
            return Advice::None;
        }
        let paid = self.charge(trust, req, 0, now);
        let exhausted = !paid.as_ref().is_ok_and(|p| p.status().remaining > 0);
        if exhausted {
            let since = self.lease.as_ref().map_or(now, |l| l.expires_at.min(now));
            let deadline = *self.deadline.get_or_insert(since.saturating_add(GRACE));
            if now >= deadline {
                return self.close();
            }
        }
        if !self.warned && (exhausted || paid.is_ok_and(|p| p.renew())) {
            self.warned = true;
            return Advice::TrustLow;
        }
        Advice::None
    }
}
