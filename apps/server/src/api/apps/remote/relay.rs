//! Caller side of the apps service. A browser supplies the home origin, app
//! number and operation inputs. The local bearer session owns the remote
//! session and its renewable lease. Neither token crosses the browser API.

use axum::{
    Json,
    extract::{Path, State},
};
use rchat_fed::call::{Origin, Ports};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use utoipa::ToSchema;

use crate::{
    api::{
        self, ApiError, Settings, SettingsExt, access::not_found, apps::Tx, reauth::AuthedSession,
    },
    db::{self, User},
    fed::app_members::{self as transport, Method},
    state::AppState,
};

mod store;
#[cfg(test)]
mod tests;
mod wire;

/// One call to an app hosted on an approved instance.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteAppCall {
    /// Exact HTTPS origin, including a non-default port.
    origin: String,
    /// Installation number at the home instance.
    app: i64,
    /// Method-specific arguments. Omit for Open or a first signal poll.
    #[serde(default = "empty")]
    #[schema(value_type = Object)]
    input: Value,
}

fn empty() -> Value {
    json!({})
}

/// Fetch the current visible page. An invalidation carries no record identifiers.
#[derive(Serialize, ToSchema)]
pub struct RemoteAppPush {
    /// Always true. Multiple changes coalesce into one refresh.
    reload: bool,
}

/// The app's member projection and the local lease deadline.
#[derive(Serialize, ToSchema)]
pub struct RemoteAppReply {
    /// Result of the selected operation at the app's home.
    #[schema(value_type = Object)]
    data: Value,
    /// Renew with Subscribe before this Unix time in milliseconds.
    expires_at: i64,
    /// Pending invalidations, consumed only on a successful Subscribe.
    pushes: Vec<RemoteAppPush>,
}

#[derive(Clone, PartialEq, Eq)]
struct Login {
    // Database session key (never the bearer secret).
    key: String,
    uid: i64,
    born: i64,
}

#[derive(Clone, PartialEq, Eq)]
struct Route {
    login: Login,
    peer: Origin,
    instance: String,
    member: String,
    app: i64,
}

async fn enabled(state: &AppState) -> Result<(), ApiError> {
    let settings = Settings::cached(&state.db).await;
    if !super::enabled(&settings) {
        return Err(not_found());
    }
    Ok(())
}

impl Login {
    // Use the session resolver's profile, domain, age, idle and suspension
    // checks also for pushes, which have no HTTP login extractor. Do not
    // touch the session's idle timer on receipt of a federation notification.
    async fn user(&self, state: &AppState) -> Result<User, ApiError> {
        let now = state.clock.unix();
        let row = api::session_row(
            &db::writer(&state.db),
            &state.limits,
            now,
            "t.token",
            &self.key,
        )
        .await?
        .ok_or_else(not_found)?;
        let user = User::from_row(&row)?;
        if self.uid <= 0
            || user.uid != self.uid
            || row.try_get::<i64, _>("session_created_at")? != self.born
            || api::restricted(&state.db, &user, now).await
        {
            return Err(not_found());
        }
        api::two_factor::requirements::check_session(state, &user, &self.key).await?;
        Ok(user)
    }

    async fn authorize(
        &self,
        state: &AppState,
        peer: &Origin,
        app: i64,
    ) -> Result<(Route, Tx), ApiError> {
        enabled(state).await?;
        let user = self.user(state).await?;
        let local = state
            .instance
            .public_url
            .as_ref()
            .ok_or_else(not_found)?
            .origin()
            .ascii_serialization();
        let local = Origin::accept(&local, &Ports::Any).map_err(|_| not_found())?;
        let member = format!("{}@{}", user.username, local.authority());
        if !super::permit::qualified(&member, &local) {
            return Err(not_found());
        }
        let mut tx = db::begin_write(&state.db).await?;
        let (born_after, used_after) = state.limits.session_cutoffs(state.clock.unix());
        let lock = if db::is_sqlite(&state.db) {
            ""
        } else {
            " FOR SHARE OF u,t"
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT 1 FROM tokens t JOIN users u ON t.username=u.username
             WHERE t.token=$1 AND u.uid=$2 AND t.created_at=$3 AND u.username=$4
             AND t.created_at >= $5 AND (t.created_at >= $6 OR t.last_used_at >= $6)
             AND u.suspended_at IS NULL AND u.password_hash<>'!purging'{lock}"
        )))
        .bind(&self.key)
        .bind(self.uid)
        .bind(self.born)
        .bind(&user.username)
        .bind(born_after)
        .bind(used_after)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
        let instance = transport::identity(&mut tx, peer).await?;
        if !super::permit::instance_id(&instance) {
            return Err(not_found());
        }
        Ok((
            Route {
                login: self.clone(),
                peer: peer.clone(),
                instance,
                member,
                app,
            },
            tx,
        ))
    }
}

impl Route {
    async fn recheck(&self, state: &AppState) -> Result<Tx, ApiError> {
        let (current, tx) = self.login.authorize(state, &self.peer, self.app).await?;
        if current != *self {
            return Err(not_found());
        }
        Ok(tx)
    }

    async fn send(
        &self,
        state: &AppState,
        method: Method,
        session: &str,
        lease: Option<&str>,
        input: Value,
    ) -> Result<wire::Response, ApiError> {
        let request = wire::request(&self.member, self.app, session, lease, input)?;
        let reply = transport::send(state, &self.peer, &self.instance, method, request).await?;
        wire::response(method, self.app, reply)
    }
}

/// Call an app on another instance as the signed-in member.
///
/// Use open first. It reads the app and establishes a five-minute subscription.
/// Use subscribe to renew and receive pending changes. Each sign-in is separate.
#[utoipa::path(post, path="/api/v1/apps/remote/{method}", tag="Apps", operation_id="remote_app_call",
    params(("method"=String,Path,description="open, page, write, run, signal, doc_state, doc_edit or subscribe")),
    request_body=RemoteAppCall,
    responses(
        (status=200,description="Member result and subscription deadline",body=RemoteAppReply),
        (status=400,description="Invalid operation input",body=crate::api::ApiErrorBody),
        (status=401,description="Sign in first",body=crate::api::ApiErrorBody),
        (status=404,description="App, instance or subscription unavailable",body=crate::api::ApiErrorBody),
        (status=413,description="Request exceeds 1 MiB",body=crate::api::ApiErrorBody),
        (status=503,description="Could not confirm the remote result",body=crate::api::ApiErrorBody)
    ),security(("bearer"=[])))]
pub(crate) async fn remote_app_call(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(name): Path<String>,
    Json(body): Json<RemoteAppCall>,
) -> Result<Json<RemoteAppReply>, ApiError> {
    if session.user.principal.grant().is_some()
        || session.user.uid <= 0
        || !(1..=wire::MAX_APP).contains(&body.app)
    {
        return Err(not_found());
    }
    let login = Login {
        key: db::secret_key(&session.token),
        uid: session.user.uid,
        born: session.created_at,
    };
    drop(session);
    enabled(&state).await?;
    let method = wire::method(&name, &body.input)?;
    let peer = transport::origin(&state, &body.origin).ok_or_else(not_found)?;
    let pepper = db::pepper(&state.db).await?;
    let (route, mut tx) = login.authorize(&state, &peer, body.app).await?;

    // Never hold a database connection over a network call. Open returns
    // only a description. Subscribe separately for the same fresh session.
    let (lease, reply, opened) = if method == Method::Open {
        tx.commit().await?;
        let session = hex::encode(rchat_crypto::random::array::<32>().map_err(ApiError::internal)?);
        let opened = route
            .send(&state, Method::Open, &session, None, body.input)
            .await?;
        let mut tx = route.recheck(&state).await?;
        let lease = route
            .reserve(&mut tx, session, state.clock.unix_ms())
            .await?;
        tx.commit().await?;
        let sub = route
            .send(&state, Method::Subscribe, &lease.session, None, empty())
            .await?;
        (lease, sub, Some(opened.data))
    } else {
        let lease = route.current(&mut tx, state.clock.unix_ms()).await?;
        let token = lease.token(&pepper, &route)?;
        tx.commit().await?;
        let reply = route
            .send(&state, method, &lease.session, Some(&token), body.input)
            .await?;
        (lease, reply, None)
    };

    let mut tx = route.recheck(&state).await?;
    let now = state.clock.unix_ms();
    let mut pushes = Vec::new();
    let expires_at = if matches!(method, Method::Open | Method::Subscribe) {
        let next = lease.rotate(&pepper, &route, &reply, now)?;
        if route.replace(&mut tx, &lease, &next, now).await? {
            pushes.push(RemoteAppPush { reload: true });
        }
        next.expires_at
    } else {
        let current = route.current(&mut tx, now).await?;
        if current != lease {
            return Err(not_found());
        }
        current.expires_at
    };
    tx.commit().await?;
    Ok(Json(RemoteAppReply {
        data: opened.unwrap_or(reply.data),
        expires_at,
        pushes,
    }))
}

/// Only the verified federation transport calls this entry. A push must match
/// a live login and its current lease. Revocation also works after logout.
pub(crate) async fn incoming(
    state: &AppState,
    peer: &Origin,
    instance: &str,
    method: Method,
    request: Value,
) -> Result<Value, ApiError> {
    let notice = wire::notice(method, request)?;
    enabled(state).await?;
    if transport::origin(state, peer.as_str()).as_ref() != Some(peer) {
        return Err(not_found());
    }
    let login = {
        let mut conn = db::writer(&state.db).acquire().await?;
        if transport::identity(&mut conn, peer).await? != instance {
            return Err(not_found());
        }
        if method == Method::Revoked {
            store::revoke(&mut conn, peer, instance, &notice).await?;
            return Ok(json!({"ok":true}));
        }
        store::recipient(&mut conn, peer, instance, &notice, state.clock.unix_ms()).await?
    };
    let pepper = db::pepper(&state.db).await?;
    let (route, mut tx) = login.authorize(state, peer, notice.app).await?;
    if route.instance != instance || route.member != notice.member {
        return Err(not_found());
    }
    route
        .push(&mut tx, &notice, &pepper, state.clock.unix_ms())
        .await?;
    tx.commit().await?;
    Ok(json!({"ok":true}))
}
