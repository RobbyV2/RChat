//! Signed calls issued by the member's instance and by the app's home.
//! A response carries its own envelope tied to an unpredictable per-request
//! nonce. It is never accepted as a new call or as another session's lease.
use super::{apps, hello, incoming, outgoing, peers};
use crate::{
    api::{ApiError, Settings, SettingsExt as _, access::not_found, apps::remote},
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
    call::{Call, Envelope, Origin, Ports, sign_call},
    pb,
};
use serde_json::Value;
use sqlx::AnyConnection;

const REQUEST: usize = 1024 * 1024;
const RESPONSE: usize = 2 * REQUEST;
const AUTH: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Method {
    Open,
    Page,
    Write,
    Run,
    Signal,
    DocState,
    DocEdit,
    Subscribe,
    Push,
    Revoked,
}

fn unavailable() -> ApiError {
    ApiError::unavailable_at(
        StatusCode::SERVICE_UNAVAILABLE,
        "The other instance could not confirm this app request.",
    )
}

pub(crate) fn origin(state: &AppState, raw: &str) -> Option<Origin> {
    apps::origin(state, raw).ok()
}

pub(crate) async fn identity(conn: &mut AnyConnection, peer: &Origin) -> Result<String, ApiError> {
    apps::identity(conn, peer).await
}

async fn enabled(state: &AppState) -> bool {
    let settings = Settings::cached(&state.db).await;
    settings.fed && settings.workspace_apps && settings.apps_remote
}

macro_rules! calls {
    ($($method:ident => $request:ident, $response:ident);+ $(;)?) => {
        impl Method {
            const ALL: &'static [Self] = &[$(Self::$method),+];

            fn path(self) -> &'static str {
                match self {
                    $(Self::$method => concat!("/rchat.fed.v1.AppsService/",stringify!($method))),+
                }
            }

            fn reply_path(self) -> &'static str {
                // Never a routable call. A reply signature therefore cannot
                // authorize a request with the same JSON and nonce.
                match self {
                    $(Self::$method => concat!("/rchat.fed.v1.AppsService/",stringify!($method),"/Reply")),+
                }
            }

            fn encode(self, nonce: [u8;16], payload:Vec<u8>) -> Result<Vec<u8>,ApiError> {
                if payload.is_empty() || payload.len() > REQUEST {
                    return Err(ApiError::invalid("Keep the request within 1 MiB.", "input"));
                }
                Ok(match self {
                    $(Self::$method => pb::$request { nonce:nonce.to_vec(), payload }.encode_to_vec()),+
                })
            }

            fn read(self, body:&[u8]) -> Option<([u8;16],Value)> {
                let (nonce, payload) = match self {
                    $(Self::$method => {
                        let msg = pb::decode::<pb::$request>(body,REQUEST + 64).ok()?;
                        (msg.nonce,msg.payload)
                    }),+
                };
                if payload.len() > REQUEST {return None}
                let request:Value = serde_json::from_slice(&payload).ok()?;
                request.is_object().then_some((nonce.try_into().ok()?,request))
            }

            fn answer(self, authorization:String, payload:Vec<u8>) -> Vec<u8> {
                match self {
                    $(Self::$method => pb::$response { authorization, payload }.encode_to_vec()),+
                }
            }

            fn unpack(self, body:&[u8]) -> Result<(String,Vec<u8>),ApiError> {
                let (authorization,payload) = match self {
                    $(Self::$method => {
                        let msg = pb::decode::<pb::$response>(body, RESPONSE + AUTH + 64).map_err(|_| unavailable())?;
                        (msg.authorization,msg.payload)
                    }),+
                };
                if authorization.is_empty() || authorization.len() > AUTH || payload.is_empty() || payload.len() > RESPONSE {
                    return Err(unavailable());
                }
                Ok((authorization,payload))
            }
        }
    };
}
calls! {
    Open => AppsServiceOpenRequest, AppsServiceOpenResponse;
    Page => AppsServicePageRequest, AppsServicePageResponse;
    Write => AppsServiceWriteRequest, AppsServiceWriteResponse;
    Run => AppsServiceRunRequest, AppsServiceRunResponse;
    Signal => AppsServiceSignalRequest, AppsServiceSignalResponse;
    DocState => AppsServiceDocStateRequest, AppsServiceDocStateResponse;
    DocEdit => AppsServiceDocEditRequest, AppsServiceDocEditResponse;
    Subscribe => AppsServiceSubscribeRequest, AppsServiceSubscribeResponse;
    Push => AppsServicePushRequest, AppsServicePushResponse;
    Revoked => AppsServiceRevokedRequest, AppsServiceRevokedResponse;
}

pub(super) fn protocol_routes() -> Router<AppState> {
    let mut router = Router::new();
    for &method in Method::ALL {
        router = router.route(
            &format!("/fed{}", method.path()),
            post(
                move |State(state): State<AppState>, headers: HeaderMap, body: Bytes| async move {
                    receive(&state, &headers, &body, method).await
                },
            ),
        );
    }
    router
}

async fn receive(state: &AppState, headers: &HeaderMap, body: &[u8], method: Method) -> Response {
    let peer = match incoming::authorize(state, headers, body, method.path()).await {
        Ok(peer) => peer,
        Err(error) => return error,
    };
    let Some((nonce, request)) = method.read(body) else {
        return incoming::invalid(state, &peer, headers, method.path()).await;
    };
    let Some(local) = hello::local(state) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    // Use the identity on this verified envelope. A later Hello must never
    // reassign this call to a replacement instance under the same hostname.
    let Ok(env) = Envelope::read(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok()),
        &Ports::Any,
        &local.origin,
    ) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if !enabled(state).await {
        return StatusCode::FORBIDDEN.into_response();
    }
    let instance = &env.head().instance_id;
    let result = match method {
        Method::Push | Method::Revoked => {
            remote::relay::incoming(state, &peer, instance, method, request).await
        }
        _ => remote::home::call(state, &peer, instance, method, request).await,
    };
    let value = match result {
        Ok(value) => value,
        Err(e) if e.failed() => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let Ok(payload) = serde_json::to_vec(&value) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if payload.len() > RESPONSE {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let signed = sign_call(
        &hello::signer(state, &local),
        &Call {
            method: method.reply_path(),
            aud: peer.as_str(),
            now: state.clock.unix(),
            jti: nonce,
            stamp: &[],
            body: &payload,
        },
    );
    (
        [(header::CONTENT_TYPE, "application/proto")],
        method.answer(signed.authorization, payload),
    )
        .into_response()
}

pub(crate) async fn send(
    state: &AppState,
    peer: &Origin,
    instance: &str,
    method: Method,
    request: Value,
) -> Result<Value, ApiError> {
    if !enabled(state).await || !request.is_object() {
        return Err(not_found());
    }
    let local = hello::local(state).ok_or_else(not_found)?;
    let nonce = rchat_crypto::random::array::<16>().map_err(ApiError::internal)?;
    let payload = method.encode(
        nonce,
        serde_json::to_vec(&request).map_err(ApiError::internal)?,
    )?;
    let body = outgoing::pinned_call(
        state,
        peer,
        method.path(),
        payload,
        RESPONSE + AUTH + 64,
        Some(instance),
    )
    .await
    .map_err(|_| unavailable())?;
    let row = peers::read(&state.db, peer.authority())
        .await?
        .ok_or_else(not_found)?;
    if !enabled(state).await || apps::permitted(&row) != Some(instance) {
        return Err(not_found());
    }
    checked(
        &row,
        &local.origin,
        method,
        nonce,
        &body,
        state.clock.unix(),
    )
}

fn checked(
    row: &peers::Record,
    audience: &str,
    method: Method,
    nonce: [u8; 16],
    body: &[u8],
    now: i64,
) -> Result<Value, ApiError> {
    let (authorization, payload) = method.unpack(body)?;
    let env =
        Envelope::read(Some(&authorization), &Ports::Any, audience).map_err(|_| unavailable())?;
    let h = env.head();
    if env.issuer().authority() != row.health.host
        || apps::permitted(row) != Some(h.instance_id.as_str())
        || h.jti != nonce
        || h.hello_rev != row.health.hello_rev
        || !row.current(&h.kid)
    {
        return Err(unavailable());
    }
    let now = now.saturating_add(row.health.skew.clamp(-300, 300));
    env.check(method.reply_path(), &payload, now)
        .map_err(|_| unavailable())?;
    env.check_signature(&row.keys())
        .map_err(|_| unavailable())?;
    let value: Value = serde_json::from_slice(&payload).map_err(|_| unavailable())?;
    if !value.is_object() {
        return Err(unavailable());
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::test_util::{done, temp_state},
        instance::Instance,
    };
    use rchat_fed::levels::Service;

    #[test]
    fn only_calls_are_routable_and_each_codec_checks_bounds() {
        for &method in Method::ALL {
            assert_eq!(Service::of_method(method.path()), Some(Service::Apps));
            assert_eq!(Service::of_method(method.reply_path()), None);
            let bytes = method.encode([9; 16], br#"{"app":42}"#.to_vec()).unwrap();
            let (nonce, value) = method.read(&bytes).unwrap();
            assert_eq!(nonce, [9; 16]);
            assert_eq!(value["app"], 42);
            assert!(method.read(&[]).is_none());
            assert!(
                method
                    .read(&method.encode([1; 16], b"null".to_vec()).unwrap())
                    .is_none()
            );
            assert!(method.encode([0; 16], vec![0; REQUEST + 1]).is_err());
            assert!(
                method
                    .unpack(&method.answer(String::new(), b"{}".to_vec()))
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn a_signed_lease_reply_is_bound_to_its_method_peer_and_exact_request() {
        let (member, mp) = temp_state("member_reply_holder").await;
        let (home, hp) = temp_state("member_reply_home").await;
        let member = member.with_instance(Instance::ephemeral_at("https://member.example"));
        let home = home.with_instance(Instance::ephemeral_at("https://home.example"));
        let signer = crate::fed::tests::introduce(&home, &member).await;
        let mut row = peers::read(&member.db, "home.example")
            .await
            .unwrap()
            .unwrap();
        let method = Method::Subscribe;
        let audience = "https://member.example";
        let now = home.clock.unix();
        let nonce = [8; 16];
        let payload = br#"{"lease":"granted"}"#.to_vec();
        let answer = sign_call(
            &signer,
            &Call {
                method: method.reply_path(),
                aud: audience,
                now,
                jti: nonce,
                stamp: &[],
                body: &payload,
            },
        );
        let wire = method.answer(answer.authorization.clone(), payload);
        row.allowed = false;
        assert!(checked(&row, audience, method, nonce, &wire, now).is_err());
        row.allowed = true;
        assert_eq!(
            checked(&row, audience, method, nonce, &wire, now).unwrap()["lease"],
            "granted"
        );
        assert!(checked(&row, audience, Method::Push, nonce, &wire, now).is_err());
        assert!(checked(&row, audience, method, [0; 16], &wire, now).is_err());
        assert!(checked(&row, "https://other.example", method, nonce, &wire, now).is_err());
        let changed = method.answer(answer.authorization, b"{}".to_vec());
        assert!(checked(&row, audience, method, nonce, &changed, now).is_err());
        row.health.id = Some("a replacement".to_owned());
        assert!(checked(&row, audience, method, nonce, &wire, now).is_err());
        done(member, mp).await;
        done(home, hp).await;
    }
}
