//! Only authenticated account sessions handle the backup. Other users and
//! federation receive just the current, account-signed public binding.

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use prost::Message;
use rchat_crypto::kem::EncapsulationKey;
use rchat_e2ee::profile::{KEY_SUITE, verify};
use rchat_fed::pb::{self, LetterKey, LetterKeyBinding};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use super::{ActionResult, writes_enabled};
use crate::api::{
    ApiError, ApiErrorBody, Authed, access::not_found, e2ee::E2eeOn, reauth::AuthedSession,
};
use crate::db::{self, Db};
use crate::state::AppState;

pub(super) fn origin(state: &AppState, headers: &HeaderMap) -> (String, String) {
    let origin = state.instance.origin(None, headers);
    let host = state.instance.host(&origin);
    (origin, host)
}

/// An encrypted Letter key backup paired with its public key.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LetterBackup {
    /// X-Wing public key, base64url.
    pub public: String,
    /// Version of the backup items key that sealed the seed.
    pub version: i64,
    /// Encrypted backup item, base64url.
    pub data: String,
}

/// The signed-in account's current Letter key and encrypted backups.
#[derive(Serialize, ToSchema)]
pub struct OwnLetterKeys {
    /// The account's fully qualified Letter address.
    pub address: String,
    /// Stable account id that distinguishes registrations of the same name.
    pub uid: String,
    /// Instance time in Unix seconds for creating a new binding.
    pub now: i64,
    /// The current signed LetterKey protobuf, base64url.
    pub active: Option<String>,
    /// Encrypted key backups, newest first, including earlier keys for older mail.
    pub items: Vec<LetterBackup>,
}

/// A signed public Letter key and the backup needed to recover its private key.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LetterPublication {
    /// The signed LetterKey protobuf, base64url.
    pub key: String,
    /// Encrypted backup for the same public key and account.
    pub backup: LetterBackup,
}

#[derive(Deserialize, IntoParams)]
pub struct KeyQuery {
    /// Fully qualified hosted address.
    pub address: String,
}

/// The current public Letter key for an address, if available.
#[derive(Serialize, ToSchema)]
pub struct LetterLookup {
    /// Absent both for unknown accounts and for accounts without a key.
    pub key: Option<String>,
}

pub(crate) fn check(key: &LetterKey, address: &str, now: i64) -> Option<LetterKeyBinding> {
    let binding = pb::decode::<LetterKeyBinding>(&key.binding, 2048).ok()?;
    if binding.user != address
        || binding.uid.is_empty()
        || binding.uid.len() > 128
        || binding.created <= 0
        || binding.created > now.saturating_add(300)
        || EncapsulationKey::decode(&binding.r#pub).ok()?.suite() != KEY_SUITE
        || !verify(
            &key.aek,
            &[b"rchat-letter-key2\0".as_slice(), &key.binding].concat(),
            &key.sig,
        )
    {
        return None;
    }
    Some(binding)
}

pub(crate) async fn current(
    db: &Db,
    username: &str,
    host: &str,
    now: i64,
) -> sqlx::Result<Option<LetterKey>> {
    let result = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT k.binding FROM letter_keys k
         JOIN users u ON u.uid=k.uid AND u.username=k.username
         JOIN e2ee_accounts a ON a.username=u.username AND a.identity_pub=k.aek
         JOIN e2ee_backups b ON b.username=u.username AND b.phrase_pub<>''
         WHERE k.username=$1 AND u.password_hash<>'!purging' AND u.suspended_at IS NULL
         ORDER BY k.created DESC LIMIT 1",
    )
    .bind(username)
    .fetch_optional(db)
    .await?;
    Ok(result.and_then(|raw| {
        let key = pb::decode::<LetterKey>(&raw, 8192).ok()?;
        check(&key, &format!("{username}@{host}"), now)?;
        Some(key)
    }))
}

/// Get my encrypted Letter key backups
///
/// Returns the current public binding and encrypted backup items for this
/// signed-in account. A client uses older items to open earlier Letters.
#[utoipa::path(get, path="/api/v1/me/letter_key", tag="Letters", operation_id="letters_own_keys",
    responses((status=200,description="Current key and private encrypted backup items",body=OwnLetterKeys),
    (status=404,description="Backups unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn own(
    State(state): State<AppState>,
    _on: E2eeOn,
    AuthedSession(session): AuthedSession,
    headers: HeaderMap,
) -> Result<Json<OwnLetterKeys>, ApiError> {
    if state.limits.e2ee_backup_max_mib == 0 {
        return Err(not_found());
    }
    let user = &session.user;
    let (_, host) = origin(&state, &headers);
    let now = state.clock.unix();
    let active = current(&state.db, &user.username, &host, now)
        .await?
        .map(|k| B64.encode(k.encode_to_vec()));
    let mut items = Vec::new();
    for row in sqlx::query("SELECT public,version,data FROM letter_keys WHERE uid=$1 AND username=$2 ORDER BY created DESC")
        .bind(user.uid).bind(&user.username).fetch_all(&state.db).await? {
        items.push(LetterBackup {public:row.try_get("public")?, version:row.try_get("version")?, data:B64.encode(row.try_get::<Vec<u8>,_>("data")?)});
    }
    Ok(Json(OwnLetterKeys {
        address: format!("{}@{host}", user.username),
        uid: user.uid.to_string(),
        now,
        active,
        items,
    }))
}

/// Publish a Letter key together with its encrypted backup
///
/// Checks that the signed binding and backup match this registration and
/// stores them together. Earlier backups remain available to the account.
#[utoipa::path(put, path="/api/v1/me/letter_key", tag="Letters", operation_id="letters_put_key",
    request_body=LetterPublication,responses((status=200,description="Published",body=ActionResult),
    (status=400,description="Invalid binding or stale backup",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn publish(
    State(state): State<AppState>,
    _on: E2eeOn,
    AuthedSession(session): AuthedSession,
    headers: HeaderMap,
    Json(req): Json<LetterPublication>,
) -> Result<Json<ActionResult>, ApiError> {
    if !writes_enabled(&state).await? || state.limits.e2ee_backup_max_mib == 0 {
        return Err(not_found());
    }
    let user = &session.user;
    let (_, host) = origin(&state, &headers);
    let bad = || {
        ApiError::invalid(
            "Invalid Letter key or backup. Check encryption settings.",
            "key",
        )
    };
    let raw = B64.decode(&req.key).map_err(|_| bad())?;
    let key = pb::decode::<LetterKey>(&raw, 8192).map_err(|_| bad())?;
    let binding = check(
        &key,
        &format!("{}@{host}", user.username),
        state.clock.unix(),
    )
    .ok_or_else(bad)?;
    let item = req.backup;
    if binding.uid != user.uid.to_string() || item.public != B64.encode(&binding.r#pub) {
        return Err(bad());
    }
    let data = B64
        .decode(item.data)
        .ok()
        .filter(|d| d.len() == 60)
        .ok_or_else(bad)?;
    let mut tx = db::begin_write(&state.db).await?;
    // A single statement binds the registration, live AEK and current backup
    // header. A concurrent publication cannot overwrite an older private item.
    let changed=sqlx::query(
        "INSERT INTO letter_keys(username,uid,created,aek,public,binding,version,data)
         SELECT u.username,u.uid,$3,a.identity_pub,$5,$6,b.version,$8
         FROM users u JOIN e2ee_accounts a ON a.username=u.username
         JOIN e2ee_backups b ON b.username=u.username
         WHERE u.username=$1 AND u.uid=$2 AND a.identity_pub=$4 AND b.version=$7 AND b.phrase_pub<>''
           AND (SELECT COUNT(*) FROM letter_keys k WHERE k.uid=u.uid)<128
           AND NOT EXISTS(SELECT 1 FROM letter_keys k WHERE k.uid=u.uid AND k.created>=$3)
         ON CONFLICT DO NOTHING")
        .bind(&user.username).bind(user.uid).bind(binding.created).bind(B64.encode(key.aek))
        .bind(item.public).bind(raw).bind(item.version).bind(data).execute(&mut *tx).await?.rows_affected();
    if changed != 1 {
        return Err(bad());
    }
    tx.commit().await?;
    Ok(Json(ActionResult { ok: true }))
}

/// Look up a signed Letter key through this instance
///
/// Supply the full user@host address. This instance asks the remote host when
/// needed. Unknown users and users without a published key both return a null key.
#[utoipa::path(get, path="/api/v1/letters/key", tag="Letters", operation_id="letters_lookup_key",params(KeyQuery),
    responses((status=200,description="Current public binding, if any",body=LetterLookup),
    (status=400,description="Unsupported host",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn lookup(
    State(state): State<AppState>,
    _on: E2eeOn,
    Authed(_user): Authed,
    headers: HeaderMap,
    Query(query): Query<KeyQuery>,
) -> Result<Json<LetterLookup>, ApiError> {
    if !writes_enabled(&state).await? {
        return Err(not_found());
    }
    let (_, home) = origin(&state, &headers);
    let Some((name, Some(host))) = db::letters::address_parts(&query.address) else {
        return Err(ApiError::invalid(
            "Use a hosted account address.",
            "address",
        ));
    };
    let key = if host == home {
        current(&state.db, &name, &host, state.clock.unix()).await?
    } else {
        crate::fed::sealed::lookup(&state, &name, &host).await?
    };
    Ok(Json(LetterLookup {
        key: key.map(|k| B64.encode(k.encode_to_vec())),
    }))
}

pub(crate) fn unsupported(host: &str) -> ApiError {
    ApiError::invalid_at(
        StatusCode::BAD_REQUEST,
        format!("{host} can't receive sealed letters."),
        "address",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_crypto::{kem::DecapsulationKey, sig::SigningKey};
    #[test]
    fn key_binding_is_scoped_to_address_and_registration() {
        let public = DecapsulationKey::from_seed(KEY_SUITE, &[1; 32])
            .encapsulation_key()
            .encode();
        let aek = SigningKey::from_seed(KEY_SUITE, &[2; 32]);
        let mut b = LetterKeyBinding {
            user: "alice@a.example".into(),
            uid: "7".into(),
            r#pub: public,
            created: 1,
        };
        let binding = b.encode_to_vec();
        let sig = aek
            .sign(&[b"rchat-letter-key2\0".as_slice(), &binding].concat())
            .encode();
        let mut key = LetterKey {
            binding,
            aek: aek.verifying_key().encode(),
            sig,
        };
        assert!(check(&key, "alice@a.example", 1).is_some());
        assert!(check(&key, "alice@b.example", 1).is_none());
        b.uid = "8".into();
        key.binding = b.encode_to_vec();
        assert!(check(&key, "alice@a.example", 1).is_none());
    }
}
