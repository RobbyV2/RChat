//! This copy's trust service: the keys every copy shares, and what this copy counts in memory.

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
                inner.trust = Some(Trust::new(settings.core, keys).map_err(|_| try_again())?);
            }
            (Some(Err(e)), _) => tracing::warn!("the trust keys could not be read: {e}"),
            (None, _) => {}
        }
        let trust = inner.trust.as_mut().ok_or_else(try_again)?;
        if *trust.settings() != settings.core && trust.configure(settings.core).is_err() {
            tracing::warn!("the proof-of-work settings could not be applied");
        }
        Ok(act(trust, now))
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
