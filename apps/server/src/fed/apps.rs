//! Only signed calls carry link state. An ordinary unary reply is a transport
//! receipt and can never supply a description, grant consent or unlock data.
//! Record deliveries need a fresh, signed approval at both ends.
use super::{hello, incoming, outgoing, peers};
use crate::{
    api::{ApiError, Settings, SettingsExt, access::not_found, apps::links::remote},
    state::AppState,
};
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
    apps::{link_payload, link_statement},
    call::{Origin, Ports},
    levels::Service,
    pb,
};
use serde::{Deserialize, Serialize};
use sqlx::AnyConnection;

const MAX_BODY: usize = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Step {
    Offer,
    Describe,
    Accept,
    Pause,
    Send,
    End,
}

impl Step {
    pub(crate) fn stopped(self) -> bool {
        matches!(self, Self::Pause | Self::End)
    }
}

// Each signed method owns its protobuf types, even when their fields
// currently match. Keep the route and both codecs in the same dispatch.
macro_rules! link_methods {
    ($($step:ident => $request:ident, $response:ident);+ $(;)?) => {
        impl Step {
            const ALL: [Step; 6] = [$(Self::$step),+];

            fn method(self) -> &'static str {
                match self {
                    $(Self::$step => concat!("/rchat.fed.v1.LinksService/", stringify!($step))),+
                }
            }

            fn encode(self, statement: Vec<u8>) -> Option<Vec<u8>> {
                use pb::Ranged;
                match self {
                    $(Self::$step => {
                        let request = pb::$request { statement };
                        (request.in_range() && request.encoded_len() <= MAX_BODY)
                            .then(|| request.encode_to_vec())
                    }),+
                }
            }

            fn statement(self, body: &[u8]) -> Result<Vec<u8>, pb::Malformed> {
                match self {
                    $(Self::$step => Ok(pb::decode_ranged::<pb::$request>(body, MAX_BODY)?.statement)),+
                }
            }

            fn receipt(self) -> Vec<u8> {
                match self {
                    $(Self::$step => pb::$response { received: true }.encode_to_vec()),+
                }
            }

            fn received(self, body: &[u8]) -> bool {
                match self {
                    $(Self::$step => pb::decode::<pb::$response>(body, 64).is_ok_and(|r| r.received)),+
                }
            }
        }
    };
}

link_methods! {
    Offer => LinksServiceOfferRequest, LinksServiceOfferResponse;
    Describe => LinksServiceDescribeRequest, LinksServiceDescribeResponse;
    Accept => LinksServiceAcceptRequest, LinksServiceAcceptResponse;
    Pause => LinksServicePauseRequest, LinksServicePauseResponse;
    Send => LinksServiceSendRequest, LinksServiceSendResponse;
    End => LinksServiceEndRequest, LinksServiceEndResponse;
}

pub(crate) fn available(state: &AppState, settings: &Settings) -> bool {
    settings.fed
        && settings.app_links
        && settings.workspace_apps
        && hello::local(state).is_some()
        && Step::ALL.iter().all(|s| {
            Service::of_method(s.method()).is_some_and(|svc| svc.listed_by(peers::local_caps()))
        })
}

pub(crate) fn origin(state: &AppState, raw: &str) -> Result<Origin, ApiError> {
    let origin = Origin::accept(raw, &Ports::Any).map_err(|_| not_found())?;
    if state.instance.verifier.accept(raw).is_err()
        || state
            .instance
            .public_url
            .as_ref()
            .is_none_or(|u| u.origin().ascii_serialization() == raw)
    {
        return Err(not_found());
    }
    Ok(origin)
}

// This is stricter than general federation. An open site must still have
// explicitly allowed and negotiated with this exact, current instance.
pub(super) fn permitted(row: &peers::Record) -> Option<&str> {
    if !row.allowed
        || !row.negotiated
        || row.health.blocked.is_some()
        || row.health.pending_keys.is_some()
    {
        return None;
    }
    row.health.id.as_deref().filter(|id| !id.is_empty())
}

pub(crate) async fn identity(conn: &mut AnyConnection, peer: &Origin) -> Result<String, ApiError> {
    let raw: String = sqlx::query_scalar("SELECT record FROM fed_hosts WHERE host=$1")
        .bind(peer.authority())
        .fetch_optional(conn)
        .await?
        .ok_or_else(not_found)?;
    let row = peers::Record::decode(peer.authority(), &raw)?;
    permitted(&row).map(str::to_owned).ok_or_else(not_found)
}

pub(crate) fn protocol_routes() -> Router<AppState> {
    let mut router = Router::new();
    for step in Step::ALL {
        router = router.route(
            &format!("/fed{}", step.method()),
            post(
                move |State(state): State<AppState>, headers: HeaderMap, body: Bytes| async move {
                    receive(&state, &headers, &body, step).await
                },
            ),
        );
    }
    router
}

async fn receive(state: &AppState, headers: &HeaderMap, body: &[u8], step: Step) -> Response {
    let peer = match incoming::authorize(state, headers, body, step.method()).await {
        Ok(peer) => peer,
        Err(error) => return error,
    };
    let Some(statement) = step
        .statement(body)
        .ok()
        .and_then(|bytes| link_statement(step == Step::Send, bytes))
    else {
        return incoming::invalid(state, &peer, headers, step.method()).await;
    };
    let settings = Settings::cached(&state.db).await;
    if !available(state, &settings) {
        return StatusCode::FORBIDDEN.into_response();
    }
    // Use the same receipt for a blind, unmatched offer and a matched one.
    // Actual pairing is only demonstrated by a signed reciprocal call.
    match remote::receive(state, &peer, step, &statement).await {
        Ok(()) => (),
        Err(e) if e.status() == StatusCode::NOT_FOUND => (),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    (
        [(header::CONTENT_TYPE, "application/proto")],
        step.receipt(),
    )
        .into_response()
}

pub(crate) async fn send(
    state: &AppState,
    peer: &Origin,
    instance: &str,
    step: Step,
    statement: Vec<u8>,
) -> Result<(), ApiError> {
    let settings = Settings::cached(&state.db).await;
    let row = peers::read(&state.db, peer.authority())
        .await?
        .ok_or_else(not_found)?;
    if !available(state, &settings) || permitted(&row) != Some(instance) {
        return Err(not_found());
    }
    let Some(request) = link_payload(row.payload("apps.links"), step == Step::Send, statement)
        .and_then(|statement| step.encode(statement))
    else {
        return Err(ApiError::invalid(
            "The link description is too large.",
            "name",
        ));
    };
    let failed = || {
        ApiError::unavailable_at(
            StatusCode::SERVICE_UNAVAILABLE,
            "The decision was saved here. Retry to notify the other instance.",
        )
    };
    let body = outgoing::pinned_call(state, peer, step.method(), request, 64, Some(instance))
        .await
        .map_err(|_| failed())?;
    if !step.received(&body) {
        return Err(failed());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) async fn introduce_for_link_test(a: &AppState, b: &AppState) -> rchat_fed::call::Signer {
    for (local, other) in [(a, b), (b, a)] {
        let site = hello::local(other).unwrap();
        let origin = Origin::accept(&site.origin, &Ports::Any).unwrap();
        peers::change(&local.db, &origin, local.clock.unix(), |row| {
            row.allowed = true
        })
        .await
        .unwrap();
    }
    super::tests::introduce(a, b).await
}

#[cfg(test)]
mod tests;
