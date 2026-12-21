//! Account-approved encryption devices. The sealed review binds a single
//! confidential client, grant, token family and set of public device keys.

use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, header},
};
use rchat_e2ee::device::application::{Application, ApplicationKeys, SignedChats, Verified};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::{
    E2eeOn,
    devices::{self, Cert, DeviceOut},
};
use crate::api::{
    ApiError, ApiErrorBody,
    access::not_found,
    applications, grants,
    pending::{self, Kind},
    reauth::{AuthedSession, Session},
    sessions,
};
use crate::crypt::secrets::{Sealer, account::Slot};
use crate::db::{self, secret_key};
use crate::state::AppState;

#[derive(Serialize, Deserialize)]
pub(crate) struct Review {
    pub grant: i64,
    pub application: Application,
    pub keys: ApplicationKeys,
    pub send: bool,
    pub sid: String,
}

impl Review {
    pub(crate) async fn save(
        &self,
        conn: &mut AnyConnection,
        sealer: &Sealer,
        uid: i64,
        now: i64,
    ) -> Result<(), ApiError> {
        let data = serde_json::to_string(self).map_err(ApiError::internal)?;
        let made = pending::put(conn, sealer, Kind::EncryptedAccess, uid, &data, now, 0).await?;
        sqlx::query("UPDATE auth_pending SET app_id=$1, lookup=$2 WHERE id=$3")
            .bind(&self.application.id)
            .bind(format!("e2ee:{}", self.grant))
            .bind(secret_key(&made.handle))
            .execute(conn)
            .await?;
        Ok(())
    }
}

async fn review(
    conn: &mut AnyConnection,
    state: &AppState,
    uid: i64,
    grant: i64,
    app: &Application,
    now: i64,
) -> Result<(Review, i64, String), ApiError> {
    let (id, record, expires): (String, Vec<u8>, i64) = sqlx::query_as(
        "SELECT id,data_sealed,expires_at FROM auth_pending
        WHERE kind=$1 AND uid=$2 AND app_id=$3 AND lookup=$4 AND expires_at>$5",
    )
    .bind(Kind::EncryptedAccess.name())
    .bind(uid)
    .bind(&app.id)
    .bind(format!("e2ee:{grant}"))
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    let data = Slot::Pending {
        uid,
        id: &id,
        kind: Kind::EncryptedAccess.name(),
    }
    .open(&state.crypt, conn, record)
    .await
    .map_err(|_| pending::missing_key())?;
    let review: Review = serde_json::from_str(&data).map_err(ApiError::internal)?;
    if review.grant != grant || &review.application != app {
        return Err(not_found());
    }
    Ok((review, expires, id))
}

/// Public keys of an application awaiting approval, or the current signed selection.
#[derive(Serialize, ToSchema)]
pub struct ApplicationDevice {
    /// Registered application requesting access.
    pub application: Application,
    /// Public keys the application proved it submitted.
    pub keys: ApplicationKeys,
    /// Whether the application may also send encrypted messages.
    pub send: bool,
    /// Unix seconds when the pending request expires, absent after approval.
    pub review_until: Option<i64>,
    /// Current selection, absent before approval.
    pub chat_list: Option<SignedChats>,
}

/// A device certificate and its separately signed list of chats.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = EncryptionRegistration)]
pub struct Registration {
    /// Grant number returned by consent or Connected applications.
    pub grant: i64,
    /// The public keys from the pushed request.
    pub keys: ApplicationKeys,
    /// Certificate binding the application name and id to this device.
    pub cert: Cert,
    /// The complete selection of approved chats.
    pub chat_list: SignedChats,
}

struct Owner {
    public: String,
    seq: i64,
}

async fn owner(conn: &mut AnyConnection, session: &Session) -> Result<Owner, ApiError> {
    let row = sqlx::query("SELECT a.identity_pub, a.identity_seq FROM e2ee_accounts a JOIN e2ee_devices d ON d.username=a.username
        WHERE d.username=$1 AND d.session=$2 AND d.app_id IS NULL AND d.kind='device' AND d.state='active' AND d.cert IS NOT NULL")
        .bind(&session.user.username).bind(secret_key(&session.token)).fetch_optional(conn).await?.ok_or_else(not_found)?;
    Ok(Owner {
        public: row.try_get(0)?,
        seq: row.try_get(1)?,
    })
}

struct Bound {
    app: Application,
    device: Option<String>,
    scopes: String,
}

async fn bound(
    conn: &mut AnyConnection,
    uid: i64,
    grant: i64,
    now: i64,
) -> Result<Bound, ApiError> {
    let row=sqlx::query("SELECT a.id,a.name,g.e2ee_device_id,g.scopes FROM grants g JOIN applications a ON a.id=g.app_id
        WHERE g.id=$1 AND g.uid=$2 AND g.kind='application' AND g.revoked_at IS NULL AND (g.expires_at IS NULL OR g.expires_at>$3)
          AND a.kind='oauth' AND a.client_type='confidential' AND a.deleted_at IS NULL AND a.paused_at IS NULL
          AND a.identity_rev=g.app_rev AND a.scopes LIKE '%\"encrypted.read\"%' AND a.scopes_off NOT LIKE '%\"encrypted.read\"%'
          AND COALESCE((SELECT value FROM settings WHERE key='oauth_provider'),'1')='1'
          AND (SELECT value FROM settings WHERE key='e2ee')='1'
          AND (SELECT value FROM settings WHERE key='application_encrypted_access')='1'")
        .bind(grant).bind(uid).bind(now).fetch_optional(conn).await?.ok_or_else(not_found)?;
    Ok(Bound {
        app: Application {
            id: row.try_get(0)?,
            name: row.try_get(1)?,
        },
        device: row.try_get(2)?,
        scopes: row.try_get(3)?,
    })
}

async fn lock(
    conn: &mut AnyConnection,
    state: &AppState,
    session: &Session,
    grant: i64,
    now: i64,
) -> Result<Bound, ApiError> {
    sessions::hold_owner(conn, state, session).await?;
    let app:String = sqlx::query_scalar("SELECT app_id FROM grants WHERE id=$1 AND uid=$2 AND kind='application' AND revoked_at IS NULL")
        .bind(grant).bind(session.user.uid).fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
    applications::lock_consent(conn, &app).await?;
    bound(conn, session.user.uid, grant, now).await
}

fn stale() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "The device or its chat list changed. Try again.",
    )
}

/// The group id is signed, and must still belong to an encrypted DM of the
/// approving account. A channel selection needs an exact audience match.
async fn validate(
    conn: &mut AnyConnection,
    username: &str,
    checked: &Verified,
) -> Result<(), ApiError> {
    for group in &checked.chats().groups {
        if !group.channels.is_empty() || !checked.allows(&group.group_id, None) {
            return Err(not_found());
        }
        sqlx::query("SELECT 1 FROM e2ee_groups g JOIN e2ee_spaces s ON s.id=g.space_id JOIN dms d ON d.id=s.dm_id
            WHERE g.id=$1 AND g.state='live' AND g.audience='dm' AND s.state='on' AND $2 IN (d.user_a,d.user_b)")
            .bind(&group.group_id).bind(username).fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
    }
    Ok(())
}

async fn store(
    conn: &mut AnyConnection,
    grant: i64,
    device: &str,
    checked: &Verified,
    signature: &str,
    now: i64,
) -> Result<(), ApiError> {
    let list = checked.chats();
    let saved = sqlx::query("INSERT INTO e2ee_app_chats(device_id,grant_id,seq,list,sig,at,updated_at) VALUES($1,$2,$3,$4,$5,$6,$7)
        ON CONFLICT(device_id) DO UPDATE SET seq=excluded.seq,list=excluded.list,sig=excluded.sig,at=excluded.at,updated_at=excluded.updated_at
        WHERE e2ee_app_chats.grant_id=excluded.grant_id AND e2ee_app_chats.seq<excluded.seq")
        .bind(device).bind(grant).bind(i64::from(list.seq)).bind(serde_json::to_vec(list).map_err(ApiError::internal)?)
        .bind(signature).bind(i64::try_from(list.at).map_err(|_| stale())?).bind(now).execute(&mut *conn).await?;
    if saved.rows_affected() != 1 {
        return Err(stale());
    }
    sqlx::query("DELETE FROM e2ee_app_device_groups WHERE device_id=$1")
        .bind(device)
        .execute(&mut *conn)
        .await?;
    for group in &list.groups {
        sqlx::query(
            "INSERT INTO e2ee_app_device_groups(device_id,group_id,added_at) VALUES($1,$2,$3)",
        )
        .bind(device)
        .bind(&group.group_id)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// Review an application's encryption device
///
/// Only an approved session of the grant owner can fetch the public keys.
/// A pending review expires after 24 hours.
#[utoipa::path(get,path="/api/v1/e2ee/application_devices/{grant}",tag="End-to-end encryption",operation_id="e2ee_application_device",
    params(("grant"=i64,Path,description="Grant number")),responses(
    (status=200,body=ApplicationDevice,description="Device or review"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=404,body=ApiErrorBody,description="No review or device for this account")
),security(("bearer"=[])))]
pub(crate) async fn get(
    State(state): State<AppState>,
    _on: E2eeOn,
    AuthedSession(session): AuthedSession,
    Path(grant): Path<i64>,
) -> Result<
    (
        [(header::HeaderName, &'static str); 1],
        Json<ApplicationDevice>,
    ),
    ApiError,
> {
    let mut conn = state.db.acquire().await?;
    let now = state.clock.unix();
    owner(&mut conn, &session).await?;
    let uid = session.user.uid;
    let bound = bound(&mut conn, uid, grant, now).await?;
    let data = match bound.device {
        Some(id) => {
            let row = devices::device_row(&mut conn, &id, true)
                .await?
                .filter(|d| d.state == "active" && d.username == session.user.username)
                .ok_or_else(not_found)?;
            ApplicationDevice {
                application: bound.app,
                keys: ApplicationKeys {
                    device_id: id,
                    signature_pub: row.signature_pub,
                    history_pub: row.history_pub,
                },
                send: bound
                    .scopes
                    .split_ascii_whitespace()
                    .any(|s| s == "encrypted.send"),
                review_until: None,
                chat_list: row.chat_list,
            }
        }
        None => {
            let (review, until, _) = review(&mut conn, &state, uid, grant, &bound.app, now).await?;
            ApplicationDevice {
                application: bound.app,
                keys: review.keys,
                send: review.send,
                review_until: Some(until),
                chat_list: None,
            }
        }
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(data)))
}

/// Register an application's encryption device
///
/// The session holds the account key and signs both the application identity and chat selection.
/// The application's keys must be the ones submitted in the pushed authorization request.
#[utoipa::path(post,path="/api/v1/e2ee/application_devices",tag="End-to-end encryption",operation_id="e2ee_register_application_device",
    request_body=Registration,responses(
    (status=200,body=DeviceOut,description="The registered device"),
    (status=400,body=ApiErrorBody,description="Invalid certificate, selection or device limit"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=404,body=ApiErrorBody,description="No pending review here"),
    (status=409,body=ApiErrorBody,description="The selection or device changed"),
    (status=429,body=ApiErrorBody,description="Too many device changes")
),security(("bearer"=[])))]
pub(crate) async fn register(
    State(state): State<AppState>,
    _on: E2eeOn,
    AuthedSession(session): AuthedSession,
    Json(req): Json<Registration>,
) -> Result<Json<DeviceOut>, ApiError> {
    let username = &session.user.username;
    devices::pace_change(&state, username).await?;
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    let bound = lock(&mut tx, &state, &session, req.grant, now).await?;
    let account = owner(&mut tx, &session).await?;
    let (review, _, id) = review(
        &mut tx,
        &state,
        session.user.uid,
        req.grant,
        &bound.app,
        now,
    )
    .await?;
    if bound.device.is_some() || review.keys != req.keys || req.chat_list.list.groups.is_empty() {
        return Err(stale());
    }
    let keys = &review.keys;
    let checked = req.cert.verify_application(
        username,
        keys,
        &req.chat_list,
        &account.public,
        account.seq,
    )?;
    if checked.application() != &bound.app {
        return Err(stale());
    }
    validate(&mut tx, username, &checked).await?;
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_devices WHERE username=$1 AND state<>'revoked' AND kind='device'")
        .bind(username).fetch_one(&mut *tx).await?;
    if count >= i64::from(state.limits.e2ee_devices_per_account) {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            "Too many devices",
            &rchat_settings::items::E2EE_DEVICES_PER_ACCOUNT,
        ));
    }
    let held = sqlx::query("DELETE FROM auth_pending WHERE id=$1 AND expires_at>$2")
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    if held.rows_affected() != 1 {
        return Err(stale());
    }
    let row=sqlx::query("INSERT INTO e2ee_devices(id,username,signature_pub,history_pub,cert,state,created_at,approved_at,last_seen_at,app_id,app_grant,cert_version,cert_versions)
        SELECT $1,$2,$3,$4,$5,'active',$6,$6,$6,$7,$8,2,2 WHERE NOT EXISTS (SELECT 1 FROM e2ee_devices WHERE history_pub=$4)
        ON CONFLICT DO NOTHING")
        .bind(&keys.device_id).bind(username).bind(&keys.signature_pub).bind(&keys.history_pub)
        .bind(serde_json::to_string(&req.cert).map_err(ApiError::internal)?).bind(now).bind(&bound.app.id).bind(req.grant)
        .execute(&mut *tx).await?;
    if row.rows_affected() != 1 {
        return Err(stale());
    }
    store(
        &mut tx,
        req.grant,
        &keys.device_id,
        &checked,
        &req.chat_list.sig,
        now,
    )
    .await?;
    let permissions = if review.send {
        sqlx::query("SELECT 1 FROM applications WHERE id=$1 AND scopes LIKE '%\"encrypted.send\"%' AND scopes_off NOT LIKE '%\"encrypted.send\"%'")
            .bind(&bound.app.id).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
        "encrypted.read encrypted.send"
    } else {
        "encrypted.read"
    };
    let held = sqlx::query(
        "UPDATE grants SET e2ee_device_id=$1, scopes=TRIM(scopes || ' ' || $2), updated_at=$3
        WHERE id=$4 AND revoked_at IS NULL AND e2ee_device_id IS NULL",
    )
    .bind(&keys.device_id)
    .bind(permissions)
    .bind(now)
    .bind(req.grant)
    .execute(&mut *tx)
    .await?;
    if held.rows_affected() != 1 {
        return Err(stale());
    }
    // Only this consent's rotating credential can pick up the new permission.
    // Access tokens already issued keep exactly the permissions they received.
    // The browser can approve the encrypted device before the application exchanges its
    // authorization code. In that case the refresh row does not exist yet. The grant scope is
    // updated above, so the first exchange will issue the encrypted scopes. When a token already
    // exists, update only this consent's refresh credential.
    sqlx::query("UPDATE grant_tokens SET scopes=TRIM(scopes || ' ' || $1)
        WHERE grant_id=$2 AND sid=$3 AND kind='refresh' AND used_at IS NULL AND revoked_at IS NULL AND expires_at>$4")
        .bind(permissions).bind(req.grant).bind(&review.sid).bind(now).execute(&mut *tx).await?;
    let device = devices::device_row(&mut tx, &keys.device_id, true)
        .await?
        .ok_or_else(not_found)?;
    tx.commit().await?;
    grants::changed(&state, username);
    crate::e2ee::sessions::announce(&state, username, &[(keys.device_id.clone(), "active")])
        .await?;
    Ok(Json(DeviceOut { device }))
}

/// Update an application's signed chat selection
///
/// Only a newer signed selection is accepted. An empty list retires the application device.
#[utoipa::path(put,path="/api/v1/e2ee/application_devices/{grant}",tag="End-to-end encryption",operation_id="e2ee_update_application_device",
    params(("grant"=i64,Path,description="Grant number")),request_body=SignedChats,responses(
    (status=200,body=DeviceOut,description="The updated device"),
    (status=400,body=ApiErrorBody,description="Invalid selection or signature"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=404,body=ApiErrorBody,description="No such device of this account"),
    (status=409,body=ApiErrorBody,description="The chat list changed")
),security(("bearer"=[])))]
pub(crate) async fn update(
    State(state): State<AppState>,
    _on: E2eeOn,
    AuthedSession(session): AuthedSession,
    Path(grant): Path<i64>,
    Json(chats): Json<SignedChats>,
) -> Result<Json<DeviceOut>, ApiError> {
    let username = &session.user.username;
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    let bound = lock(&mut tx, &state, &session, grant, now).await?;
    let account = owner(&mut tx, &session).await?;
    let id = bound.device.ok_or_else(not_found)?;
    let row = devices::device_row(&mut tx, &id, true)
        .await?
        .filter(|d| d.state == "active" && &d.username == username)
        .ok_or_else(not_found)?;
    let keys = ApplicationKeys {
        device_id: id.clone(),
        signature_pub: row.signature_pub,
        history_pub: row.history_pub,
    };
    let checked = row.cert.ok_or_else(not_found)?.verify_application(
        username,
        &keys,
        &chats,
        &account.public,
        account.seq,
    )?;
    if checked.application().id != bound.app.id {
        return Err(stale());
    }
    validate(&mut tx, username, &checked).await?;
    store(&mut tx, grant, &id, &checked, &chats.sig, now).await?;
    if checked.chats().groups.is_empty() {
        crate::e2ee::application::disable(&mut tx, None, Some(grant), now).await?;
    } else {
        crate::e2ee::application::remove_unlisted(&mut tx, &id, now).await?;
    }
    let device = devices::device_row(&mut tx, &id, true)
        .await?
        .ok_or_else(not_found)?;
    tx.commit().await?;
    grants::changed(&state, username);
    crate::e2ee::sessions::announce(&state, username, &[(id, &device.state)]).await?;
    Ok(Json(DeviceOut { device }))
}
