//! One in-flight solve per token class. A late response can only update the token it used.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use rchat_pow::client::{Kind, Life, Next, Retry};
use rchat_pow::{K_MAX, TRIES_MAX, encode_nonces, envelope, seed_of, solve_parallel, target_for};
use reqwest::{
    Method, Request, Response,
    header::{HeaderMap, HeaderValue},
};
use serde::de::DeserializeOwned;
use tokio::{
    sync::Mutex,
    time::{Instant, sleep},
};

use crate::{
    Client, Error, Result, Secret,
    api::{ChallengeAnswer, ChallengeAsk, SolutionBody, TokenAnswer, TrustStatus},
    call::{Payload, json},
    wire,
};

pub(crate) type Token = Arc<Secret<String>>;

struct Grant {
    name: Option<String>,
    value: Token,
    life: Life,
    level: u64,
}

#[derive(Default)]
struct Slot {
    wanted: bool,
    grant: Option<Grant>,
}

pub(crate) struct Trust {
    id: HeaderValue,
    general: Mutex<Slot>,
    signin: Mutex<Slot>,
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn pow_is_off(error: &wire::ApiError) -> bool {
    error.status == 404
        && error.body.reason.as_ref().is_some_and(|reason| {
            reason.kind == wire::ReasonKind::OffSite && reason.control.as_deref() == Some("pow")
        })
}

impl Trust {
    pub fn new(id: String) -> Self {
        let mut id = HeaderValue::from_str(&id).expect("a base64url id");
        id.set_sensitive(true);
        Self {
            id,
            general: Mutex::default(),
            signin: Mutex::default(),
        }
    }

    pub fn new_session(&self) -> Self {
        Self {
            id: self.id.clone(),
            general: Mutex::default(),
            signin: Mutex::default(),
        }
    }

    pub fn id(&self) -> HeaderValue {
        self.id.clone()
    }

    fn slot(&self, kind: Kind) -> &Mutex<Slot> {
        match kind {
            Kind::General => &self.general,
            Kind::Signin => &self.signin,
        }
    }

    async fn token(
        &self,
        client: &Client,
        state: Retry,
        name: Option<&str>,
    ) -> Result<Option<Token>> {
        let mut slot = self.slot(state.kind).lock().await;
        if !state.wanted && !slot.wanted {
            return Ok(None);
        }
        let name = name.filter(|_| state.kind == Kind::Signin);
        if let Some(grant) = &slot.grant
            && grant.name.as_deref() == name
            && grant.level >= state.min_work.unwrap_or_default()
            && grant.life.usable(client.server_time_ms())
            && !grant.life.renew_due(client.server_time_ms())
        {
            return Ok(Some(grant.value.clone()));
        }
        let grant = solve(client, state.kind, name, state.min_work).await?;
        let token = grant.value.clone();
        slot.wanted = true;
        slot.grant = Some(grant);
        Ok(Some(token))
    }

    pub async fn socket_token(&self, client: &Client) -> Result<Option<Token>> {
        self.token(client, Retry::new(Kind::General, false), None)
            .await
    }

    pub async fn renew_socket(&self, old: Option<&Token>) {
        let mut slot = self.general.lock().await;
        if slot
            .grant
            .as_ref()
            .is_some_and(|grant| old.is_some_and(|t| Arc::ptr_eq(t, &grant.value)))
        {
            slot.grant = None;
        }
        slot.wanted = true;
    }

    pub async fn send(
        &self,
        client: &Client,
        parts: &[&str],
        request: Request,
    ) -> Result<Response> {
        let kind = match parts {
            [
                "auth",
                "login" | "register" | "recovery" | "move" | "second_factor",
            ]
            | ["auth", "recovery", "challenge"]
            | ["auth", "oidc" | "forward", "exchange"]
            | ["auth", "oidc", "exchange", "confirmation"]
            | ["servers", _, "guest_access"]
            | ["widgets", _, "guest-access"] => Kind::Signin,
            _ => Kind::General,
        };
        #[derive(serde::Deserialize)]
        struct Name {
            username: String,
        }
        let name = (kind == Kind::Signin)
            .then(|| request.body()?.as_bytes())
            .flatten()
            .and_then(|b| serde_json::from_slice::<Name>(b).ok())
            .map(|n| n.username);
        // A streaming upload cannot be replayed. Ask about the gate before sending its bytes.
        let mut wanted = self.slot(kind).lock().await.wanted;
        if !wanted && request.try_clone().is_none() {
            wanted = match bootstrap::<TrustStatus>(client, "status", Payload::Empty).await {
                Ok(status) => match kind {
                    Kind::General => status.needs.general,
                    Kind::Signin => status.needs.signin,
                },
                Err(Error::Api(e)) if pow_is_off(&e.api) => false,
                Err(error) => return Err(error),
            };
        }
        let mut state = Retry::new(kind, wanted);
        let mut next = request;
        loop {
            let held = self.token(client, state, name.as_deref()).await?;
            let backup = next.try_clone();
            if let Some(token) = &held {
                let mut header = HeaderValue::from_str(token.expose()).map_err(|_| Error::Trust)?;
                header.set_sensitive(true);
                next.headers_mut().insert("x-trust-token", header);
            }
            let response = client.exchange(parts, next).await?;
            let headers = response.headers();
            let (updated, step) = state.answered(
                response.status().as_u16(),
                text(headers, "x-trust-required"),
                text(headers, "retry-after"),
                held.is_some(),
            );
            if let Some(token) = held {
                let mut slot = self.slot(state.kind).lock().await;
                if let Some(grant) = &mut slot.grant
                    && Arc::ptr_eq(&grant.value, &token)
                {
                    if step.drop_token {
                        slot.grant = None;
                    } else {
                        let before = grant.life.remaining;
                        grant.life = grant.life.answered(
                            text(headers, "x-trust-remaining"),
                            text(headers, "x-trust-renew"),
                        );
                        grant.life.remaining = grant.life.remaining.min(before);
                    }
                }
            }
            match (step.next, backup) {
                (Next::Send { after_ms }, Some(retry)) => {
                    drop(response);
                    next = retry;
                    state = updated;
                    if after_ms != 0 {
                        sleep(Duration::from_millis(after_ms)).await;
                    }
                }
                _ => return Ok(response),
            }
        }
    }
}

async fn bootstrap<T: DeserializeOwned>(
    client: &Client,
    route: &str,
    payload: Payload,
) -> Result<T> {
    let method = match payload {
        Payload::Empty => Method::GET,
        _ => Method::POST,
    };
    let parts = ["pow", route];
    let request = client.prepare(method, &parts, &[], HeaderMap::new(), payload)?;
    let response = client.exchange(&parts, request).await?;
    json(Client::response(response).await?.value)
}

struct Cancel(Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

async fn solve(
    client: &Client,
    kind: Kind,
    name: Option<&str>,
    min_work: Option<u64>,
) -> Result<Grant> {
    let ask = ChallengeAsk {
        algs: Some(Some(vec!["s256".into()])),
        class: Some(Some(kind.word().into())),
        username: name.map(|s| Some(s.to_owned())),
        min_work: min_work
            .map(i64::try_from)
            .transpose()
            .map_err(|_| Error::Trust)?,
    };
    let challenge: ChallengeAnswer = bootstrap(client, "challenge", Payload::json(&ask)?).await?;
    let k = u32::try_from(challenge.k).map_err(|_| Error::Trust)?;
    let work = u64::try_from(challenge.work).map_err(|_| Error::Trust)?;
    if challenge.alg != "s256"
        || !envelope("c1", &challenge.challenge)
        || !(1..=K_MAX).contains(&k)
        || !(1024..=TRIES_MAX).contains(&work)
        || work > 30 * 500_000
        || target_for(k, work).to_string() != challenge.target
        || client.server_time_ms() >= challenge.expires_at.saturating_mul(1000)
    {
        return Err(Error::Trust);
    }
    let seed = seed_of(&challenge.challenge);
    let start = Instant::now();
    let cancel = Cancel(Arc::default());
    let flag = cancel.0.clone();
    let nonces = tokio::task::spawn_blocking(move || {
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get().saturating_sub(1).clamp(1, 8));
        solve_parallel(&seed, k, target_for(k, work), threads, |_| {}, &flag)
    })
    .await
    .map_err(|_| Error::Trust)?
    .ok_or(Error::Trust)?;
    let body = SolutionBody {
        challenge: challenge.challenge,
        nonces: encode_nonces(&nonces),
        elapsed_ms: Some(Some(start.elapsed().as_millis() as i64)),
    };
    let issued: TokenAnswer = bootstrap(client, "token", Payload::json(&body)?).await?;
    if issued.kind != kind.word()
        || issued.level != challenge.work
        || !envelope("t1", &issued.token)
    {
        return Err(Error::Trust);
    }
    let budget = u64::try_from(issued.budget).map_err(|_| Error::Trust)?;
    let life = Life {
        budget,
        remaining: budget,
        expires_at: issued.expires_at.try_into().map_err(|_| Error::Trust)?,
        renew_at: issued.renew_at.try_into().map_err(|_| Error::Trust)?,
    };
    if !life.usable(client.server_time_ms()) {
        return Err(Error::Trust);
    }
    Ok(Grant {
        name: name.map(str::to_owned),
        life,
        level: work,
        value: Arc::new(Secret::new(issued.token)),
    })
}
