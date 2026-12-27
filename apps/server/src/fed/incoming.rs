//! The same signed call and directional gate protect each federation handler.
//! No failure before signature verification can count as a strike against a host.

#![allow(clippy::result_large_err)]

use std::sync::{LazyLock, Mutex};

use axum::{
    body::Bytes,
    extract::{Request, State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use prost::Message;
use rchat_fed::{
    call::{CallError, Envelope, HELLO_METHOD, Origin, Ports},
    connect::ConnectError,
    guard::{Fetch, FetchLimits, KeyFetchGuard},
    health::{self, Cause, Dir, Event, Gate, StrikeWhy, Why},
    hello::Peer,
    keys::KeySet,
    levels::{SEALED, Service},
    limits::{hello::HELLO_BYTES, stamp},
    pb::{self, Refusal, RefusalReason},
    stamp::StampSeen,
};

use super::{
    budgets::{self, Limited},
    hello,
    peers::{self, Record, local_caps},
};
use crate::{
    api::{Settings, SettingsExt, budget, instance::Peer as Address},
    db,
    state::AppState,
};

static GUARD: LazyLock<Mutex<(KeyFetchGuard, StampSeen)>> = LazyLock::new(Default::default);

/// Apply to the entire protocol router, including services added after Hello.
pub(super) async fn transport(
    State(state): State<AppState>,
    Address(ip): Address,
    request: Request,
    next: Next,
) -> Response {
    let mut response = if !Settings::cached(&state.db).await.fed {
        denied(CallError::Aud)
    } else if let Some(addr) = ip {
        let client = state.instance.proxy_trust.client(addr, request.headers());
        budget::with_client(client, request, next).await
    } else {
        next.run(request).await
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn charge(state: &AppState, origin: &Origin, service: Service) -> Result<(), Response> {
    let Err(limited) = budgets::inbound(state, origin.authority(), service).await else {
        return Ok(());
    };
    let now = state.clock.unix();
    let seconds = |wait: std::time::Duration| wait.as_secs_f64().ceil().max(1.0) as i64;
    let (mut response, wait) = match limited {
        Limited::Host(wait) => {
            let retry_after = seconds(wait);
            peers::change(&state.db, origin, now, |row| {
                row.apply(
                    Event::InLimited {
                        svc: service,
                        retry_after,
                        cause: Cause::Host,
                    },
                    now,
                );
            })
            .await
            .map_err(unavailable)?;
            (
                connect(ConnectError::new(
                    rchat_fed::connect::Code::ResourceExhausted,
                )),
                retry_after,
            )
        }
        Limited::Shared(wait) => {
            let wait = seconds(wait);
            (
                refuse(RefusalReason::Busy, Some(now.saturating_add(wait))),
                wait,
            )
        }
    };
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, wait.into());
    Err(response)
}

fn connect(error: ConnectError) -> Response {
    let status = StatusCode::from_u16(error.http()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        error.to_json(),
    )
        .into_response();
    if status == StatusCode::SERVICE_UNAVAILABLE {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("30"));
    }
    response
}

fn denied(error: CallError) -> Response {
    connect(ConnectError::for_call(error, stamp::WORK))
}

pub(super) async fn unknown_method(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(home) = state.instance.public_url.as_ref() else {
        return denied(CallError::Aud);
    };
    let envelope = Envelope::read(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        &Ports::Any,
        &home.origin().ascii_serialization(),
    );
    denied(envelope.err().unwrap_or(CallError::Unimplemented))
}

fn refuse(reason: RefusalReason, until: Option<i64>) -> Response {
    let refusal = Refusal {
        reason: reason as i32,
        until: until.unwrap_or_default(),
        ..Default::default()
    };
    connect(ConnectError::refused(refusal).expect("bounded refusal"))
}

fn check_gate(gate: Gate) -> Result<(), Response> {
    if let Gate::No { why, until } = gate {
        let reason = match why {
            Why::Blocked => RefusalReason::Refused,
            Why::Identity => RefusalReason::Identity,
            Why::Version => RefusalReason::Version,
            _ => RefusalReason::Paused,
        };
        Err(refuse(reason, until))
    } else {
        Ok(())
    }
}

fn unavailable(e: sqlx::Error) -> Response {
    tracing::warn!(%e,"could not read federation state");
    denied(CallError::Busy)
}

fn envelope(
    state: &AppState,
    headers: &HeaderMap,
    body: &[u8],
    method: &str,
) -> Result<Envelope, CallError> {
    let home = state
        .instance
        .public_url
        .as_ref()
        .ok_or(CallError::Aud)?
        .origin()
        .ascii_serialization();
    let envelope = Envelope::read(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok()),
        &Ports::Any,
        &home,
    )?;
    if envelope.issuer().as_str() == home {
        return Err(CallError::Iss);
    }
    state
        .instance
        .verifier
        .accept(envelope.issuer().as_str())
        .map_err(|error| match error {
            crate::identity::VerifyError::Port => CallError::Port,
            _ => CallError::Iss,
        })?;
    envelope.check(method, body, state.clock.unix())?;
    Ok(envelope)
}

fn fetch_allowed(
    state: &AppState,
    envelope: &Envelope,
    network: &str,
    known: bool,
    now: i64,
) -> Result<(), CallError> {
    let head = envelope.head();
    let mut guard = GUARD.lock().map_err(|_| CallError::Busy)?;
    let stamped = !head.stamp.is_empty()
        && rchat_fed::stamp::stamp_ok(head, state.limits.fed_stamp_work, stamp::PUZZLES)
        && guard.1.once(&URL_SAFE_NO_PAD.encode(&head.jti), now);
    match guard.0.hello(
        network,
        envelope.issuer().as_str(),
        stamped,
        known,
        now,
        FetchLimits {
            per_minute: state.limits.fed_key_fetches_per_minute,
            per_network_minute: state.limits.fed_key_fetches_per_network_minute,
            stamp_at: state.limits.fed_key_fetches_stamp_at,
        },
    ) {
        Fetch::Ok => Ok(()),
        Fetch::Busy => Err(CallError::Busy),
        Fetch::StampNeeded => Err(CallError::StampNeeded),
    }
}

async fn verify(state: &AppState, envelope: &Envelope, keys: &KeySet) -> Result<(), Response> {
    envelope.check_signature(keys).map_err(denied)?;
    if !peers::claim(&state.db, envelope.head(), state.clock.unix())
        .await
        .map_err(unavailable)?
    {
        return Err(denied(CallError::Replay));
    }
    Ok(())
}

pub(super) async fn receive_hello(
    state: &AppState,
    env: &Envelope,
    body: &[u8],
    keys: &KeySet,
    local: pb::Hello,
) -> Result<Response, Response> {
    verify(state, env, keys).await?;
    let origin = env.issuer();
    let now = state.clock.unix();
    let settings = Settings::cached(&state.db).await;
    charge(state, origin, Service::Core).await?;
    let other = match Peer::caller(env.head(), body, keys) {
        Ok(other) => other,
        Err(_) => return Err(malformed(state, origin, env.head(), Service::Core).await),
    };
    let row = peers::change(&state.db, origin, now, |r| {
        if r.health.blocked.is_none() && (!settings.fed_allowlist || r.allowed) {
            r.hello(other, keys, Dir::In, now);
        }
    })
    .await
    .map_err(unavailable)?;
    // Peers may present a different major. Answer Hello so they can display
    // the precise incompatibility while their service calls stay closed.
    if row.health.blocked.is_some() || (settings.fed_allowlist && !row.allowed) {
        return Err(refuse(RefusalReason::Refused, None));
    }
    if row.health.pending_keys.is_some() {
        return Err(refuse(RefusalReason::Identity, None));
    }
    check_gate(
        peers::sibling_gate(&state.db, &row, Service::Core, Dir::In, now)
            .await
            .map_err(unavailable)?,
    )?;
    if let Some(until) = health::halted_dir(&row.health, Dir::In, now) {
        return Err(refuse(RefusalReason::Paused, Some(until)));
    }
    let letters = letters_enabled(state, row.allowed).await?;
    let sealed = letters && crate::e2ee::on(&state.db).await;
    let reports = super::reports::enabled(state).await;
    let rooms = super::rooms::allowed(&state.db, origin, Dir::In)
        .await
        .unwrap_or(false);
    let policy = local
        .features
        .iter()
        .map(|f| {
            let allowed = match f.name.as_str() {
                SEALED | "letters.keys" => sealed,
                "letters" | "letters.files" => letters,
                "invites" => settings.fed_invites,
                "profiles" => settings.fed_profiles,
                "directory" => settings.fed_directory,
                "apps" => {
                    settings.fed && settings.workspace_apps && settings.apps_remote && row.allowed
                }
                "apps.links" => {
                    settings.fed && settings.workspace_apps && settings.app_links && row.allowed
                }
                "reports" => reports,
                // The peer can also be the holder sending a membership notice.
                "servers" => {
                    settings.fed_servers_in != rchat_wire::FedServerMode::Off
                        || settings.fed_servers_out != rchat_wire::FedServerMode::Off
                }
                "rooms" => rooms,
                _ => true,
            };
            pb::FeaturePolicy {
                name: f.name.clone(),
                policy: if allowed {
                    pb::Policy::Accepted
                } else {
                    pb::Policy::Refused
                } as i32,
            }
        })
        .collect();
    let signer = hello::signer(state, &local);
    let answer = rchat_fed::hello::answer(
        &signer,
        &env.head().jti,
        pb::HelloAnswer {
            callee: Some(local),
            policy,
            now,
        },
    );
    Ok((
        [(header::CONTENT_TYPE, "application/proto")],
        answer.encode_to_vec(),
    )
        .into_response())
}

pub(super) async fn handshake(
    State(state): State<AppState>,
    Address(ip): Address,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let Ok(body) = body else {
        return denied(CallError::Body);
    };
    if body.len() > HELLO_BYTES {
        return denied(CallError::Body);
    }
    let Some(local) = hello::local(&state) else {
        return denied(CallError::Aud);
    };
    let env = match envelope(&state, &headers, &body, HELLO_METHOD) {
        Ok(h) => h,
        Err(e) => return denied(e),
    };
    let remote = env.issuer();
    let row = match peers::read(&state.db, remote.authority()).await {
        Ok(r) => r,
        Err(e) => return unavailable(e),
    };
    let settings = Settings::cached(&state.db).await;
    if row.as_ref().is_some_and(|r| r.health.blocked.is_some())
        || (settings.fed_allowlist && !row.as_ref().is_some_and(|r| r.allowed))
    {
        return refuse(RefusalReason::Refused, None);
    }
    let network = ip
        .map(|addr| budget::wide(state.instance.proxy_trust.client(addr, &headers)).to_string())
        .unwrap_or_default();
    let cached = row.as_ref().map(Record::keys).unwrap_or_default();
    let known = !cached.is_empty();
    let now = state.clock.unix();
    // A returning caller can negotiate with cached keys during a transient
    // DNS or key-server outage. A rotation may announce a new secondary key
    // while still signing with the active key.
    let Ok(advertised) = pb::decode_ranged::<pb::HelloRequest>(&body, HELLO_BYTES) else {
        return connect(ConnectError::new(rchat_fed::connect::Code::InvalidArgument));
    };
    let Some(caller) = advertised.caller else {
        return denied(CallError::Header);
    };
    if !caller.call_kids.contains(&env.head().kid) {
        return denied(CallError::NotCallKey);
    }
    let keys = if caller.call_kids.iter().all(|kid| cached.contains_key(kid)) {
        cached
    } else {
        if let Err(e) = fetch_allowed(&state, &env, &network, known, now) {
            return connect(ConnectError::for_call(e, state.limits.fed_stamp_work));
        }
        let Some(keys) = hello::caller_keys(&state, remote).await else {
            return denied(CallError::Keys);
        };
        if keys.contains_key(&env.head().kid)
            && caller.call_kids.iter().any(|k| !keys.contains_key(k))
        {
            // During a rolling deployment one copy may publish the new key
            // before all copies serve its JWKS. Retry instead of a strike.
            return denied(CallError::Keys);
        }
        keys
    };
    let local = hello::for_peer(&state, remote.authority(), local);
    receive_hello(&state, &env, &body, &keys, local)
        .await
        .unwrap_or_else(|r| r)
}

async fn letters_enabled(state: &AppState, allowed: bool) -> Result<bool, Response> {
    let mode = db::letters::remote_mode(&state.db)
        .await
        .map_err(unavailable)?;
    Ok(db::setting_on(&state.db, "letters")
        .await
        .map_err(unavailable)?
        && !matches!(mode.as_str(), "off" | "0")
        && (mode != "allowlist" || allowed))
}

pub(crate) async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    body: &[u8],
    method: &str,
) -> Result<Origin, Response> {
    let svc = Service::of_method(method)
        .filter(|svc| *svc != Service::Core)
        .ok_or_else(|| denied(CallError::Unimplemented))?;
    let env = envelope(state, headers, body, method).map_err(denied)?;
    let origin = env.issuer();
    let head = env.head();
    let now = state.clock.unix();
    let row = peers::read(&state.db, origin.authority())
        .await
        .map_err(unavailable)?
        .ok_or_else(|| denied(CallError::Kid))?;
    if !row.current(&head.kid) {
        return Err(denied(CallError::NotCallKey));
    }
    verify(state, &env, &row.keys()).await?;
    if row.health.hello_rev != head.hello_rev || row.health.id.as_ref() != Some(&head.instance_id) {
        return Err(denied(CallError::HelloNeeded));
    }
    check_gate(health::gate(
        &row.health,
        local_caps(),
        svc,
        Dir::In,
        now,
        None,
    ))?;
    let settings = Settings::cached(&state.db).await;
    if !settings.fed {
        return Err(denied(CallError::Aud));
    }
    if settings.fed_allowlist && !row.allowed {
        return Err(refuse(RefusalReason::Refused, None));
    }
    let is_letters = matches!(
        svc,
        Service::Letters | Service::LetterKeys | Service::LetterFiles
    );
    if (is_letters && !letters_enabled(state, row.allowed).await?)
        || (svc == Service::LetterKeys && !crate::e2ee::on(&state.db).await)
        || (svc == Service::Reports && !super::reports::enabled(state).await)
        || (svc == Service::Invites && !settings.fed_invites)
        || (svc == Service::Profiles && !settings.fed_profiles)
        || (svc == Service::Directory && !settings.fed_directory)
        || (svc == Service::Apps
            && !(settings.workspace_apps && settings.apps_remote && row.allowed))
        || (svc == Service::AppLinks
            && !(settings.workspace_apps && settings.app_links && row.allowed))
    {
        return Err(refuse(RefusalReason::Refused, None));
    }
    charge(state, origin, svc).await?;
    let accepted = peers::change(&state.db, origin, now, |r| {
        if r.current(&head.kid)
            && r.health.hello_rev == head.hello_rev
            && r.health.id.as_ref() == Some(&head.instance_id)
            && health::gate(&r.health, local_caps(), svc, Dir::In, now, None).go()
        {
            r.apply(
                Event::InOk {
                    svc,
                    kid: head.kid.clone(),
                },
                now,
            );
            r.contact(Dir::In, now);
        }
    })
    .await
    .map_err(unavailable)?;
    check_gate(health::gate(
        &accepted.health,
        local_caps(),
        svc,
        Dir::In,
        now,
        None,
    ))?;
    check_gate(
        peers::sibling_gate(&state.db, &accepted, svc, Dir::In, now)
            .await
            .map_err(unavailable)?,
    )?;
    if (settings.fed_allowlist || matches!(svc, Service::Apps | Service::AppLinks))
        && !accepted.allowed
    {
        return Err(refuse(RefusalReason::Refused, None));
    }
    if !accepted.current(&head.kid)
        || accepted.health.hello_rev != head.hello_rev
        || accepted.health.id.as_ref() != Some(&head.instance_id)
    {
        return Err(denied(CallError::HelloNeeded));
    }
    Ok(origin.clone())
}

async fn malformed(
    state: &AppState,
    origin: &Origin,
    head: &pb::CallHead,
    svc: Service,
) -> Response {
    let now = state.clock.unix();
    if let Err(e) = peers::change(&state.db, origin, now, |r| {
        if !r.current(&head.kid) {
            return;
        }
        r.apply(
            Event::InStrike {
                svc,
                why: StrikeWhy::Malformed,
                kid: head.kid.clone(),
            },
            now,
        );
    })
    .await
    {
        return unavailable(e);
    }
    connect(ConnectError::new(rchat_fed::connect::Code::InvalidArgument))
}

/// Called after authentication, when the service rejects a malformed payload.
pub(super) async fn invalid(
    state: &AppState,
    origin: &Origin,
    headers: &HeaderMap,
    method: &str,
) -> Response {
    if let (Some(svc), Some(home)) = (
        Service::of_method(method),
        state.instance.public_url.as_ref(),
    ) && let Ok(env) = Envelope::read(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok()),
        &Ports::Any,
        &home.origin().ascii_serialization(),
    ) {
        return malformed(state, origin, env.head(), svc).await;
    }
    denied(CallError::Header)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::test_util::{done, site_sets, temp_state},
        instance::Instance,
    };
    use axum::body::{Body, to_bytes};
    use rchat_fed::call::{Call, Signer, sign_call};
    use tower::ServiceExt;

    fn request(signer: &Signer, method: &str, body: Vec<u8>, now: i64) -> Request {
        let signed = sign_call(
            signer,
            &Call {
                aud: "https://home.example",
                method,
                body: &body,
                now,
                jti: rchat_crypto::random::array().unwrap(),
                stamp: &[],
            },
        );
        Request::post(format!("/fed{method}"))
            .header(header::AUTHORIZATION, signed.authorization)
            .header(header::CONTENT_TYPE, "application/proto")
            .header("connect-protocol-version", "1")
            .body(Body::from(body))
            .unwrap()
    }

    #[tokio::test]
    async fn cached_hello_and_live_controls_cover_every_protocol_router() {
        let (a, ap) = temp_state("fed_caller").await;
        let (b, bp) = temp_state("fed_home").await;
        let a = a.with_instance(Instance::ephemeral_at("https://caller.example"));
        let b = b.with_instance(Instance::ephemeral_at("https://home.example"));
        let app = crate::fed::routes(b.clone());
        let local = hello::local(&a).unwrap();
        let signer = hello::signer(&a, &local);
        let call = |method| request(&signer, method, vec![], b.clock.unix());
        for method in [
            crate::fed::METHOD,
            "/rchat.fed.v1.InvitesService/Preview",
            "/rchat.fed.v1.ProfilesService/Get",
            "/rchat.fed.v1.DirectoryService/Search",
            "/rchat.fed.v1.ReportsService/Forward",
            "/rchat.fed.v1.ServersService/Join",
            "/rchat.fed.v1.RoomsService/Offer",
        ] {
            let response = app.clone().oneshot(call(method)).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{method}");
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        assert!(
            peers::read(&b.db, "caller.example")
                .await
                .unwrap()
                .is_none()
        );
        let new_method = app
            .clone()
            .oneshot(call("/rchat.fed.v1.New/Method"))
            .await
            .unwrap();
        assert_eq!(new_method.status(), StatusCode::NOT_IMPLEMENTED);

        crate::fed::tests::introduce(&a, &b).await;
        let payload = pb::HelloRequest {
            caller: Some(local),
        }
        .encode_to_vec();
        let send = || request(&signer, HELLO_METHOD, payload.clone(), b.clock.unix());
        let response = app.clone().oneshot(send()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), HELLO_BYTES).await.unwrap();
        let proof = pb::decode::<pb::HelloResponse>(&body, HELLO_BYTES).unwrap();
        let answer = pb::decode_ranged::<pb::HelloAnswer>(&proof.answer, HELLO_BYTES).unwrap();
        assert!(
            answer
                .callee
                .unwrap()
                .features
                .iter()
                .any(|f| f.name == SEALED)
        );
        site_sets(&b, serde_json::json!({"fed_allowlist":true})).await;
        assert_eq!(
            app.clone().oneshot(send()).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let peer = peers::origin("caller.example").unwrap();
        peers::change(&b.db, &peer, b.clock.unix(), |row| row.allowed = true)
            .await
            .unwrap();
        assert_eq!(
            app.clone().oneshot(send()).await.unwrap().status(),
            StatusCode::OK
        );
        site_sets(&b, serde_json::json!({"fed":false})).await;
        assert_eq!(
            app.oneshot(send()).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        done(a, ap).await;
        done(b, bp).await;
    }
}
