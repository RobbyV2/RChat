use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use sha2::{Digest, Sha256};

use super::pool::{Db, pool_key};
use crate::crypt::ring::Ring;
use crate::crypt::secrets::{PEPPER, secret_setting};

pub(super) static PEPPERS: LazyLock<Mutex<HashMap<String, Vec<u8>>>> =
    LazyLock::new(Default::default);
pub(super) static RINGS: LazyLock<Mutex<HashMap<String, Arc<Ring>>>> =
    LazyLock::new(Default::default);

/// The pepper of server password lookups: `PASSWORD_PEPPER` when it is set, else the value
/// stored in the database at first start.
pub async fn pepper(db: &Db) -> sqlx::Result<Vec<u8>> {
    pepper_with(db, None).await
}

#[cfg(test)]
pub(crate) fn forget_pepper(db: &Db) {
    PEPPERS.lock().expect("pepper cache").remove(&pool_key(db));
}

/// `pepper`, taking `configured` (`PASSWORD_PEPPER`) over the stored value when it is not
/// cached yet.
pub(super) async fn pepper_with(db: &Db, configured: Option<&str>) -> sqlx::Result<Vec<u8>> {
    let key = pool_key(db);
    if let Some(pepper) = PEPPERS.lock().ok().and_then(|m| m.get(&key).cloned()) {
        return Ok(pepper);
    }
    let pepper = match configured {
        Some(value) => value.as_bytes().to_vec(),
        None => secret_setting(db, PEPPER)
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
            .as_bytes()
            .to_vec(),
    };
    if let Ok(mut peppers) = PEPPERS.lock() {
        peppers.insert(key, pepper.clone());
    }
    Ok(pepper)
}

/// Stored form of a bearer secret (session token or guest grant): `h:` and the hex SHA-256.
/// The database never holds the secret itself.
pub fn secret_key(raw: &str) -> String {
    format!("h:{}", hex::encode(Sha256::digest(raw.as_bytes())))
}
