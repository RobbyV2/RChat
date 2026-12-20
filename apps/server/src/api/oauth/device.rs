//! RFC 8628. The two credentials travel separately. Only a signed-in person
//! typing a user code can make a decision. The polling secret stays on the
//! device and can consume the decision once.
pub(crate) mod approval;
mod poll;
#[cfg(test)]
mod tests;
use crate::api::SettingsExt as _;
pub(crate) use approval::{decide_device, review_device};
pub(super) use poll::poll;

use super::{
    authorize::{self, params::requested_scopes},
    client::{self, Client, Fields, Problem},
    requests::{self, Code},
    token::{self, TokenResponse},
};
use crate::{
    api::{
        ApiError, ApiErrorBody, Settings, applications, budget,
        instance::Peer,
        pending,
        policy::DeviceSignIn,
        reauth::{self, AuthedSession, Session},
        sessions,
    },
    crypt::secrets::{Sealer, account::Slot},
    db,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, RawForm, State, rejection::RawFormRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use rchat_identity::{
    codes::{self, SecretKind},
    device::{self, FIRST_PARTY},
    limits::{self, LiveDeviceCodes, Take},
    scopes,
};
use serde::{Deserialize, Serialize};
use sqlx::AnyConnection;
use std::{net::IpAddr, time::Duration};
use utoipa::ToSchema;
use zeroize::Zeroizing;

pub(super) const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
const LIFE: i64 = 600;
const INTERVAL: i64 = 5;
const KIND: &str = "device";

/// The user code is for manual entry. Keep the device code on the requesting device.
#[derive(Serialize, ToSchema)]
pub struct DeviceAuthorization {
    /// One-use polling credential.
    device_code: String,
    /// Code to display and compare on both devices.
    user_code: String,
    /// Open this page and manually enter the code.
    verification_uri: String,
    /// Lifetime of both codes in seconds.
    expires_in: i64,
    /// Minimum seconds between polls, increased by five seconds after slow_down.
    interval: i64,
}

#[derive(Serialize, Deserialize)]
enum Decision {
    Waiting,
    Denied,
    Session { session_id: String, amr: String },
    Application(Box<Code>),
}

#[derive(Serialize, Deserialize)]
struct Request {
    issuer: String,
    client: String,
    rev: i64,
    scopes: Vec<String>,
    label: String,
    place: String,
    network: String,
    started: i64,
    next_poll: i64,
    interval: i64,
    decision: Decision,
}

impl Request {
    fn live(&self, client: &Client) -> bool {
        self.client == client.id
            && self.rev == client.rev
            && !client.paused
            && client.grants("device_code")
            && device::device_scopes_ok(&self.scopes)
            && self.scopes.iter().all(|s| client.allows(s))
    }
    fn seal(&self, sealer: &Sealer, id: &str, uid: i64) -> Result<Vec<u8>, ApiError> {
        let data = Zeroizing::new(serde_json::to_string(self).map_err(ApiError::internal)?);
        Slot::Pending {
            uid,
            id,
            kind: KIND,
        }
        .seal(sealer, &data)
        .map_err(|_| pending::missing_key())
    }
    async fn open(
        state: &AppState,
        conn: &mut AnyConnection,
        id: &str,
        uid: i64,
        record: Vec<u8>,
    ) -> Result<Self, ApiError> {
        let data = Slot::Pending {
            uid,
            id,
            kind: KIND,
        }
        .open(&state.crypt, conn, record)
        .await
        .map_err(|_| pending::missing_key())?;
        serde_json::from_str(&data).map_err(ApiError::internal)
    }
}

// The indexed network key must not expose an address. The human-readable
// place is coarser and stays inside the sealed ten-minute request.
fn network(pepper: &[u8], addr: IpAddr) -> String {
    codes::user_code_key(pepper, &format!("network:{}", budget::wide(addr)))
}
fn place(addr: IpAddr) -> String {
    match addr.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            format!("{a}.{b}.x.x")
        }
        IpAddr::V6(ip) => {
            let [a, b, c, ..] = ip.segments();
            format!("{a:x}:{b:x}:{c:x}:x")
        }
    }
}

async fn authenticate(
    state: &AppState,
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    fields: &Fields,
) -> Result<Option<Client>, Problem> {
    if fields.value("client_id") != FIRST_PARTY {
        let client = client::authenticate(state, peer, headers, fields).await?;
        if client.paused || !client.grants("device_code") {
            return Err(Problem::new(
                "unauthorized_client",
                "This application cannot use that flow",
            ));
        }
        return Ok(Some(client));
    }
    if headers.contains_key(header::AUTHORIZATION)
        || !fields.only(&["client_id", "grant_type", "scope", "device_code"])
    {
        return Err(Problem::client());
    }
    let addr = client::address(state, peer, headers);
    client::group_budget(state, &format!("{FIRST_PARTY}:{}", budget::group(addr))).await?;
    if Settings::cached(&state.db).await.device_sign_in == DeviceSignIn::Off {
        return Err(Problem::new(
            "access_denied",
            "Signing in from another device is off",
        ));
    }
    Ok(None)
}

async fn capacity(
    conn: &mut AnyConnection,
    client: &str,
    group: &str,
    now: i64,
) -> Result<(), Problem> {
    // Serialize the count and insert across issuer copies. SQLite already
    // holds the write lock. This lock never spans authentication or polling.
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind("oauth-device-codes")
            .execute(&mut *conn)
            .await?;
    }
    let (by_group, by_client, total): (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(CASE WHEN app_id=$1 AND device_group=$2 THEN 1 END),
        COUNT(CASE WHEN app_id=$1 THEN 1 END),COUNT(*)
        FROM auth_pending WHERE kind='device' AND expires_at>$3",
    )
    .bind(client)
    .bind(group)
    .bind(now)
    .fetch_one(conn)
    .await?;
    let result = limits::device_code_allowed(LiveDeviceCodes {
        client_group: by_group as u32,
        client: by_client as u32,
        total: total as u32,
    });
    match result {
        Take::Ok => Ok(()),
        Take::Rate | Take::Capacity => {
            let mut problem = Problem::slow(
                Duration::from_secs(INTERVAL as u64),
                result == Take::Capacity,
            );
            problem.error = if result == Take::Rate {
                "rate"
            } else {
                "capacity"
            };
            Err(problem)
        }
    }
}

async fn start(
    state: &AppState,
    issuer: String,
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    fields: &Fields,
) -> Result<DeviceAuthorization, Problem> {
    let client = authenticate(state, peer, headers, fields).await?;
    let scope = fields.value("scope");
    let (id, rev, scopes) = if let Some(ref client) = client {
        let scopes = requested_scopes(client, scope)?;
        if !device::device_scopes_ok(&scopes)
            || (scopes.iter().any(|s| s == "offline_access") && !client.grants("refresh_token"))
        {
            return Err(Problem::new(
                "invalid_scope",
                "This permission is unavailable for device sign-in",
            ));
        }
        (client.id.as_str(), client.rev, scopes)
    } else {
        if scope != "session" {
            return Err(Problem::new(
                "invalid_scope",
                "Request only an RChat session",
            ));
        }
        (FIRST_PARTY, 0, vec!["session".to_owned()])
    };
    let addr = client::address(state, peer, headers);
    let pepper = Zeroizing::new(db::pepper(&state.db).await?);
    let group = codes::user_code_key(&pepper, &format!("group:{}", budget::group(addr)));
    let sealer = Sealer::of(&state.db).await.map_err(|_| Problem::server())?;
    let started = state.clock.unix();
    let verification_uri = device::verification_uris(&issuer).verification_uri;
    let data = Request {
        issuer,
        client: id.to_owned(),
        rev,
        scopes,
        label: db::session_records::client_label(headers),
        place: place(addr),
        network: network(&pepper, addr),
        started,
        next_poll: started + INTERVAL,
        interval: INTERVAL,
        decision: Decision::Waiting,
    };
    let device_code = codes::new_secret(SecretKind::Device);
    let key = db::secret_key(&device_code);
    let sealed = data.seal(&sealer, &key, 0)?;
    let mut tx = db::begin_write(&state.db).await?;
    capacity(&mut tx, id, &group, started).await?;
    for _ in 0..5 {
        let user_code = codes::new_user_code();
        let lookup = codes::user_code_key(
            &pepper,
            &codes::clean_user_code(&user_code).ok_or_else(Problem::server)?,
        );
        let inserted=sqlx::query(
            "INSERT INTO auth_pending(id,kind,uid,app_id,lookup,device_group,data_sealed,created_at,expires_at)
            VALUES($1,'device',0,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING")
            .bind(&key).bind(id).bind(lookup).bind(&group).bind(&sealed).bind(started).bind(started+LIFE)
            .execute(&mut *tx).await?.rows_affected();
        if inserted == 1 {
            tx.commit().await?;
            return Ok(DeviceAuthorization {
                device_code,
                user_code,
                verification_uri,
                expires_in: LIFE,
                interval: INTERVAL,
            });
        }
    }
    Err(Problem::server())
}

/// Start a sign-in on another device
///
/// Send client_id and scope in a URL-encoded form. Confidential clients
/// authenticate as at the token endpoint. Display the user code separately
/// from the verification URI. Never put a code in a link or QR code.
#[utoipa::path(post,path="/oauth/device_authorization",tag="Applications",request_body(content=Object,content_type="application/x-www-form-urlencoded"),responses(
    (status=200,body=DeviceAuthorization,description="Ten-minute request and polling interval"),
    (status=400,body=Problem,description="Invalid request or permissions"),
    (status=401,body=Problem,description="Client authentication failed"),
    (status=404,body=ApiErrorBody,description="The issuer is unavailable"),
    (status=429,body=Problem,description="Too many outstanding codes")
),security(()))]
pub(crate) async fn device_authorization(
    State(state): State<AppState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    input: Result<RawForm, RawFormRejection>,
) -> Result<Response, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let result = async {
        let fields = authorize::form(input)?;
        start(&state, issuer, peer, &headers, &fields).await
    }
    .await;
    Ok(client::private(result.map(Json).into_response()))
}
