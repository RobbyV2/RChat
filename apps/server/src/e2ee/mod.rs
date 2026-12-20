//! The instance's side of end-to-end encryption: its site switches and the delivery service's
//! keys.

use crate::api::SettingsExt as _;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::ds::DsSigner;
use sqlx::AnyConnection;
use zeroize::Zeroizing;

use crate::api::access::not_found;
use crate::api::features::Feature;
use crate::api::{ApiError, PublicSettings, Settings};
use crate::crypt::secrets::{self, OnUse};
use crate::db::{Db, pool_key};

pub(crate) mod application;
pub mod calls;
pub mod committer;
pub mod compliance;
pub mod content;
pub mod driver;
pub mod frank;
pub mod holds;
pub mod keypackages;
pub mod log;
pub mod policy;
pub mod sessions;
pub mod store;
pub mod trees;

/// The settings key the compliance service writes its public key to when it starts.
const COMPLIANCE_KEY: &str = "e2ee_compliance_key";

/// The delivery service's keys: the signature key it signs proposals with (the groups'
/// external sender), made from its stored seed, and the secret it binds commits with.
pub struct DsKeys {
    pub signer: DsSigner,
    pub commit_secret: [u8; 32],
}

static DS_PUBLIC: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// The delivery service's keys, made the first time they are needed. Copies of the server
/// that make them at once end with the same keys. They never change; one that cannot be
/// opened is an error, never a new key.
pub async fn ds_keys(db: &Db) -> Result<DsKeys, ApiError> {
    let ds = bytes(&secrets::made_once(db, OnUse::E2eeDsKey).await?)?;
    let commit = bytes(&secrets::made_once(db, OnUse::E2eeCommitSecret).await?)?;
    let signer = DsSigner::from_secret(&ds);
    remember(db, &signer);
    Ok(DsKeys {
        signer,
        commit_secret: *commit,
    })
}

/// The delivery service's public key as base64url without padding, once the keys exist.
/// Never makes them.
pub async fn ds_public(db: &Db) -> Option<String> {
    let key = pool_key(db);
    if let Some(public) = DS_PUBLIC.lock().ok().and_then(|m| m.get(&key).cloned()) {
        return Some(public);
    }
    let stored = match secrets::made(db, OnUse::E2eeDsKey).await {
        Ok(stored) => stored?,
        Err(e) => {
            tracing::error!("the encryption delivery key could not be read: {e:#}");
            return None;
        }
    };
    match bytes(&stored) {
        Ok(ds) => Some(remember(db, &DsSigner::from_secret(&ds))),
        Err(e) => {
            tracing::error!("the encryption delivery key could not be read: {e:#}");
            None
        }
    }
}

fn remember(db: &Db, signer: &DsSigner) -> String {
    let public = URL_SAFE_NO_PAD.encode(signer.public());
    if let Ok(mut known) = DS_PUBLIC.lock() {
        known.insert(pool_key(db), public.clone());
    }
    public
}

fn bytes(stored: &str) -> anyhow::Result<Zeroizing<[u8; 32]>> {
    let raw = Zeroizing::new(URL_SAFE_NO_PAD.decode(stored.trim())?);
    let mut out = Zeroizing::new([0u8; 32]);
    match raw.len() == out.len() {
        true => out.copy_from_slice(&raw),
        false => anyhow::bail!("a stored encryption key is not 32 bytes"),
    }
    Ok(out)
}

/// Makes the delivery service's keys at a start that finds the switch `e2ee` on, as the
/// server config may have turned it on.
pub async fn started(db: &Db) {
    if on(db).await
        && let Err(e) = ds_keys(db).await
    {
        tracing::error!("the encryption delivery keys could not be made: {e}");
    }
}

/// Whether the site switch `e2ee` is on, as last read.
pub async fn on(db: &Db) -> bool {
    Settings::cached(db).await.e2ee
}

/// The gate's uniform 404 while the site switch `e2ee` is off.
pub async fn require_on(db: &Db) -> Result<(), ApiError> {
    match on(db).await {
        true => Ok(()),
        false => Err(not_found()),
    }
}

/// The compliance service's public key, while it is registered.
pub fn compliance_key(settings: &PublicSettings) -> Option<&str> {
    settings.e2ee_compliance_key.as_deref()
}

/// The compliance service's public key as stored, or `None` while none is registered.
pub(crate) async fn stored_compliance_key(
    conn: &mut AnyConnection,
) -> sqlx::Result<Option<String>> {
    let value: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = $1")
        .bind(COMPLIANCE_KEY)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(value.filter(|v| !v.trim().is_empty()))
}

/// `stored_compliance_key` on a connection of `db`; `None` when it cannot be read.
pub(crate) async fn read_compliance_key(db: &Db) -> Option<String> {
    let read = async {
        let mut conn = db.acquire().await?;
        stored_compliance_key(&mut conn).await
    };
    match read.await {
        Ok(key) => key,
        Err(e) => {
            tracing::warn!("the compliance key could not be read: {e}");
            None
        }
    }
}

/// The instance audit action of a change of the site switch `key` to `on`, for the two
/// encryption switches.
pub(crate) fn switch_action(key: &str, on: bool) -> Option<&'static str> {
    let feature = [Feature::E2ee, Feature::E2eeCompliance]
        .into_iter()
        .find(|f| f.key() == key)?;
    match (feature, on) {
        (Feature::E2ee, true) => Some("e2ee_switch_on"),
        (Feature::E2ee, false) => Some("e2ee_switch_off"),
        (Feature::E2eeCompliance, true) => Some("e2ee_compliance_on"),
        (Feature::E2eeCompliance, false) => Some("e2ee_compliance_off"),
        _ => None,
    }
}

/// What turning the encryption switches to `e2ee` and `compliance` needs first, before the
/// settings change: the delivery service's keys for `e2ee`, and a registered compliance
/// service for `compliance`.
pub(crate) async fn before_switch(
    db: &Db,
    e2ee: Option<bool>,
    compliance: Option<bool>,
) -> Result<(), ApiError> {
    let registered = match compliance {
        Some(true) => stored_compliance_key(&mut *db.acquire().await?)
            .await?
            .is_some(),
        Some(false) | None => true,
    };
    if !registered {
        return Err(ApiError::service(
            "The compliance service is not running",
            &rchat_settings::items::E2EE_COMPLIANCE,
        ));
    }
    if e2ee == Some(true) {
        ds_keys(db).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
