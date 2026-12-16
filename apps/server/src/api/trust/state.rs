//! This copy's trust service: the keys every copy shares, and what this copy counts in memory.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use rchat_pow::service::{Reload, Trust};

use super::keys;
use super::settings::PowSettings;
use crate::api::ApiError;
use crate::state::AppState;

#[derive(Default)]
struct Inner {
    trust: Option<Trust>,
    reload: Reload,
}

#[derive(Default)]
pub struct TrustState {
    inner: Mutex<Inner>,
    /// Copies share their token counts through Redis.
    sharing: AtomicBool,
    pub(super) link: super::meter::Link,
    pub(super) score: super::score::Score,
    pub(super) stats: super::stats::Stats,
    policy: Mutex<Option<std::sync::Arc<super::policy::Loaded>>>,
    /// How often sockets settle their rent. Tests make it short.
    rent_every: Mutex<Option<std::time::Duration>>,
}

/// A key as the site admin sees it: never the key itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyShown {
    pub kid: String,
    pub created_at: u64,
    pub sealing: bool,
}

fn try_again() -> ApiError {
    ApiError::unavailable("Try again soon", None)
}

impl TrustState {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `act` on the service at the clock's time, under the settings as last read and the
    /// stored keys. The keys are read again every 60 seconds, and at most every 5 seconds when
    /// one of `sealed`, the strings the request carries, names a key this copy doesn't hold.
    pub async fn run<T>(
        &self,
        state: &AppState,
        sealed: &[&str],
        act: impl FnOnce(&mut Trust, u64) -> T,
    ) -> Result<T, ApiError> {
        let now = u64::try_from(state.clock.unix()).unwrap_or(0);
        let settings = PowSettings::cached(&state.db, &state.limits).await;
        let due = {
            let mut inner = self.lock();
            let Inner { trust, reload } = &mut *inner;
            let unknown = trust
                .as_ref()
                .is_some_and(|trust| sealed.iter().any(|s| trust.unknown_key(s)));
            reload.due(now, unknown) || trust.is_none()
        };
        let loaded = match due {
            true => Some(keys::load(&state.db, now).await),
            false => None,
        };
        let mut inner = self.lock();
        match (loaded, &mut inner.trust) {
            (Some(Ok(keys)), Some(trust)) => trust.reload(keys),
            (Some(Ok(keys)), None) => {
                let mut trust = Trust::new(settings.core, keys).map_err(|_| try_again())?;
                trust.share_meter(self.sharing.load(Ordering::Relaxed));
                inner.trust = Some(trust);
            }
            (Some(Err(e)), _) => tracing::warn!("the trust keys could not be read: {e}"),
            (None, _) => {}
        }
        let trust = inner.trust.as_mut().ok_or_else(try_again)?;
        let now = u64::try_from(state.clock.unix()).unwrap_or(0);
        if *trust.settings() != settings.core && trust.configure(settings.core).is_err() {
            tracing::warn!("the proof-of-work settings could not be applied");
        }
        Ok(act(trust, now))
    }

    /// Runs `act` on the service as it is, without reading keys or settings. Before the first
    /// request made the service, it answers the default.
    pub(super) fn with<T: Default>(&self, act: impl FnOnce(&mut Trust) -> T) -> T {
        self.lock().trust.as_mut().map(act).unwrap_or_default()
    }

    /// The policy this copy judges by: the file read at start, or the built-in one.
    pub fn policy(&self) -> std::sync::Arc<super::policy::Loaded> {
        let mut held = self.policy.lock().unwrap_or_else(|e| e.into_inner());
        held.get_or_insert_with(|| std::sync::Arc::new(super::policy::Loaded::builtin()))
            .clone()
    }

    pub fn set_policy(&self, loaded: std::sync::Arc<super::policy::Loaded>) {
        *self.policy.lock().unwrap_or_else(|e| e.into_inner()) = Some(loaded);
    }

    /// Reads the stored keys again on the next use, after this copy changed them.
    pub fn reload_now(&self) {
        self.lock().reload = Reload::default();
    }

    /// How often sockets settle their rent: every minute.
    pub fn rent_every(&self) -> std::time::Duration {
        self.rent_every
            .lock()
            .ok()
            .and_then(|every| *every)
            .unwrap_or(std::time::Duration::from_secs(60))
    }

    #[cfg(test)]
    pub fn set_rent_every(&self, every: std::time::Duration) {
        if let Ok(mut held) = self.rent_every.lock() {
            *held = Some(every);
        }
    }

    /// Whether this copy shares its token counts with the others.
    pub(super) fn share(&self, on: bool) {
        self.sharing.store(on, Ordering::Relaxed);
        self.with(|trust| trust.share_meter(on));
    }

    /// The keys this copy holds, as of the clock's time.
    pub async fn keys(&self, state: &AppState) -> Result<Vec<KeyShown>, ApiError> {
        self.run(state, &[], |trust, now| {
            trust
                .keys()
                .metadata(now)
                .map(|(kid, created_at, sealing)| KeyShown {
                    kid: kid.to_string(),
                    created_at,
                    sealing,
                })
                .collect()
        })
        .await
    }
}

#[cfg(test)]
mod tests;
