use super::{DAY, Error, Purpose, Request, Session};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terms {
    pub life: u64,
    pub budget: u32,
}

impl Terms {
    fn valid(self, purpose: Purpose, account: bool) -> bool {
        let (life, cost) = match (purpose, account) {
            (Purpose::General, true) => (300..=7 * DAY, 10..=10_000_000),
            (Purpose::General, false) => (300..=DAY, 10..=1_000_000),
            (Purpose::Signin, _) => (60..=3600, 1..=1000),
            (Purpose::Page, _) => return false,
        };
        life.contains(&self.life) && cost.contains(&self.budget)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Both,
    Accounts,
    Guests,
    Nobody,
}

impl Who {
    pub const WORDS: [&str; 4] = ["both", "guests", "accounts", "none"];

    pub fn parse(word: &str) -> Option<Who> {
        match word {
            "both" => Some(Who::Both),
            "guests" => Some(Who::Guests),
            "accounts" => Some(Who::Accounts),
            "none" => Some(Who::Nobody),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Who::Both => "both",
            Who::Guests => "guests",
            Who::Accounts => "accounts",
            Who::Nobody => "none",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub who: Who,
    pub signin: bool,
    pub pages: bool,
    pub page_days: u32,
    pub page_bind_address: bool,
    pub work_general: u64,
    pub work_signin: u64,
    pub work_max: u64,
    pub ceiling: u64,
    pub k: u32,
    pub slow_rate: u64,
    pub load_high: u32,
    pub guest: Terms,
    pub account: Terms,
    pub attempts: Terms,
    pub meter_limit: usize,
    pub rates: super::Rates,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            who: Who::Both,
            signin: true,
            pages: false,
            page_days: 7,
            page_bind_address: false,
            work_general: 1 << 20,
            work_signin: 1 << 22,
            work_max: 1 << 25,
            ceiling: 1 << 30,
            k: 16,
            slow_rate: 500_000,
            load_high: 512,
            guest: Terms {
                life: 3600,
                budget: 3000,
            },
            account: Terms {
                life: 43_200,
                budget: 30_000,
            },
            attempts: Terms {
                life: 900,
                budget: 10,
            },
            meter_limit: 200_000,
            rates: super::Rates::default(),
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<(), Error> {
        if !(1..=30).contains(&self.page_days)
            || !(1..=crate::K_MAX).contains(&self.k)
            || !(4096..=1 << 40).contains(&self.ceiling)
            || !(4096..=self.ceiling).contains(&self.work_max)
            || !(1024..=self.work_max).contains(&self.work_general)
            || !(1024..=self.work_max).contains(&self.work_signin)
            || !(10_000..=100_000_000).contains(&self.slow_rate)
            || !(16..=1_000_000).contains(&self.load_high)
            || !(1000..=10_000_000).contains(&self.meter_limit)
            || !self.rates.valid()
            || !self.guest.valid(Purpose::General, false)
            || !self.account.valid(Purpose::General, true)
            || !self.attempts.valid(Purpose::Signin, false)
        {
            return Err(Error::Settings);
        }
        Ok(())
    }

    pub(super) fn terms(self, purpose: Purpose, account: bool) -> Option<Terms> {
        match (purpose, account) {
            (Purpose::General, true) => Some(self.account),
            (Purpose::General, false) => Some(self.guest),
            (Purpose::Signin, _) => Some(self.attempts),
            (Purpose::Page, _) => None,
        }
    }

    pub(super) fn needed(self, purpose: Purpose, account: bool) -> bool {
        self.enabled
            && match purpose {
                Purpose::Signin => self.signin,
                Purpose::Page => self.pages,
                Purpose::General => match self.who {
                    Who::Both => true,
                    Who::Nobody => false,
                    Who::Accounts => account,
                    Who::Guests => !account,
                },
            }
    }
}

/// Server observations only. Count failed sign-ins against the requested username.
/// Limiter and trust-gate refusals do not contribute.
#[derive(Default, Clone, Copy)]
pub struct Signals {
    pub failed_group_user: u32,
    pub failed_wide_user: u32,
    pub other_failures: u32,
    pub suspect: bool,
    pub policy_weight: i32,
    pub in_flight: u32,
}

impl Signals {
    pub(super) fn score(
        self,
        purpose: Purpose,
        named: bool,
        request: &Request<'_>,
        discounted: bool,
        now: u64,
    ) -> u32 {
        let account = request.session.filter(|_| purpose == Purpose::General);
        let mut points: i64 = match account {
            None => 8,
            Some(Session { created, sso, .. }) => {
                let age = now.saturating_sub(created);
                let recent = if age < DAY {
                    8
                } else if age < 7 * DAY {
                    4
                } else {
                    0
                };
                recent - if sso { 4 } else { 0 }
            }
        };
        if purpose == Purpose::Signin && named {
            points += i64::from(self.failed_group_user.min(8)) * 2;
            points += i64::from(self.failed_wide_user.min(8));
        }
        points += i64::from(self.other_failures.min(4)) * 2;
        points += if self.suspect { 8 } else { 0 };
        points -= if discounted { 4 } else { 0 };
        points += i64::from(self.policy_weight);
        points.max(0) as u32
    }
}
