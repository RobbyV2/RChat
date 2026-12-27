//! Forward references with the reporter's consent. Only the authenticated
//! receiving instance can turn those references back into evidence.
mod cases;
mod evidence;
mod intake;
mod outbox;
#[cfg(test)]
mod tests;

pub(crate) use cases::*;
pub(super) use evidence::hold;
pub(crate) use outbox::{Forward, Source, deliver_due, sweep};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use prost::Message;
use rchat_fed::{
    limits::ranges::REPORT_IDS_MAX,
    pb::{self, ForwardRequest, ForwardResponse, ReportKind, ReportReason},
    reports::Taken,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{MAX_BODY, incoming, peers};
use crate::{
    api::{self, Settings, SettingsExt},
    db,
    state::AppState,
    ws::WsEvent,
};

pub(super) use rchat_fed::outbox::FORWARD as METHOD;
const DAY: i64 = 86_400;

pub(super) fn protocol_routes() -> Router<AppState> {
    Router::new().route(&format!("/fed{METHOD}"), post(receive))
}

pub(super) async fn enabled(state: &AppState) -> bool {
    Settings::cached(&state.db).await.fed_reports
}

/// Which messages to reference when forwarding a Letter report. Defaults to `message`.
#[derive(Clone, Copy, Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForwardScope {
    /// Reference only the reported message.
    #[default]
    Message,
    /// Include available earlier messages from the same author in this Letter.
    Earlier,
}

pub(crate) fn address(subject: &str) -> Option<(&str, &str)> {
    let (user, host) = subject.split_once('@')?;
    (api::names::could_be_username(user)
        && !user.chars().any(api::names::hidden_char)
        && user == user.trim().to_lowercase()
        && peers::origin(host)?.authority() == host)
        .then_some((user, host))
}

fn local_host(state: &AppState) -> Option<String> {
    let origin = state
        .instance
        .public_url
        .as_ref()?
        .origin()
        .ascii_serialization();
    Some(state.instance.host(&origin))
}

fn changed(state: &AppState, username: &str) {
    state.hub.broadcast(WsEvent::ReportsChanged {
        server: None,
        about: Some(username.to_owned()),
        channel: None,
    });
}

async fn receive(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let origin = match incoming::authorize(&state, &headers, &body, METHOD).await {
        Ok(origin) => origin,
        Err(error) => return error,
    };
    let Ok(req) = pb::decode_ranged::<ForwardRequest>(&body, MAX_BODY) else {
        return incoming::invalid(&state, &origin, &headers, METHOD).await;
    };
    let Some((username, host)) = address(&req.subject) else {
        return incoming::invalid(&state, &origin, &headers, METHOD).await;
    };
    if local_host(&state).as_deref() != Some(host) || !intake::valid(&req) {
        return incoming::invalid(&state, &origin, &headers, METHOD).await;
    }
    match intake::store(&state, origin.authority(), username, &req, &body).await {
        Ok(Taken::Stored) => changed(&state, username),
        Ok(Taken::Duplicate | Taken::Dropped) => {}
        Err(e) => {
            tracing::warn!(%e, "could not store a forwarded report");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    }
    (
        [(header::CONTENT_TYPE, "application/proto")],
        ForwardResponse { received: true }.encode_to_vec(),
    )
        .into_response()
}
