use std::collections::HashMap;

use crate::limits::{key_fetch, lookup_new_hosts};

fn recent(now: i64, at: i64, span: i64) -> bool {
    now.saturating_sub(at) < span
}

#[derive(Clone, Default)]
struct Window(Vec<i64>);

impl Window {
    fn count(&mut self, now: i64, span: i64) -> usize {
        self.0.retain(|t| recent(now, *t, span));
        self.0.len()
    }

    fn add(&mut self, now: i64) -> usize {
        self.0.push(now);
        self.0.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fetch {
    Ok,
    Busy,
    StampNeeded,
}

#[derive(Clone, Copy)]
pub struct FetchLimits {
    pub per_minute: usize,
    pub per_network_minute: usize,
    pub stamp_at: usize,
}

impl Default for FetchLimits {
    fn default() -> Self {
        Self {
            per_minute: key_fetch::PER_MINUTE,
            per_network_minute: key_fetch::PER_NETWORK_MINUTE,
            stamp_at: key_fetch::PRESSURE_AT,
        }
    }
}

#[derive(Clone, Default)]
pub struct KeyFetchGuard {
    global: Window,
    nets: HashMap<String, Window>,
    capped_at: HashMap<String, i64>,
    last_hello: HashMap<String, i64>,
    swept: Option<i64>,
}

impl KeyFetchGuard {
    pub fn may_fetch(
        &mut self,
        network: &str,
        iss: &str,
        hello: bool,
        stamped: bool,
        known: bool,
        now: i64,
    ) -> Fetch {
        if !hello {
            return Fetch::Busy;
        }
        self.hello(network, iss, stamped, known, now, FetchLimits::default())
    }

    pub fn hello(
        &mut self,
        network: &str,
        iss: &str,
        stamped: bool,
        known: bool,
        now: i64,
        limits: FetchLimits,
    ) -> Fetch {
        if self.swept.is_none_or(|at| !recent(now, at, 60)) {
            self.sweep(now);
        }
        if self
            .last_hello
            .get(iss)
            .is_some_and(|at| recent(now, *at, key_fetch::HELLO_REFETCH))
        {
            return Fetch::Busy;
        }
        if !known {
            let used = self.global.count(now, 60);
            if used >= limits.per_minute {
                return Fetch::Busy;
            }
            let capped = self
                .capped_at
                .get(network)
                .is_some_and(|at| recent(now, *at, key_fetch::CAPPED_FOR));
            let share = match capped {
                true => key_fetch::CAPPED_NETWORK_MINUTE,
                false => limits.per_network_minute,
            };
            let count = self
                .nets
                .get_mut(network)
                .map_or(0, |net| net.count(now, 60));
            if !stamped {
                if count >= share {
                    return Fetch::Busy;
                }
                if used >= limits.stamp_at {
                    return Fetch::StampNeeded;
                }
            }
            // Only admitted fetches can allocate rows for new network or issuer names.
            self.global.add(now);
            let count = self.nets.entry(network.to_owned()).or_default().add(now);
            if count >= limits.per_network_minute {
                self.capped_at.insert(network.to_owned(), now);
            }
        }
        self.last_hello.insert(iss.to_owned(), now);
        Fetch::Ok
    }

    pub fn sweep(&mut self, now: i64) {
        self.swept = Some(now);
        self.global.count(now, 60);
        self.nets.retain(|_, net| net.count(now, 60) > 0);
        self.capped_at
            .retain(|_, at| recent(now, *at, key_fetch::CAPPED_FOR));
        self.last_hello
            .retain(|_, at| recent(now, *at, key_fetch::HELLO_REFETCH));
    }

    pub fn tracked(&self) -> usize {
        self.nets.len() + self.capped_at.len() + self.last_hello.len()
    }
}

#[derive(Clone, Default)]
pub struct LookupGuard {
    global: Window,
    per_account: HashMap<String, Window>,
    swept: Option<i64>,
}

impl LookupGuard {
    pub fn may_contact(&mut self, _host: &str, account: &str, contacted: bool, now: i64) -> bool {
        if contacted {
            return true;
        }
        if self.swept.is_none_or(|at| !recent(now, at, 60)) {
            self.sweep(now);
        }
        if self.global.count(now, 60) >= lookup_new_hosts::PER_MINUTE {
            return false;
        }
        let mine = self.per_account.entry(account.to_owned()).or_default();
        if mine.count(now, 3600) >= lookup_new_hosts::PER_ACCOUNT_HOUR {
            return false;
        }
        self.global.add(now);
        mine.add(now);
        true
    }

    pub fn sweep(&mut self, now: i64) {
        self.swept = Some(now);
        self.global.count(now, 60);
        self.per_account.retain(|_, mine| mine.count(now, 3600) > 0);
    }

    pub fn tracked(&self) -> usize {
        self.per_account.len()
    }
}
