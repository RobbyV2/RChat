//! Actor keys are local to a single account incarnation. A handle that is
//! registered again gets a fresh key, even if its old row is still present.
use super::*;
use crate::crypt::secrets::{self, Sealer};
use crate::single_flight::SingleFlight;
use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der, PublicKeyX509Der},
    rsa::{KeySize, PublicKey},
    signature::KeyPair,
};
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

const TABLE: &str = "ap_keys";
const COLUMN: &str = "secret";
const BEGIN: &str = "-----BEGIN PUBLIC KEY-----";
const END: &str = "-----END PUBLIC KEY-----";

fn binding(username: &str, uid: i64) -> String {
    format!("{uid}:{username}")
}

pub(super) fn pem(key: &PublicKey) -> Result<String, ApiError> {
    let der: PublicKeyX509Der = key.as_der().map_err(ApiError::internal)?;
    let encoded = STANDARD.encode(der.as_ref());
    let mut text = format!("{BEGIN}\n");
    for line in encoded.as_bytes().chunks(64) {
        text.push_str(std::str::from_utf8(line).map_err(ApiError::internal)?);
        text.push('\n');
    }
    text.push_str(END);
    text.push('\n');
    Ok(text)
}

/// Accept one SPKI or PKCS#1 public key. Check the DER round trip against
/// the label, including that there is no trailing data.
pub(super) fn parse(text: &str) -> Result<PublicKey, ApiError> {
    if text.len() > 4096 || !text.is_ascii() {
        return Err(invalid());
    }
    let mut lines = text.trim().lines();
    let spki = match (lines.next(), lines.next_back()) {
        (Some(BEGIN), Some(END)) => true,
        (Some("-----BEGIN RSA PUBLIC KEY-----"), Some("-----END RSA PUBLIC KEY-----")) => false,
        _ => return Err(invalid()),
    };
    let packed = lines.map(str::trim).collect::<String>();
    let der = STANDARD.decode(packed).map_err(|_| invalid())?;
    let key = PublicKey::from_der(&der).map_err(|_| invalid())?;
    // Match the verifier's bit range even when the modulus is not byte aligned.
    let bits = key.modulus_len() * 8 - key.modulus().first_byte().leading_zeros() as usize;
    if !(2048..=8192).contains(&bits) {
        return Err(invalid());
    }
    let exact = if spki {
        let encoded: PublicKeyX509Der = key.as_der().map_err(|_| invalid())?;
        encoded.as_ref() == der.as_slice()
    } else {
        key.as_ref() == der.as_slice()
    };
    exact.then_some(key).ok_or_else(invalid)
}

fn generate() -> Result<(String, Zeroizing<String>), ApiError> {
    let pair = RsaKeyPair::generate(KeySize::Rsa2048).map_err(ApiError::internal)?;
    let private: Pkcs8V1Der = pair.as_der().map_err(ApiError::internal)?;
    Ok((
        pem(pair.public_key())?,
        Zeroizing::new(STANDARD.encode(private.as_ref())),
    ))
}

async fn stored(db: &Db, username: &str, uid: i64) -> Result<Option<String>, ApiError> {
    sqlx::query_scalar(
        "SELECT k.public_key FROM users u LEFT JOIN ap_keys k ON u.username=k.username AND u.uid=k.uid
         WHERE u.username=$1 AND u.uid=$2 AND u.suspended_at IS NULL AND u.password_hash<>'!purging'",
    )
    .bind(username)
    .bind(uid)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)
}

/// A public profile fetch need never open a stored secret. Bound first-use
/// generation and recheck after queuing. No database handle is held while
/// generating the key. Other processes can race this insert, so read back
/// the winner instead of using our candidate directly.
pub(super) async fn obtain(db: &Db, username: &str, uid: i64) -> Result<String, ApiError> {
    if let Some(public) = stored(db, username, uid).await? {
        return Ok(public);
    }
    static ACTORS: SingleFlight = SingleFlight::new();
    static GENERATING: Semaphore = Semaphore::const_new(2);
    let _actor = ACTORS.enter(&format!("{}\n{uid}", db::pool_key(db))).await;
    let permit = GENERATING.acquire().await.map_err(ApiError::internal)?;
    if let Some(public) = stored(db, username, uid).await? {
        return Ok(public);
    }
    let sealer = Sealer::of(db).await?;
    if !sealer.seals() {
        return Err(ApiError::internal("ActivityPub requires sealed actor keys"));
    }
    let (public, private) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        generate()
    })
    .await
    .map_err(ApiError::internal)??;
    let sealed = sealer
        .seal(TABLE, COLUMN, &binding(username, uid), &private)
        .ok_or_else(|| ApiError::internal("Could not seal ActivityPub key"))?;
    drop(private);
    sqlx::query(
        "INSERT INTO ap_keys(username,uid,public_key,secret,created_at)
         SELECT username,uid,$3,$4,$5 FROM users
         WHERE username=$1 AND uid=$2 AND suspended_at IS NULL AND password_hash<>'!purging'
         ON CONFLICT(username) DO UPDATE SET uid=excluded.uid, public_key=excluded.public_key,
             secret=excluded.secret, created_at=excluded.created_at
         WHERE ap_keys.uid<>excluded.uid",
    )
    .bind(username)
    .bind(uid)
    .bind(public)
    .bind(sealed)
    .bind(db::now())
    .execute(db)
    .await?;
    stored(db, username, uid).await?.ok_or_else(not_found)
}

/// The withdrawal path may use a key that already exists, never create one.
pub(super) async fn existing(db: &Db, username: &str, uid: i64) -> Result<RsaKeyPair, ApiError> {
    let (public, record): (String, Vec<u8>) = sqlx::query_as(
        "SELECT k.public_key,k.secret FROM ap_keys k JOIN users u ON u.username=k.username AND u.uid=k.uid
         WHERE k.username=$1 AND k.uid=$2 AND u.suspended_at IS NULL AND u.password_hash<>'!purging'",
    )
    .bind(username)
    .bind(uid)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    if record.len() > secrets::account::MAX_RECORD {
        return Err(ApiError::internal("Oversized ActivityPub key record"));
    }
    let private = secrets::open_or(
        db,
        TABLE,
        COLUMN,
        &binding(username, uid),
        Some(record),
        String::new(),
    )
    .await?;
    let der = Zeroizing::new(
        STANDARD
            .decode(private.as_bytes())
            .map_err(ApiError::internal)?,
    );
    let pair = RsaKeyPair::from_pkcs8(&der).map_err(ApiError::internal)?;
    if pem(pair.public_key())? != public {
        return Err(ApiError::internal("Mismatched ActivityPub key pair"));
    }
    Ok(pair)
}

/// Only the storage key changes. Compare the original record in the update
/// so account removal or replacement during a rotation wins.
pub(crate) async fn reseal(
    db: &Db,
    retiring: &[u32],
    at: &str,
) -> Result<crate::api::seal::rotate::Tally, ApiError> {
    use crate::{
        api::seal::rotate::{Outcome, Tally},
        crypt::header,
    };
    const BATCH: i64 = 200;
    let rows: Vec<(String, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT username,uid,secret FROM ap_keys WHERE username>$1 ORDER BY username LIMIT $2",
    )
    .bind(at)
    .bind(BATCH)
    .fetch_all(db)
    .await?;
    let mut tally = Tally::default();
    if rows.is_empty() {
        return Ok(tally);
    }
    if rows.len() as i64 == BATCH {
        tally.next = rows.last().map(|row| row.0.clone());
    }
    let sealer = Sealer::of(db).await?;
    for (username, uid, record) in rows {
        if !header(&record).is_ok_and(|h| retiring.contains(&h.key_id)) {
            continue;
        }
        let slot = binding(&username, uid);
        let Ok(plain) = secrets::open_or(
            db,
            TABLE,
            COLUMN,
            &slot,
            Some(record.clone()),
            String::new(),
        )
        .await
        else {
            tally.add(Outcome::Lost);
            continue;
        };
        let Some(next) = sealer
            .seal(TABLE, COLUMN, &slot, &plain)
            .filter(|bytes| header(bytes).is_ok_and(|h| !retiring.contains(&h.key_id)))
        else {
            tally.add(Outcome::Left);
            continue;
        };
        sqlx::query("UPDATE ap_keys SET secret=$1 WHERE username=$2 AND uid=$3 AND secret=$4")
            .bind(next)
            .bind(username)
            .bind(uid)
            .bind(record)
            .execute(db)
            .await?;
        tally.add(Outcome::Moved);
    }
    Ok(tally)
}
