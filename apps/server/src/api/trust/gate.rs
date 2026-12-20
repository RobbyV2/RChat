//! The gate: what each API request pays before its handler runs. Handlers never check tokens.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rchat_pow::BulkAsk;
use rchat_pow::service::{Action, Decision, Error, Payment, Purpose, Session};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::asker::{self, Asker};
use super::classes::{BulkRoute, Class, classify};
use super::settings::PowSettings;
use crate::api::{ApiError, ResolvedCaller, media_cookie, resolve_caller};
use crate::server::client_ip::ClientIp;
use crate::state::AppState;

/// The most a sign-in class request may send: the gate reads its body for the username.
pub const SIGNIN_BODY_MAX: usize = 16 * 1024;

/// A handler uses this extension for its limits, including when the caller is exempt.
/// Only the gate constructs it, from the same value it hands to the meter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Priced<T>(T);

impl Priced<BulkAsk> {
    pub fn ask(self) -> BulkAsk {
        self.0
    }

    async fn read(route: BulkRoute, mut req: Request) -> Result<(Request, Self), Box<Response>> {
        let ask = match route {
            BulkRoute::Messages => {
                let query = req.uri().query().unwrap_or_default();
                let limit = url::form_urlencoded::parse(query.as_bytes())
                    .find_map(|(key, value)| (key == "limit").then_some(value));
                BulkAsk::page(limit.as_deref())
            }
            BulkRoute::MediaBatch => BulkAsk::MediaBatch,
            BulkRoute::MediaRange => {
                let mut ranges = req.headers().get_all(axum::http::header::RANGE).iter();
                let value = ranges.next().and_then(|v| v.to_str().ok());
                BulkAsk::range(value.filter(|_| ranges.next().is_none()))
            }
            BulkRoute::SingleChange => BulkAsk::changes(1),
            BulkRoute::Changes => {
                let (parts, body) = req.into_parts();
                let bytes = axum::body::to_bytes(body, 64 * 1024).await.map_err(|_| {
                    Box::new(
                        ApiError::limit(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "Bulk changes requests are at most 64 KiB",
                            crate::api::error::Cap::BulkChangesBodyKib,
                        )
                        .into_response(),
                    )
                })?;
                #[derive(Deserialize)]
                struct Changes {
                    scopes: Vec<serde::de::IgnoredAny>,
                }
                let changes = serde_json::from_slice::<Changes>(&bytes).map_err(|_| {
                    Box::new(
                        ApiError::invalid("Expected a list of scopes", "scopes").into_response(),
                    )
                })?;
                req = Request::from_parts(parts, Body::from(bytes));
                BulkAsk::changes(changes.scopes.len())
            }
        };
        let priced = Self(ask);
        req.extensions_mut().insert(priced);
        Ok((req, priced))
    }
}

/// What the gate decided for a request, for a handler that wants more than the gate asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustInfo {
    /// The caller is exempt: its network, its account, or this computer.
    Exempt,
    /// The settings ask no token of this caller for this class.
    NotNeeded,
    /// A general token of this level paid.
    General { lvl: u64 },
    /// A sign-in token of this level paid.
    Signin { lvl: u64 },
}

/// Proof that the request's token proved at least the level a handler asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrustLevel(u64);

impl TrustLevel {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Asks that the request's general token proved at least `least` tries. A caller with a lower
/// token is told to solve again at that level; one the gate asked no token of gets a plain
/// 400, which an app from before trust tokens shows once.
pub fn require_level(extensions: &Extensions, least: u64) -> Result<TrustLevel, ApiError> {
    match extensions.get::<TrustInfo>() {
        Some(TrustInfo::General { lvl }) if *lvl >= least => Ok(TrustLevel(*lvl)),
        Some(TrustInfo::General { lvl: _ }) => {
            Err(ApiError::trust_required("general", Some(least)))
        }
        Some(TrustInfo::Exempt) => Ok(TrustLevel(least)),
        Some(TrustInfo::NotNeeded | TrustInfo::Signin { lvl: _ }) | None => Err(ApiError::invalid(
            "This needs a newer version of the app",
            "x-trust-token",
        )),
    }
}

/// The general token a sign-in answer carries for the session it made.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct TrustGrant {
    /// A general trust token of the new session. Send it in `X-Trust-Token`.
    pub token: String,
    /// When it stops being accepted, in Unix seconds.
    pub expires_at: u64,
    /// The units it pays for.
    pub budget: u32,
    /// When to get the next one.
    pub renew_at: u64,
    /// The work its sign-in token proved.
    pub level: u64,
}

struct Paid {
    payment: Payment,
    asker: Asker,
}

/// The sign-in token that paid for this request, which the handler trades for a general token
/// of the session it makes.
#[derive(Clone, Default)]
pub struct SigninPaid(Arc<Mutex<Option<Paid>>>);

impl SigninPaid {
    /// The general token for the session `token` this sign-in made: none when no sign-in token
    /// paid for the request, and once per request.
    pub async fn for_new_session(&self, state: &AppState, token: &str) -> Option<TrustGrant> {
        let Paid { payment, asker } = self.0.lock().ok()?.take()?;
        let (key, until) = payment.spent_key();
        if !super::meter::first_use(state, &key, until).await {
            return None;
        }
        let original = asker.request().ok()?;
        let stored = crate::db::secret_key(token);
        let now = state.clock.unix();
        let session = Session::resolved(&stored, u64::try_from(now).unwrap_or(0), false)?;
        let issued = state
            .trust
            .run(state, &[], |trust, now| {
                trust.after_signin(&original, payment, session, now)
            })
            .await
            .ok()?
            .ok()?;
        Some(TrustGrant {
            token: issued.token,
            expires_at: issued.expires_at,
            budget: issued.budget,
            renew_at: issued.renew_at,
            level: issued.level,
        })
    }
}

impl<S: Send + Sync> FromRequestParts<S> for SigninPaid {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<SigninPaid, Self::Rejection> {
        Ok(parts
            .extensions
            .get::<SigninPaid>()
            .cloned()
            .unwrap_or_default())
    }
}

/// The caller the gate resolved for this request: the extractors take it instead of reading
/// the session again.
#[derive(Clone)]
pub(crate) struct Resolved(pub Option<ResolvedCaller>);

fn required(error: Error) -> Response {
    match error {
        Error::Required(purpose, level) => ApiError::trust_required(purpose.name(), level),
        Error::Unavailable => ApiError::unavailable("Try again soon", None),
        _ => ApiError::trust_required(Purpose::General.name(), None),
    }
    .into_response()
}

/// Whether the caller's network, this computer or its account needs no token.
fn exempt(
    settings: &PowSettings,
    key: &ClientIp,
    extensions: &Extensions,
    headers: &HeaderMap,
    caller: Option<&ResolvedCaller>,
    now: i64,
) -> bool {
    exempt_network(settings, key, extensions, headers) || exempt_account(settings, caller, now)
}

/// Whether the caller's network or this computer needs no token.
pub(crate) fn exempt_network(
    settings: &PowSettings,
    key: &ClientIp,
    extensions: &Extensions,
    headers: &HeaderMap,
) -> bool {
    use crate::server::proxy_protocol::ProxySource;
    if matches!(
        ClientIp::proxy_source(extensions),
        Some(ProxySource::Optional(_) | ProxySource::Missing(_))
    ) {
        return false;
    }
    let local = settings.exempt_loopback
        && ClientIp::direct_peer(extensions).is_some_and(|peer| peer.is_loopback())
        && !ClientIp::forwarded(headers);
    let listed = key.exact(extensions, headers).is_some_and(|ip| {
        settings
            .exempt_ranges
            .iter()
            .any(|range| range.contains(ip))
    });
    local || listed
}

/// Whether the caller's account needs no token: old enough, or from single sign-on.
pub(crate) fn exempt_account(
    settings: &PowSettings,
    caller: Option<&ResolvedCaller>,
    now: i64,
) -> bool {
    caller.is_some_and(|caller| {
        let days = i64::from(settings.exempt_account_days);
        let old = days > 0 && now - caller.user.created_at >= days * 86_400;
        old || (settings.exempt_sso && caller.sso)
    })
}

/// The body of a sign-in class request and the username it names.
async fn signin_body(req: Request) -> Result<(Request, Option<String>), Box<Response>> {
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, SIGNIN_BODY_MAX)
        .await
        .map_err(|_| {
            let refusal = ApiError::limit(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Sign-in requests are at most 16 KiB",
                crate::api::error::Cap::SigninBodyKib,
            )
            .into_response();
            Box::new(refusal)
        })?;
    let username = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|body| body.get("username")?.as_str().map(str::to_string));
    Ok((Request::from_parts(parts, Body::from(bytes)), username))
}

/// What `counted` reads of an answer.
#[derive(Clone, Copy)]
struct Answer {
    status: StatusCode,
    /// A right password answered with the code step (`SecondFactorAsked`).
    code_step: bool,
}

impl Answer {
    fn of(res: &Response) -> Answer {
        Answer {
            status: res.status(),
            code_step: res
                .extensions()
                .get::<crate::api::error::SecondFactorAsked>()
                .is_some(),
        }
    }
}

/// Counts a failed sign-in for its username, and not-found answers, toward the work this
/// address is asked for. Refusals of the gate and of limits never count, nor a right password
/// answered with the code step.
async fn counted(state: &AppState, class: Class, username: Option<&str>, answer: Answer) {
    let Some(ip) = crate::api::budget::client() else {
        return;
    };
    let Answer { status, code_step } = answer;
    if code_step {
        return;
    }
    match (class, status, username) {
        (Class::Signin | Class::Register, StatusCode::UNAUTHORIZED, Some(name)) => {
            super::score::signin_failed(state, ip, name).await
        }
        (_, StatusCode::NOT_FOUND, _) => super::score::not_found(state, ip).await,
        _ => {}
    }
}

pub(crate) async fn gate(state: AppState, key: ClientIp, mut req: Request, next: Next) -> Response {
    if let Err(e) = crate::api::oauth::principal::authorize(&state, &mut req).await {
        return e.into_response();
    }
    match crate::api::grants::record::Activity::of(&req) {
        Some(activity) => {
            activity
                .run(state.clone(), checked(state, key, req, next))
                .await
        }
        None => checked(state, key, req, next).await,
    }
}

async fn checked(state: AppState, key: ClientIp, mut req: Request, next: Next) -> Response {
    let settings = PowSettings::cached(&state.db, &state.limits).await;
    if !settings.core.enabled && !req.uri().path().starts_with("/bulk/") {
        return next.run(req).await;
    }
    let class = classify(req.method(), req.uri().path());
    let bulk = if let Class::Bulk(route) = class {
        match Priced::read(route, req).await {
            Ok((request, priced)) => {
                req = request;
                Some(priced)
            }
            Err(refusal) => return *refusal,
        }
    } else {
        None
    };
    if !settings.core.enabled || matches!(class, Class::Exempt(_) | Class::Realtime) {
        return next.run(req).await;
    }
    let _flight = state.trust.score.fly();
    let caller = match req.extensions().get::<Resolved>() {
        Some(resolved) => resolved.0.clone(),
        None => match resolve_caller(&state, req.headers()).await {
            Ok(caller) => caller,
            Err(e) => return e.into_response(),
        },
    };
    req.extensions_mut().insert(Resolved(caller.clone()));
    if class == Class::Media && caller.is_none() {
        match media_cookie::reader(&state, req.headers()).await {
            Ok(Some(_)) => return next.run(req).await,
            Ok(None) => {}
            Err(e) => return e.into_response(),
        }
    }
    if exempt(
        &settings,
        &key,
        req.extensions(),
        req.headers(),
        caller.as_ref(),
        state.clock.unix(),
    ) {
        req.extensions_mut().insert(TrustInfo::Exempt);
        return next.run(req).await;
    }
    let mut challenged = false;
    if let Some(remote) = key.exact(req.extensions(), req.headers()) {
        let said = super::policy::judge(
            &state.trust.policy(),
            req.method(),
            req.uri().path(),
            req.headers(),
            remote,
            caller.is_some(),
        );
        match said {
            super::policy::Said::Allow => {
                req.extensions_mut().insert(TrustInfo::Exempt);
                return next.run(req).await;
            }
            super::policy::Said::Deny { cut } => {
                crate::log::security::denied(cut);
                return crate::api::access::not_found().into_response();
            }
            super::policy::Said::Challenge(_) => challenged = true,
            super::policy::Said::Weigh(_) => {}
        }
    }
    let mut username = None;
    if matches!(class, Class::Signin | Class::Register) {
        (req, username) = match signin_body(req).await {
            Ok(read) => read,
            Err(refusal) => return *refusal,
        };
    }
    let action = match class {
        Class::Read => Action::Read,
        Class::Write => Action::Write,
        Class::Create => Action::Create,
        Class::Search => Action::Search,
        Class::Upload => Action::Upload,
        Class::Media => Action::Media,
        Class::RelayTicket => Action::Realtime,
        Class::Signin => Action::Signin(username.as_deref()),
        Class::Register => Action::Register(username.as_deref().unwrap_or_default()),
        Class::Bulk(_) => Action::Bulk(bulk.expect("bulk request was parsed").ask()),
        Class::Exempt(_) | Class::Realtime => return next.run(req).await,
    };
    let asker = Asker::of(req.headers(), caller.as_ref());
    let sent = asker::token(req.headers()).map(str::to_string);
    let decided = {
        let request = match asker.request() {
            Ok(request) => request,
            Err(e) => return e.into_response(),
        };
        state
            .trust
            .run(
                &state,
                sent.as_deref().as_slice(),
                |trust, now| match challenged {
                    true => trust.demand(&request, sent.as_deref(), action, 0, now),
                    false => trust.gate(&request, sent.as_deref(), action, 0, now),
                },
            )
            .await
    };
    let payment = match decided {
        Err(e) => return e.into_response(),
        Ok(Err(refusal)) => {
            super::stats::count(&state, super::stats::Stat::Refused).await;
            return required(refusal);
        }
        Ok(Ok(Decision::NotNeeded)) => {
            req.extensions_mut().insert(TrustInfo::NotNeeded);
            let res = next.run(req).await;
            counted(&state, class, username.as_deref(), Answer::of(&res)).await;
            return res;
        }
        Ok(Ok(Decision::Paid(payment))) => payment,
    };
    if let Some(grant) = caller
        .as_ref()
        .and_then(|c| c.user.principal.grant())
        .filter(|g| g.application.is_none())
    {
        let status = payment.status();
        let expires_at = i64::try_from(status.expires_at).unwrap_or(i64::MAX);
        if let Err(error) = sqlx::query("UPDATE grants SET trust_used=$1,trust_until=$2 WHERE id=$3 AND (trust_until IS NULL OR trust_until<$2 OR (trust_until=$2 AND trust_used<$1))")
            .bind(i64::from(status.used())).bind(expires_at).bind(grant.id).execute(&state.db).await {
            tracing::warn!("Could not record personal token proof-of-work usage: {error}");
        }
    }
    let (remaining, renew, lvl) = (
        payment.status().remaining,
        payment.renew(),
        payment.status().level,
    );
    match payment.status().kind {
        Purpose::Signin => {
            req.extensions_mut().insert(TrustInfo::Signin { lvl });
            req.extensions_mut()
                .insert(SigninPaid(Arc::new(Mutex::new(Some(Paid {
                    payment,
                    asker,
                })))));
        }
        Purpose::General | Purpose::Page => {
            req.extensions_mut().insert(TrustInfo::General { lvl });
        }
    }
    let mut res = next.run(req).await;
    counted(&state, class, username.as_deref(), Answer::of(&res)).await;
    res.headers_mut()
        .insert("x-trust-remaining", HeaderValue::from(remaining));
    if renew {
        res.headers_mut()
            .insert("x-trust-renew", HeaderValue::from_static("1"));
    }
    res
}

#[cfg(test)]
mod tests;
