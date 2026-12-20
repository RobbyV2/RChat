//! The proof-of-work settings: the stored controls and the limits read at start, checked
//! together into one value.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::time::Instant;

use rchat_pow::service::{Rates, Settings as Core, Terms, Who};
use rchat_settings::Number;
use rchat_settings::items as st;

use crate::api::SETTINGS_TTL;
use crate::api::controls::{Control, ControlSeeds};
use crate::db::{Db, pool_key};
use crate::limits::Limits;
use crate::server::client_ip::Cidr;

pub const SIGNIN: &str = st::POW_SIGNIN.key();
pub const CLASSES: &str = st::POW_CLASSES.key();
pub const EXEMPT_RANGES: &str = st::POW_EXEMPT_RANGES.key();
pub const SUSPECT_RANGES: &str = st::POW_SUSPECT_RANGES.key();

const EXEMPT_RANGES_MAX: usize = 256;
const SUSPECT_RANGES_MAX: usize = 4096;

/// The controls the settings are read from.
pub const KEYS: [&str; 21] = [
    st::FEATURE_POW.key(),
    st::POW_WHO.key(),
    SIGNIN,
    st::FEATURE_POW_PAGES.key(),
    CLASSES,
    st::POW_WORK.key(),
    st::POW_WORK_SIGNIN.key(),
    st::POW_WORK_MAX.key(),
    st::POW_K.key(),
    st::POW_GUEST_LIFE_SECS.key(),
    st::POW_GUEST_BUDGET.key(),
    st::POW_ACCOUNT_LIFE_SECS.key(),
    st::POW_ACCOUNT_BUDGET.key(),
    st::POW_SIGNIN_LIFE_SECS.key(),
    st::POW_SIGNIN_ATTEMPTS.key(),
    EXEMPT_RANGES,
    SUSPECT_RANGES,
    st::POW_EXEMPT_ACCOUNT_DAYS.key(),
    st::POW_EXEMPT_SSO.key(),
    st::POW_PAGE_DAYS.key(),
    st::POW_PAGE_BIND_ADDRESS.key(),
];

/// A value the settings refuse: its control and what the control takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong {
    pub key: &'static str,
    pub said: String,
}

impl std::fmt::Display for Wrong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.key, self.said)
    }
}

/// What happens to a stored value that breaks a rule between two values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cross {
    /// It is refused: a value someone is setting.
    Refuse,
    /// It is lowered to what the other value allows: values already stored.
    Lower,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PowSettings {
    pub core: Core,
    pub exempt_ranges: Vec<Cidr>,
    pub suspect_ranges: Vec<Cidr>,
    /// Accounts older than this many days need no token. 0: every account does.
    pub exempt_account_days: u32,
    pub exempt_sso: bool,
    pub exempt_loopback: bool,
    pub key_days: u32,
}

/// The stored form of the class changes `raw`: the JSON as written, once it reads as rates.
pub fn clean_classes(raw: &str) -> Result<String, String> {
    Rates::default().merged(raw).map(|_| raw.trim().to_string())
}

/// The stored form of the address list `raw` of the control `key`: its addresses and CIDR
/// ranges, comma separated.
pub fn clean_ranges(key: &str, raw: &str) -> Result<String, String> {
    let most = match key == EXEMPT_RANGES {
        true => EXEMPT_RANGES_MAX,
        false => SUSPECT_RANGES_MAX,
    };
    let entries: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect();
    match entries.len() <= most && entries.iter().all(|e| Cidr::parse(e).is_some()) {
        true => Ok(entries.join(",")),
        false => Err(format!("expected up to {most} addresses or CIDR ranges")),
    }
}

fn ranges(key: &'static str, stored: &str) -> Result<Vec<Cidr>, Wrong> {
    let said = |said| Wrong { key, said };
    Ok(clean_ranges(key, stored)
        .map_err(said)?
        .split(',')
        .filter_map(Cidr::parse)
        .collect())
}

impl PowSettings {
    /// The settings of the stored values `stored` gives by control key, under the limits read
    /// at start. A control `stored` has nothing for takes its default.
    pub fn read(
        stored: &dyn Fn(&str) -> Option<String>,
        limits: &Limits,
        cross: Cross,
    ) -> Result<PowSettings, Wrong> {
        let text = |key: &str| {
            stored(key).unwrap_or_else(|| {
                Control::find(key).map_or(String::new(), |c| c.default.to_string())
            })
        };
        let on = |key: &str| text(key) == "1";
        fn bounds<T>(item: &Number<T>) -> (&'static str, u64, u64) {
            (
                item.key(),
                u64::try_from(item.min()).unwrap_or(0),
                u64::try_from(item.max()).unwrap_or(0),
            )
        }
        let under = |(key, least, most): (&'static str, u64, u64), other: u64| {
            let top = most.min(other);
            let read = text(key)
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|n| (least..=most).contains(n));
            let read = match cross {
                Cross::Refuse => read,
                Cross::Lower => read.map(|n| n.min(top)),
            };
            read.filter(|n| *n <= top).ok_or_else(|| Wrong {
                key,
                said: format!("expected {least} to {top}"),
            })
        };
        let number = |range| under(range, u64::MAX);
        let small = |range| number(range).map(|n| u32::try_from(n).unwrap_or(u32::MAX));
        let ceiling = limits.pow_max_work_ceiling;
        let work_max = under(bounds(&st::POW_WORK_MAX), ceiling)?;
        let who_key = st::POW_WHO.key();
        let core = Core {
            enabled: on(st::FEATURE_POW.key()),
            who: Who::parse(&text(who_key)).ok_or_else(|| Wrong {
                key: who_key,
                said: "expected both, guests, accounts or none".to_string(),
            })?,
            signin: on(SIGNIN),
            pages: on(st::FEATURE_POW_PAGES.key()),
            page_days: small(bounds(&st::POW_PAGE_DAYS))?,
            page_bind_address: on(st::POW_PAGE_BIND_ADDRESS.key()),
            work_general: under(bounds(&st::POW_WORK), work_max)?,
            work_signin: under(bounds(&st::POW_WORK_SIGNIN), work_max)?,
            work_max,
            ceiling,
            k: small(bounds(&st::POW_K))?,
            slow_rate: limits.pow_slow_rate,
            load_high: limits.pow_load_high,
            guest: Terms {
                life: number(bounds(&st::POW_GUEST_LIFE_SECS))?,
                budget: small(bounds(&st::POW_GUEST_BUDGET))?,
            },
            account: Terms {
                life: number(bounds(&st::POW_ACCOUNT_LIFE_SECS))?,
                budget: small(bounds(&st::POW_ACCOUNT_BUDGET))?,
            },
            attempts: Terms {
                life: number(bounds(&st::POW_SIGNIN_LIFE_SECS))?,
                budget: small(bounds(&st::POW_SIGNIN_ATTEMPTS))?,
            },
            meter_limit: limits.pow_meter_max_tokens,
            rates: Rates::default()
                .merged(&text(CLASSES))
                .map_err(|said| Wrong { key: CLASSES, said })?,
        };
        core.validate().map_err(|_| Wrong {
            key: st::FEATURE_POW.key(),
            said: "expected values within their ranges".to_string(),
        })?;
        Ok(PowSettings {
            core,
            exempt_ranges: ranges(EXEMPT_RANGES, &text(EXEMPT_RANGES))?,
            suspect_ranges: ranges(SUSPECT_RANGES, &text(SUSPECT_RANGES))?,
            exempt_account_days: small(bounds(&st::POW_EXEMPT_ACCOUNT_DAYS))?,
            exempt_sso: on(st::POW_EXEMPT_SSO.key()),
            exempt_loopback: limits.pow_exempt_loopback,
            key_days: limits.pow_key_days,
        })
    }

    /// The settings when nothing is stored.
    pub fn defaults(limits: &Limits) -> PowSettings {
        PowSettings::read(&|_| None, limits, Cross::Lower).unwrap_or_else(|wrong| {
            unreachable!("the registry's defaults are proof-of-work settings: {wrong}")
        })
    }

    /// Reads the stored settings. Values that can't be read keep the last settings read, or the
    /// defaults before any were.
    pub async fn load(db: &Db, limits: &Limits) -> Arc<PowSettings> {
        let read = match crate::db::instance::settings_among(db, &KEYS).await {
            Ok(rows) => PowSettings::read(&|key| rows.get(key).cloned(), limits, Cross::Lower)
                .map_err(|wrong| wrong.to_string()),
            Err(e) => Err(e.to_string()),
        };
        let settings = match read {
            Ok(settings) => Arc::new(settings),
            Err(e) => {
                tracing::warn!(
                    "proof-of-work settings could not be read, using the last known values: {e}"
                );
                CACHE
                    .lock()
                    .ok()
                    .and_then(|cache| cache.get(&pool_key(db)).map(|(_, s)| s.clone()))
                    .unwrap_or_else(|| Arc::new(PowSettings::defaults(limits)))
            }
        };
        if let Ok(mut cache) = CACHE.lock() {
            cache.insert(pool_key(db), (Instant::now(), settings.clone()));
        }
        settings
    }

    fn recent(db: &Db) -> Option<Arc<PowSettings>> {
        CACHE.lock().ok().and_then(|cache| {
            cache
                .get(&pool_key(db))
                .filter(|(at, _)| at.elapsed() < SETTINGS_TTL)
                .map(|(_, settings)| settings.clone())
        })
    }

    /// Read on the joining transaction itself when the cache is cold. A SQLite
    /// writer may be the only connection available to this pool.
    pub(crate) async fn for_join(
        db: &Db,
        conn: &mut sqlx::AnyConnection,
    ) -> sqlx::Result<Arc<PowSettings>> {
        if let Some(recent) = Self::recent(db) {
            return Ok(recent);
        }
        let rows = crate::db::instance::settings_among(conn, &KEYS).await?;
        let limits = crate::db::opened_limits(db);
        let settings = PowSettings::read(&|key| rows.get(key).cloned(), &limits, Cross::Lower)
            .map_err(|wrong| sqlx::Error::Protocol(wrong.to_string()))?;
        Ok(Arc::new(settings))
    }

    /// The settings as last read, at most 5 seconds old.
    pub async fn cached(db: &Db, limits: &Limits) -> Arc<PowSettings> {
        match Self::recent(db) {
            Some(settings) => settings,
            None => PowSettings::load(db, limits).await,
        }
    }

    pub fn forget(db: &Db) {
        if let Ok(mut cache) = CACHE.lock() {
            cache.remove(&pool_key(db));
        }
    }
}

/// Refuses a server config whose proof-of-work values break a rule between them, naming the
/// variable.
pub fn check_start(seeds: &ControlSeeds, limits: &Limits) -> anyhow::Result<()> {
    PowSettings::read(
        &|key| seeds.value(key).map(str::to_string),
        limits,
        Cross::Refuse,
    )
    .map(|_| ())
    .map_err(|Wrong { key, said }| {
        let env = Control::find(key).map_or(key, |c| c.env);
        anyhow::anyhow!("{env}: {said}")
    })
}

type Cached = (Instant, Arc<PowSettings>);

static CACHE: LazyLock<Mutex<HashMap<String, Cached>>> = LazyLock::new(Default::default);

#[cfg(test)]
mod tests;
