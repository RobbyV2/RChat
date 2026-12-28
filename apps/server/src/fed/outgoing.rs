//! Check policy and negotiate over the protected outbound route before sending
//! any recipient, message, or membership data to the peer.

use std::time::{Duration, UNIX_EPOCH};

use axum::http::{HeaderMap, StatusCode, header};
use prost::Message;
use rchat_fed::{
    call::{Call, HELLO_METHOD, Origin, sign_call},
    connect::{self, ConnectError},
    health::{self, Dir, Event, Gate, HelloFail, Why},
    hello::Peer,
    levels::Service,
    limits::{hello::HELLO_BYTES, stamp},
    outcomes::{self, Code, Job},
    pb::{self, HelloRequest},
};

use super::{
    budgets, hello,
    peers::{self, Record, local_caps},
};
use crate::{
    api::{Settings, SettingsExt},
    db, net_guard,
    outbound::Value,
    secret::Secret,
    state::AppState,
};

const TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug)]
pub(crate) struct Failure {
    pub(crate) message: &'static str,
    pub(crate) until: Option<i64>,
    pub(super) permanent: bool,
}

impl Failure {
    fn temporary(message: &'static str) -> Self {
        Self {
            message,
            until: None,
            permanent: false,
        }
    }
    fn limited(state: &AppState, wait: Duration) -> Self {
        Self {
            message: "Waiting for the other instance's call budget",
            until: Some(
                state
                    .clock
                    .unix()
                    .saturating_add(wait.as_secs_f64().ceil() as i64),
            ),
            permanent: false,
        }
    }
    fn gate(gate: Gate) -> Result<(), Self> {
        let Gate::No { why, until } = gate else {
            return Ok(());
        };
        Err(Self {
            message: match why {
                Why::Blocked => "Instance blocked",
                Why::Identity | Why::IdentityByThem => "Instance identity needs attention",
                Why::Unsupported => "Instance does not support federation",
                Why::Version => "Incompatible instance version",
                Why::RefusedByThem => "Other instance declined the service",
                Why::Paused | Why::Halted | Why::PausedByThem => "Service paused",
                _ => "Waiting for the other instance",
            },
            until,
            permanent: why == Why::RefusedByThem,
        })
    }
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        tracing::warn!(%error,"could not update federation state");
        Self::temporary("Federation state unavailable")
    }
}

struct Reply {
    status: StatusCode,
    retry_after: Option<i64>,
    their_now: Option<i64>,
    body: Vec<u8>,
    jti: [u8; 16],
}

fn timing(headers: &HeaderMap, now: i64) -> (Option<i64>, Option<i64>) {
    let date = |value: &str| {
        let clock = httpdate::parse_http_date(value).ok()?;
        i64::try_from(clock.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
    };
    let their_now = headers
        .get(header::DATE)
        .and_then(|v| date(v.to_str().ok()?));
    let wait = headers.get(header::RETRY_AFTER).and_then(|v| {
        let text = v.to_str().ok()?.trim();
        if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
            return Some(text.parse().unwrap_or(i64::MAX));
        }
        Some(date(text)?.saturating_sub(their_now.unwrap_or(now)).max(1))
    });
    (their_now, wait)
}

async fn bounded(mut response: reqwest::Response, max: usize) -> Result<Vec<u8>, Code> {
    if response
        .content_length()
        .is_some_and(|len| len > max as u64)
    {
        return Err(Code::BadReply);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Code::Transport)? {
        if bytes.len().saturating_add(chunk.len()) > max {
            return Err(Code::BadReply);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn client(peer: &Origin) -> Result<crate::outbound::Outbound, Code> {
    let url = url::Url::parse(peer.as_str()).map_err(|_| Code::Transport)?;
    net_guard::federation(&url)
        .await
        .map_err(|_| Code::Transport)?
        .client(TIMEOUT, Duration::from_secs(5))
        .map_err(|_| Code::Transport)
}

pub(super) async fn discovery(peer: &Origin) -> Option<serde_json::Value> {
    let response = client(peer)
        .await
        .ok()?
        .get(format!("{}/.well-known/rchat", peer.as_str()))
        .header(header::ACCEPT, Value::Fixed("application/json"))
        .send()
        .await
        .ok()?;
    if response.status() != StatusCode::OK {
        return None;
    }
    serde_json::from_slice(&bounded(response, HELLO_BYTES).await.ok()?).ok()
}

struct Request<'a> {
    state: &'a AppState,
    peer: &'a Origin,
    local: &'a pb::Hello,
    skew: i64,
}

impl Request<'_> {
    async fn post(
        &self,
        method: &str,
        payload: Vec<u8>,
        max: usize,
        work: Option<u64>,
    ) -> Result<Reply, Code> {
        let client = client(self.peer).await?;
        let now = self
            .state
            .clock
            .unix()
            .saturating_add(self.skew.clamp(-300, 300));
        let jti = rchat_crypto::random::array::<16>().map_err(|_| Code::Transport)?;
        let signer = hello::signer(self.state, self.local);
        let stamp = if let Some(work) = work {
            let origin = signer.origin.clone();
            let audience = self.peer.as_str().to_string();
            tokio::task::spawn_blocking(move || {
                rchat_fed::stamp::stamp_for(&audience, &origin, &jti, now, work, stamp::PUZZLES)
            })
            .await
            .map_err(|_| Code::Transport)?
        } else {
            Vec::new()
        };
        let signed = sign_call(
            &signer,
            &Call {
                aud: self.peer.as_str(),
                method,
                body: &payload,
                now,
                jti,
                stamp: &stamp,
            },
        );
        let url = format!("{}/fed{method}", self.peer.as_str());
        let response = client
            .post(url)
            .header(
                header::AUTHORIZATION,
                Value::Secret(&Secret::new(signed.authorization)),
            )
            .header(header::CONTENT_TYPE, Value::Fixed("application/proto"))
            .header(header::USER_AGENT, Value::Fixed("rchat-fed/1"))
            .header("connect-protocol-version", Value::Fixed("1"))
            .body(payload)
            .send()
            .await
            .map_err(|_| Code::Transport)?;
        let status = response.status();
        let (their_now, retry_after) = timing(response.headers(), self.state.clock.unix());
        if status == StatusCode::OK
            && !response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| {
                    v.split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .eq_ignore_ascii_case("application/proto")
                })
        {
            return Err(Code::BadReply);
        }
        let body = bounded(
            response,
            if status == StatusCode::OK {
                max
            } else {
                connect::ERROR_BODY_MAX
            },
        )
        .await?;
        Ok(Reply {
            status,
            retry_after,
            their_now,
            body,
            jti,
        })
    }

    async fn negotiate(&self) -> Result<(Peer, rchat_fed::keys::KeySet), Event> {
        let payload = HelloRequest {
            caller: Some(self.local.clone()),
        }
        .encode_to_vec();
        let mut reply = self
            .post(HELLO_METHOD, payload.clone(), HELLO_BYTES, None)
            .await
            .map_err(hello_failure)?;
        if reply.status == StatusCode::SERVICE_UNAVAILABLE
            && let Some(refusal) = ConnectError::from_json(&reply.body).and_then(|e| e.refusal)
            && refusal.reason() == pb::RefusalReason::StampNeeded
            && (1..=self.state.limits.fed_stamp_work).contains(&refusal.stamp_work)
        {
            reply = self
                .post(HELLO_METHOD, payload, HELLO_BYTES, Some(refusal.stamp_work))
                .await
                .map_err(hello_failure)?;
        }
        if reply.status == StatusCode::NOT_FOUND {
            let Some(doc) = discovery(self.peer).await else {
                return Err(hello_failure(Code::Transport));
            };
            if doc.get("software").and_then(|v| v.as_str()) != Some("rchat") {
                return Err(Event::HelloFail {
                    why: HelloFail::NotRchat,
                    their_now: None,
                });
            }
            if !doc.get("fed").is_some_and(serde_json::Value::is_object) {
                return Err(Event::HelloFail {
                    why: HelloFail::NoFed,
                    their_now: None,
                });
            }
        }
        if reply.status != StatusCode::OK {
            let result = connect::read_answer(
                reply.status.as_u16(),
                &reply.body,
                reply.retry_after,
                self.state.clock.unix(),
                reply.their_now,
            );
            return Err(outcomes::outcome(Service::Core, &result)
                .event
                .unwrap_or_else(|| hello_failure(result.code)));
        }
        let keys = hello::caller_keys(self.state, self.peer)
            .await
            .ok_or_else(|| hello_failure(Code::Transport))?;
        let peer = Peer::callee(self.peer, &reply.jti, &reply.body, &keys).map_err(|_| {
            Event::HelloFail {
                why: HelloFail::Unauthenticated,
                their_now: reply.their_now,
            }
        })?;
        Ok((peer, keys))
    }
}

fn hello_failure(code: Code) -> Event {
    if code == Code::BadReply {
        Event::OutBadReply { svc: Service::Core }
    } else {
        Event::HelloFail {
            why: HelloFail::Transport,
            their_now: None,
        }
    }
}

pub(super) async fn probe(
    state: &AppState,
    peer: &Origin,
    row: &Record,
) -> Result<(Peer, rchat_fed::keys::KeySet), Failure> {
    let local = hello::local(state)
        .ok_or_else(|| Failure::temporary("A public HTTPS origin is required"))?;
    let local = hello::for_peer(state, peer.authority(), local);
    let settings = Settings::cached(&state.db).await;
    if !settings.fed
        || (settings.fed_allowlist && !row.allowed)
        || row.health.blocked.is_some()
        || peer.as_str() == local.origin
        || state.instance.verifier.accept(peer.as_str()).is_err()
    {
        return Err(Failure::temporary("Instance blocked"));
    }
    Failure::gate(health::refresh_gate(
        &row.health,
        Service::Core,
        state.clock.unix(),
    ))?;
    Failure::gate(
        peers::sibling_gate(&state.db, row, Service::Core, Dir::Out, state.clock.unix()).await?,
    )?;
    let _slots = budgets::connections(state, peer.authority())
        .ok_or_else(|| Failure::temporary("Waiting for a federation connection"))?;
    budgets::pace(
        state,
        peer.authority(),
        Service::Core,
        row.health.budgets.get(&Service::Core).copied(),
    )
    .await
    .map_err(|wait| Failure::limited(state, wait))?;
    let request = Request {
        state,
        peer,
        local: &local,
        skew: row.health.skew,
    };
    match request.negotiate().await {
        Ok(checked) => Ok(checked),
        Err(event) => {
            let at = state.clock.unix();
            peers::change(&state.db, peer, at, |row| row.apply(event, at)).await?;
            Err(Failure::temporary(
                "Could not confirm the other instance's key",
            ))
        }
    }
}

pub(crate) async fn call(
    state: &AppState,
    peer: &Origin,
    method: &str,
    payload: Vec<u8>,
    maximum: usize,
) -> Result<Vec<u8>, Failure> {
    pinned_call(state, peer, method, payload, maximum, None).await
}

/// An app's membership or delivery approval names a specific instance.
/// Recheck the pin after Hello as the host may now serve a different site.
pub(super) async fn pinned_call(
    state: &AppState,
    peer: &Origin,
    method: &str,
    payload: Vec<u8>,
    maximum: usize,
    instance: Option<&str>,
) -> Result<Vec<u8>, Failure> {
    call_with(state, peer, method, |_| payload, maximum, instance).await
}

/// Choose the wire representation from the authenticated Hello used by this
/// call, including the first call to a new host. Sign and send it only once.
pub(super) async fn call_with(
    state: &AppState,
    peer: &Origin,
    method: &str,
    prepare: impl FnOnce(&Record) -> Vec<u8>,
    maximum: usize,
    instance: Option<&str>,
) -> Result<Vec<u8>, Failure> {
    let svc = Service::of_method(method)
        .filter(|s| *s != Service::Core && s.listed_by(local_caps()))
        .ok_or_else(|| Failure::temporary("Unsupported service"))?;
    let local = hello::local(state)
        .ok_or_else(|| Failure::temporary("A public HTTPS origin is required"))?;
    let local = hello::for_peer(state, peer.authority(), local);
    if peer.as_str() == local.origin || state.instance.verifier.accept(peer.as_str()).is_err() {
        return Err(Failure::temporary("Invalid remote instance"));
    }
    let now = state.clock.unix();
    let mut row = peers::read(&state.db, peer.authority())
        .await?
        .unwrap_or_else(|| Record::new(peer.authority()));
    let settings = Settings::cached(&state.db).await;
    let letters = matches!(
        svc,
        Service::Letters | Service::LetterFiles | Service::LetterKeys
    );
    if letters {
        let mode = db::letters::remote_mode(&state.db).await?;
        if !db::setting_on(&state.db, "letters").await?
            || matches!(mode.as_str(), "0" | "off")
            || (mode == "allowlist" && !row.allowed)
        {
            return Err(Failure::temporary("Remote Letters are off"));
        }
    }
    if !settings.fed
        || (settings.fed_allowlist && !row.allowed)
        || !match svc {
            Service::Invites => settings.fed_invites,
            Service::Profiles => settings.fed_profiles,
            Service::Directory => settings.fed_directory,
            Service::AppLinks => settings.workspace_apps && settings.app_links && row.allowed,
            Service::Apps => settings.workspace_apps && settings.apps_remote && row.allowed,
            _ => true,
        }
    {
        return Err(Failure::temporary(
            "Federation is off for this host or service",
        ));
    }
    let _slots = budgets::connections(state, peer.authority())
        .ok_or_else(|| Failure::temporary("Waiting for a federation connection"))?;
    if row.local_rev != 0 && row.local_rev != local.rev && row.health.pending_keys.is_none() {
        row.health.next_hello = now;
    }
    let mut request = Request {
        state,
        peer,
        local: &local,
        skew: row.health.skew,
    };
    if health::needs_hello(&row.health, now) {
        Failure::gate(health::refresh_gate(&row.health, svc, now))?;
        Failure::gate(peers::sibling_gate(&state.db, &row, svc, Dir::Out, now).await?)?;
        budgets::pace(
            state,
            peer.authority(),
            Service::Core,
            row.health.budgets.get(&Service::Core).copied(),
        )
        .await
        .map_err(|wait| Failure::limited(state, wait))?;
        let result = request.negotiate().await;
        let at = state.clock.unix();
        let failed = result.is_err();
        row = peers::change(&state.db, peer, at, |record| match result {
            Ok((other, keys)) => {
                record.hello(other, &keys, Dir::Out, at);
                if record.health.pending_keys.is_none() {
                    record.local_rev = local.rev;
                }
            }
            Err(event) => record.apply(event, at),
        })
        .await?;
        if failed {
            return Err(Failure::temporary(
                "Could not negotiate with the other instance",
            ));
        }
        request.skew = row.health.skew;
    }
    if (settings.fed_allowlist || matches!(svc, Service::Apps | Service::AppLinks)) && !row.allowed
    {
        return Err(Failure::temporary("Instance not on allow list"));
    }
    if matches!(svc, Service::Apps | Service::AppLinks)
        && !instance.is_some_and(|expected| super::apps::permitted(&row) == Some(expected))
    {
        return Err(Failure::temporary("The approved app instance changed"));
    }
    Failure::gate(health::gate(
        &row.health,
        local_caps(),
        svc,
        Dir::Out,
        state.clock.unix(),
        None,
    ))?;
    Failure::gate(peers::sibling_gate(&state.db, &row, svc, Dir::Out, state.clock.unix()).await?)?;
    let payload = prepare(&row);
    if (method == super::GET_KEY_METHOD
        || (method == super::METHOD
            && pb::decode::<pb::DeliverRequest>(&payload, super::MAX_BODY)
                .ok()
                .is_some_and(|request| {
                    request
                        .rcpt
                        .iter()
                        .any(|delivery| !delivery.wraps.is_empty())
                })))
        && (row.sealed_refused
            || !super::sealed::supported(&row)
            || !crate::e2ee::on(&state.db).await)
    {
        return Err(Failure::temporary(
            "Other instance cannot receive sealed Letters",
        ));
    }
    budgets::pace(
        state,
        peer.authority(),
        svc,
        row.health.budgets.get(&svc).copied(),
    )
    .await
    .map_err(|wait| Failure::limited(state, wait))?;
    if let Some(expected) = instance {
        let current = peers::read(&state.db, peer.authority()).await?;
        let settings = Settings::cached(&state.db).await;
        if !settings.fed
            || !settings.workspace_apps
            || (svc == Service::Apps && !settings.apps_remote)
            || (svc == Service::AppLinks && !settings.app_links)
            || current.as_ref().and_then(super::apps::permitted) != Some(expected)
        {
            return Err(Failure::temporary(
                "The app link or membership is unavailable",
            ));
        }
    }
    let result = request.post(method, payload, maximum, None).await;
    let at = state.clock.unix();
    let mut answer = match &result {
        Ok(reply) => connect::read_answer(
            reply.status.as_u16(),
            &reply.body,
            reply.retry_after,
            at,
            reply.their_now,
        ),
        Err(code) => outcomes::Answer {
            code: *code,
            refusal: None,
            until: None,
            retry_after: None,
            now: Some(at),
            their_now: None,
        },
    };
    if let Ok(reply) = &result
        && answer.code == Code::Ok
    {
        let confirmed = match method {
            super::METHOD => pb::decode::<pb::DeliverResponse>(&reply.body, maximum)
                .is_ok_and(|value| value.accepted),
            super::reports::METHOD => pb::decode::<pb::ForwardResponse>(&reply.body, maximum)
                .is_ok_and(|value| value.received),
            _ => true,
        };
        if !confirmed {
            answer.code = Code::BadReply;
        }
    }
    let outcome = outcomes::outcome(svc, &answer);
    peers::change(&state.db, peer, at, |record| {
        if result.is_ok() {
            record.contact(Dir::Out, at);
        }
        if let Some(event) = outcome.event {
            record.apply(event, at);
        }
        if matches!(outcome.job, Job::HelloThenRetry | Job::StampThenHello) {
            record.health.next_hello = at;
        }
    })
    .await?;
    match result {
        Ok(reply) if answer.code == Code::Ok => Ok(reply.body),
        _ => Err(Failure {
            message: match answer.code {
                Code::PermissionDenied if outcome.job == Job::Fail => {
                    "Other instance declined the service"
                }
                Code::InvalidArgument => "Other instance rejected the request",
                _ => "Federation call failed",
            },
            permanent: outcome.job == Job::Fail,
            until: outcome.wait.map(|delay| at.saturating_add(delay)),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_date_uses_the_peer_clock_and_unauthorized_teaches_the_offset() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::DATE,
            "Sun, 06 Nov 1994 08:49:00 GMT".parse().unwrap(),
        );
        headers.insert(
            header::RETRY_AFTER,
            "Sun, 06 Nov 1994 08:49:37 GMT".parse().unwrap(),
        );
        let now = 784111771;
        let (there, wait) = timing(&headers, now);
        assert_eq!((there, wait), (Some(now - 31), Some(37)));
        let answer = connect::read_answer(401, b"", wait, now, there);
        let event = outcomes::outcome(Service::Core, &answer).event.unwrap();
        let mut row = Record::new("peer.example");
        row.apply(event, now);
        assert_eq!(row.health.skew, -31);
        headers.insert(header::RETRY_AFTER, "45".parse().unwrap());
        assert_eq!(timing(&headers, now), (there, Some(45)));
    }
}
