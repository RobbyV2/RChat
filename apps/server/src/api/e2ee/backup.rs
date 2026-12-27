//! The encryption key backup: a header sealed to the account's backup phrase, and items sealed
//! under keys only the header holds. The server checks who may replace the header and keeps the
//! account under its size limit; it can read neither.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::codec::{aek_bytes, backup_pubs_bytes};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use super::{BAD_SIG, kem_key, sig_key};
use crate::api::access::not_found;
use crate::api::reauth::{AuthedSession, Purpose, ReAuth, ReAuthBody, Session, check};
use crate::api::{ApiError, ApiErrorBody, OkResp, Paged, ok};
use crate::state::AppState;

const PAGE: i64 = 50;
/// Most items one upload carries.
pub const ITEMS_MAX: usize = 100;
/// Longest item name, in bytes.
pub const ITEM_NAME_MAX: usize = 200;
/// Largest header, in bytes.
pub const HEADER_MAX: usize = 64 * 1024;
/// Largest item, in bytes.
pub const ITEM_MAX: usize = 1024 * 1024;
const SET_PHRASE_FIRST: &str = "Set a backup phrase first";
const FULL: &str = "Backup is full";
const CHANGED: &str = "Backup changed. Try again.";
const KINDS: [&str; 2] = ["epochs", "trust"];

/// The account's backup limit in bytes; every backup route is 404 while it is 0.
fn limit(state: &AppState) -> Result<i64, ApiError> {
    match state.limits.e2ee_backup_max_mib {
        0 => Err(not_found()),
        mib => Ok(i64::from(mib) << 20),
    }
}

/// The backup header as stored.
#[derive(Debug, Serialize, ToSchema)]
pub struct BackupOut {
    /// Counts up by one with every replacement; also the version of the newest items key.
    pub version: i64,
    /// The key the header is sealed to, with its suite id (X-Wing; a bare X25519 key for a header
    /// of the older suite), base64url.
    pub phrase_pub: String,
    /// The account identity key's signature over the backup's keys, base64url.
    pub pubs_sig: String,
    /// The recovery key's signature over the account identity key, base64url.
    pub aek_sig: String,
    /// The sealed header, base64url.
    pub header: String,
    /// Bytes the items take.
    pub bytes: i64,
    /// When the header was last replaced, unix seconds.
    pub updated_at: i64,
}

async fn stored(conn: &mut sqlx::AnyConnection, username: &str) -> sqlx::Result<Option<BackupOut>> {
    sqlx::query("SELECT version, phrase_pub, pubs_sig, aek_sig, header, bytes, updated_at FROM e2ee_backups WHERE username = $1")
        .bind(username)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| -> sqlx::Result<BackupOut> {
            Ok(BackupOut {
                version: r.try_get(0)?,
                phrase_pub: r.try_get(1)?,
                pubs_sig: r.try_get(2)?,
                aek_sig: r.try_get(3)?,
                header: URL_SAFE_NO_PAD.encode(r.try_get::<Vec<u8>, _>(4)?),
                bytes: r.try_get(5)?,
                updated_at: r.try_get(6)?,
            })
        })
        .transpose()
}

/// Whether a stored row still holds a header: a removed phrase leaves only its version.
fn live(backup: &BackupOut) -> bool {
    !backup.header.is_empty()
}

/// Drops the header of `username`'s backup, keeping its version so the next one counts on.
pub(crate) async fn drop_header(
    conn: &mut sqlx::AnyConnection,
    username: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE e2ee_backups SET phrase_pub = '', pubs_sig = '', aek_sig = '', header = $2 WHERE username = $1")
        .bind(username)
        .bind(Vec::<u8>::new())
        .execute(conn)
        .await
        .map(|_| ())
}

/// Get the encryption key backup
///
/// The account's backup header. Requires a bearer token. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/backup", tag = "End-to-end encryption", operation_id = "e2ee_get_backup", responses((status = 200, description = "The header", body = BackupOut), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no backup, or backups are off on this instance (`E2EE_BACKUP_MAX_MIB` 0). Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn get_backup(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
) -> Result<Json<BackupOut>, ApiError> {
    limit(&state)?;
    let mut conn = state.db.acquire().await?;
    stored(&mut conn, &session.user.username)
        .await?
        .filter(live)
        .map(Json)
        .ok_or_else(not_found)
}

/// A new backup header.
#[derive(Deserialize, ToSchema)]
pub struct BackupPut {
    /// The stored version plus one (1 for the first).
    pub version: i64,
    /// The key the header is sealed to, with its suite id (X-Wing), base64url.
    pub phrase_pub: String,
    /// The account identity key's signature, with its suite id, over `lp("rchat backup pubs
    /// v2") || lp(username) || u32 version || lp(phrase_pub)`, base64url.
    pub pubs_sig: String,
    /// The recovery key's bare Ed25519 signature over `lp("rchat e2ee aek v2") || lp(username)
    /// || lp(identity_pub) || u32 identity_seq`, base64url.
    pub aek_sig: String,
    /// The sealed header, base64url, at most 64 KiB.
    pub header: String,
    /// Backup phrase proof (purpose `set_e2ee_backup`, `phrase_pub` as context) when
    /// `phrase_pub` is not the stored one.
    #[serde(default)]
    pub reauth: Option<ReAuthBody>,
}

/// Set the encryption key backup
///
/// Replaces the backup header. `version` must be the stored one plus one (409 `Backup changed.
/// Try again.` otherwise); `pubs_sig` must verify under the account's identity key and
/// `aek_sig` under its recovery key; a new `phrase_pub` needs a backup phrase proof. The
/// session's device must be approved. Items uploaded from now on carry this `version`.
/// Requires a bearer token. Strict and general rate-limit buckets.
#[utoipa::path(put, path = "/api/v1/e2ee/backup", tag = "End-to-end encryption", operation_id = "e2ee_put_backup", request_body = BackupPut, responses((status = 200, description = "The header as stored", body = BackupOut), (status = 400, description = "`Set a backup phrase first`, `Approve this device first`, `Set an encryption key first`, `That signature doesn't verify`, a malformed key or signature, a header over 64 KiB, or `Confirm with your backup phrase`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, or `Wrong backup phrase`", body = ApiErrorBody), (status = 404, description = "`Not found`: backups are off on this instance. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 409, description = "`Backup changed. Try again.`: `version` is not the stored one plus one", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket, or less than 3 seconds since this session's last try", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn put_backup(
    State(state): State<AppState>,
    on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Json(req): Json<BackupPut>,
) -> Result<Json<BackupOut>, ApiError> {
    limit(&state)?;
    let db = &state.db;
    let username = session.user.username.clone();
    let recovery: Option<String> =
        sqlx::query_scalar("SELECT recovery_pub FROM users WHERE username = $1")
            .bind(&username)
            .fetch_optional(db)
            .await?
            .flatten();
    let recovery = recovery.ok_or_else(|| ApiError::invalid(SET_PHRASE_FIRST, "phrase"))?;
    super::bound_device(db, on, &session.token)
        .await?
        .filter(|d| d.username == username && d.state == "active")
        .ok_or_else(|| ApiError::invalid("Approve this device first", "device"))?;
    let account =
        sqlx::query("SELECT identity_pub, identity_seq FROM e2ee_accounts WHERE username = $1")
            .bind(&username)
            .fetch_optional(db)
            .await?
            .ok_or_else(|| ApiError::invalid("Set an encryption key first", "identity"))?;
    let (identity_pub, seq): (String, i64) = (account.try_get(0)?, account.try_get(1)?);
    let BackupPut {
        version,
        phrase_pub,
        pubs_sig,
        aek_sig,
        header,
        reauth,
    } = req;
    let bad = |field| ApiError::invalid(BAD_SIG, field);
    let (Ok(v), Ok(seq)) = (u32::try_from(version), u32::try_from(seq)) else {
        return Err(ApiError::conflict(StatusCode::CONFLICT, CHANGED));
    };
    let aek = sig_key(&identity_pub, "identity_pub")?;
    let phrase = kem_key(&phrase_pub, "phrase_pub")?;
    let pubs = backup_pubs_bytes(&username, v, &phrase).map_err(|_| bad("pubs_sig"))?;
    aek.check(&pubs, &pubs_sig, "pubs_sig")?;
    let vouched = aek_bytes(&username, aek.bytes(), seq).map_err(|_| bad("aek_sig"))?;
    let recovery_key = crate::identity::p2p_key(&recovery).ok_or_else(|| bad("aek_sig"))?;
    if !crate::identity::sig_ok(&recovery_key, &vouched, &aek_sig) {
        return Err(bad("aek_sig"));
    }
    let sealed = URL_SAFE_NO_PAD
        .decode(&header)
        .ok()
        .filter(|h| !h.is_empty() && h.len() <= HEADER_MAX)
        .ok_or_else(|| ApiError::invalid("The header is at most 64 KiB", "header"))?;
    let before = {
        let mut conn = db.acquire().await?;
        stored(&mut conn, &username).await?
    };
    let previous = before.as_ref().map_or(0, |b| b.version);
    if version != previous + 1 {
        return Err(ApiError::conflict(StatusCode::CONFLICT, CHANGED));
    }
    let same_phrase = before
        .as_ref()
        .is_some_and(|b| live(b) && b.phrase_pub == phrase_pub);
    if !same_phrase {
        let reauth =
            reauth.ok_or_else(|| ApiError::invalid("Confirm with your backup phrase", "reauth"))?;
        check(
            &state,
            &session,
            ReAuth::try_from(reauth)?,
            Purpose::SetE2eeBackup {
                key: phrase_pub.clone(),
            },
        )
        .await?;
    }
    let t = state.clock.unix();
    let mut tx = db.begin().await?;
    let written = sqlx::query("INSERT INTO e2ee_backups(username, version, phrase_pub, pubs_sig, aek_sig, header, bytes, updated_at) VALUES($1, $2, $3, $4, $5, $6, 0, $7) ON CONFLICT(username) DO UPDATE SET version = excluded.version, phrase_pub = excluded.phrase_pub, pubs_sig = excluded.pubs_sig, aek_sig = excluded.aek_sig, header = excluded.header, updated_at = excluded.updated_at WHERE e2ee_backups.version = $8")
        .bind(&username)
        .bind(version)
        .bind(&phrase_pub)
        .bind(&pubs_sig)
        .bind(&aek_sig)
        .bind(&sealed)
        .bind(t)
        .bind(previous)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if written != 1 {
        return Err(ApiError::conflict(StatusCode::CONFLICT, CHANGED));
    }
    let out = stored(&mut tx, &username).await?.ok_or_else(not_found)?;
    tx.commit().await?;
    Ok(Json(out))
}

/// Deleting the backup.
#[derive(Deserialize, ToSchema)]
pub struct BackupDelete {
    /// Password, backup phrase or fresh-session proof (purpose `delete_e2ee_backup`).
    pub reauth: ReAuthBody,
    /// Delete the items too.
    #[serde(default)]
    pub items: bool,
}

/// Delete the encryption key backup
///
/// Deletes the backup header, and with `items` the items too. The version is kept, so the
/// next header counts on from it. Requires a bearer token. Strict and general rate-limit
/// buckets.
#[utoipa::path(delete, path = "/api/v1/e2ee/backup", tag = "End-to-end encryption", operation_id = "e2ee_delete_backup", request_body = BackupDelete, responses((status = 200, description = "Deleted; body `{\"ok\": true}`", body = OkResp), (status = 400, description = "Not exactly one way to confirm in `reauth`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token, `Wrong password`, `Wrong backup phrase` or `Confirm with your password`", body = ApiErrorBody), (status = 404, description = "`Not found`: backups are off on this instance. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 423, description = "Changes from this session locked for the day (UTC) after 50 wrong passwords or phrases", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket, or less than 3 seconds since this session's last try", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_backup(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Json(req): Json<BackupDelete>,
) -> Result<Json<OkResp>, ApiError> {
    limit(&state)?;
    let BackupDelete { reauth, items } = req;
    check(
        &state,
        &session,
        ReAuth::try_from(reauth)?,
        Purpose::DeleteE2eeBackup,
    )
    .await?;
    remove(&state, &session, items).await?;
    Ok(ok())
}

async fn remove(state: &AppState, session: &Session, items: bool) -> Result<(), ApiError> {
    let username = &session.user.username;
    let mut tx = state.db.begin().await?;
    drop_header(&mut tx, username).await?;
    if items {
        sqlx::query("DELETE FROM letter_keys WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM e2ee_backup_items WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE e2ee_backups SET bytes = 0 WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// One backup item.
#[derive(Deserialize, ToSchema)]
pub struct ItemIn {
    /// `epochs` or `trust`.
    pub kind: String,
    /// Its name within the kind, 1 to 200 visible ASCII characters: `<group id>:<first epoch>` for `epochs`,
    /// `trust` for the trust store.
    pub item: String,
    /// The items key version it is sealed under: the header's `version`.
    pub version: i64,
    /// The sealed item, base64url, at most 1 MiB.
    pub data: String,
}

/// Items to store.
#[derive(Deserialize, ToSchema)]
pub struct ItemsPut {
    /// 1 to 100 items; each replaces the stored item of its kind and name.
    pub items: Vec<ItemIn>,
}

/// What the account's items take.
#[derive(Debug, Serialize, ToSchema)]
pub struct ItemsOut {
    /// Bytes the items take.
    pub bytes: i64,
}

/// Store encryption key backup items
///
/// Stores items sealed under the newest items key: their `version` must be the header's (400
/// otherwise), and the account's items stay within `E2EE_BACKUP_MAX_MIB` (413 `Backup is
/// full`). Requires a bearer token and a backup header. Strict and general rate-limit buckets.
#[utoipa::path(put, path = "/api/v1/e2ee/backup/items", tag = "End-to-end encryption", operation_id = "e2ee_put_backup_items", request_body = ItemsPut, responses((status = 200, description = "Stored", body = ItemsOut), (status = 400, description = "1 to 100 items, an unknown kind, a name that isn't 1 to 200 visible ASCII characters, data that isn't base64url or is over 1 MiB, or `Backup changed. Try again.` (a `version` that isn't the header's)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no backup header, or backups are off on this instance. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 413, description = "`Backup is full`: the items would pass `E2EE_BACKUP_MAX_MIB`", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn put_items(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Json(req): Json<ItemsPut>,
) -> Result<Json<ItemsOut>, ApiError> {
    let cap = limit(&state)?;
    let ItemsPut { items } = req;
    if items.is_empty() || items.len() > ITEMS_MAX {
        return Err(ApiError::invalid("Send 1 to 100 items", "items"));
    }
    let mut parsed = Vec::with_capacity(items.len());
    for ItemIn {
        kind,
        item,
        version,
        data,
    } in items
    {
        if !KINDS.contains(&kind.as_str()) {
            return Err(ApiError::invalid("Unknown kind", "kind"));
        }
        if item.is_empty()
            || item.len() > ITEM_NAME_MAX
            || !item.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(ApiError::invalid(
                "Item names are 1 to 200 visible ASCII characters",
                "item",
            ));
        }
        let data = URL_SAFE_NO_PAD
            .decode(&data)
            .ok()
            .filter(|d| !d.is_empty() && d.len() <= ITEM_MAX)
            .ok_or_else(|| ApiError::invalid("An item is at most 1 MiB", "data"))?;
        parsed.push((kind, item, version, data));
    }
    let username = &session.user.username;
    let t = state.clock.unix();
    let mut tx = state.db.begin().await?;
    let header = stored(&mut tx, username)
        .await?
        .filter(live)
        .ok_or_else(not_found)?;
    for (kind, item, version, data) in &parsed {
        if *version != header.version {
            return Err(ApiError::invalid(CHANGED, "version"));
        }
        let size = i64::try_from(data.len()).map_err(ApiError::internal)?;
        sqlx::query("INSERT INTO e2ee_backup_items(username, kind, item, version, data, size, updated_at) VALUES($1, $2, $3, $4, $5, $6, $7) ON CONFLICT(username, kind, item) DO UPDATE SET version = excluded.version, data = excluded.data, size = excluded.size, updated_at = excluded.updated_at")
            .bind(username)
            .bind(kind)
            .bind(item)
            .bind(version)
            .bind(data)
            .bind(size)
            .bind(t)
            .execute(&mut *tx)
            .await?;
    }
    let bytes: i64 = sqlx::query_scalar(
        "SELECT CAST(COALESCE(SUM(size), 0) AS BIGINT) FROM e2ee_backup_items WHERE username = $1",
    )
    .bind(username)
    .fetch_one(&mut *tx)
    .await?;
    if bytes > cap {
        return Err(ApiError::limit(
            StatusCode::PAYLOAD_TOO_LARGE,
            FULL,
            &rchat_settings::items::E2EE_BACKUP_MAX_MIB,
        ));
    }
    sqlx::query("UPDATE e2ee_backups SET bytes = $2 WHERE username = $1")
        .bind(username)
        .bind(bytes)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(ItemsOut { bytes }))
}

/// Which items to list.
#[derive(Deserialize, IntoParams)]
pub struct ItemsQuery {
    /// `epochs` or `trust`; left out for both.
    #[serde(default)]
    pub kind: Option<String>,
    /// `X-Next-Cursor` of the page before.
    #[serde(default)]
    pub cursor: Option<String>,
}

/// One stored item.
#[derive(Debug, Serialize, ToSchema)]
pub struct ItemOut {
    /// `epochs` or `trust`.
    pub kind: String,
    /// Its name within the kind.
    pub item: String,
    /// The items key version it is sealed under.
    pub version: i64,
    /// The sealed item, base64url.
    pub data: String,
    /// When it was last stored, unix seconds.
    pub updated_at: i64,
}

/// List encryption key backup items
///
/// The account's items by kind and name, 50 a page with `X-Next-Cursor`. Requires a bearer
/// token. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/e2ee/backup/items", tag = "End-to-end encryption", operation_id = "e2ee_backup_items", params(ItemsQuery), responses((status = 200, description = "Up to 50 items. When more follow, the `X-Next-Cursor` response header holds the `cursor` of the next page", body = Vec<ItemOut>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "`Invalid cursor` or an unknown kind", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: backups are off on this instance. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_items(
    State(state): State<AppState>,
    _on: super::E2eeOn,
    AuthedSession(session): AuthedSession,
    Query(q): Query<ItemsQuery>,
) -> Result<Paged<ItemOut>, ApiError> {
    limit(&state)?;
    let ItemsQuery { kind, cursor } = q;
    if kind.as_deref().is_some_and(|k| !KINDS.contains(&k)) {
        return Err(ApiError::invalid("Unknown kind", "kind"));
    }
    let (after_kind, after_item) = match cursor.as_deref() {
        None => (String::new(), String::new()),
        Some(c) => c
            .split_once('/')
            .filter(|(k, _)| KINDS.contains(k))
            .map(|(k, i)| (k.to_string(), i.to_string()))
            .ok_or_else(|| ApiError::invalid("Invalid cursor", "cursor"))?,
    };
    let rows = sqlx::query("SELECT kind, item, version, data, updated_at FROM e2ee_backup_items WHERE username = $1 AND ($2 = '' OR kind = $2) AND (kind > $3 OR (kind = $3 AND item > $4)) ORDER BY kind, item LIMIT $5")
        .bind(&session.user.username)
        .bind(kind.unwrap_or_default())
        .bind(&after_kind)
        .bind(&after_item)
        .bind(PAGE + 1)
        .fetch_all(&state.db)
        .await?;
    let mut out = rows
        .iter()
        .map(|r| -> sqlx::Result<ItemOut> {
            Ok(ItemOut {
                kind: r.try_get(0)?,
                item: r.try_get(1)?,
                version: r.try_get(2)?,
                data: URL_SAFE_NO_PAD.encode(r.try_get::<Vec<u8>, _>(3)?),
                updated_at: r.try_get(4)?,
            })
        })
        .collect::<sqlx::Result<Vec<_>>>()?;
    let next = match out.len() > usize::try_from(PAGE).unwrap_or(usize::MAX) {
        true => {
            out.truncate(usize::try_from(PAGE).unwrap_or(usize::MAX));
            out.last().map(|i| format!("{}/{}", i.kind, i.item))
        }
        false => None,
    };
    Ok(Paged(out, next))
}
