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
pub(crate) use rchat_fed::apps::Method;
use rchat_fed::{
    apps::{AUTH, RESPONSE},
    call::{Call, Envelope, Origin, Ports, sign_call},
};
use serde_json::Value;
use sqlx::AnyConnection;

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
    let Some((nonce, format, request)) = method.read(body) else {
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
    let Some(payload) = method.reply_payload(format, &value) else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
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
    let row = peers::read(&state.db, peer.authority())
        .await?
        .filter(|row| apps::permitted(row) == Some(instance))
        .ok_or_else(not_found)?;
    let payload = method
        .encode(nonce, row.payload("apps"), &request)
        .ok_or_else(|| ApiError::invalid("Keep the request within 1 MiB.", "input"))?;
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
    let (authorization, payload) = method.unpack(body).ok_or_else(unavailable)?;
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
    method.read_reply(&payload).ok_or_else(unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::test_util::{done, temp_state},
        instance::Instance,
    };
    use rchat_fed::negotiate::Payload;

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
        let value =
            serde_json::json!({"data":{"signals":[]}, "lease":"granted", "expires_at":now + 60});
        let payload = method.reply_payload(Payload::Protobuf, &value).unwrap();
        assert_eq!(Payload::detect(&payload), Payload::Protobuf);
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
        // Even a valid level-1 projection of the same answer has different signed bytes.
        let changed = method.answer(
            answer.authorization,
            method.reply_payload(Payload::Json, &value).unwrap(),
        );
        assert!(checked(&row, audience, method, nonce, &changed, now).is_err());
        row.health.id = Some("a replacement".to_owned());
        assert!(checked(&row, audience, method, nonce, &wire, now).is_err());
        done(member, mp).await;
        done(home, hp).await;
    }
}
