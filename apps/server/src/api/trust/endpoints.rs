//! The proof-of-work endpoints: a challenge, the token its solution buys, and the state of a
//! token. `redeem` checks a solution for a handler that asks for one of its own.

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use rchat_pow::service::{
    Ask, Bootstrap, Challenge, Error, Issued, Purpose, Signals, Solution, Solved, Trust,
};
use rchat_settings::items as st;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::asker::{self, Asker};
use super::settings::PowSettings;
use super::stats::Stat;
use crate::api::{ApiError, ApiErrorBody, resolve_caller};
use crate::limits::bucket::Policy;
use crate::state::AppState;

const INVALID: &str = "Invalid or expired challenge";
const TOO_MANY: &str = "Too many requests. Try again later";
const TRY_AGAIN: &str = "Try again soon";

/// What a caller asks a challenge for. Every field may be left out.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct ChallengeAsk {
    /// `general` (the default) for a token that pays for API requests, `signin` for one that
    /// pays for sign-in, sign-up and recovery attempts, or `page` for the page check (while it
    /// is on).
    #[serde(default)]
    #[schema(example = "general")]
    class: Option<String>,
    /// The algorithms the caller solves. Left out: `["s256"]`.
    #[serde(default)]
    algs: Option<Vec<String>>,
    /// The least work the challenge asks for, in expected tries.
    #[serde(default)]
    min_work: u64,
    /// For `signin`: the username the sign-in will name, as it will be sent.
    #[serde(default)]
    username: Option<String>,
}

/// How long the challenge takes on three kinds of device, in milliseconds.
#[derive(Debug, Serialize, ToSchema)]
pub struct SolveEstimate {
    /// On a laptop with four threads.
    laptop_ms: u64,
    /// On a typical phone with four threads.
    phone_ms: u64,
    /// On a slow phone with four threads.
    slow_phone_ms: u64,
}

/// A challenge to solve.
#[derive(Debug, Serialize, ToSchema)]
pub struct ChallengeAnswer {
    /// The sealed challenge. Send it back as it is with the solution.
    #[schema(example = "c1.1.eyJ2IjoxfQ.GEhvC5Yc2YNzTBA-0S5uGQ")]
    challenge: String,
    /// The algorithm: `s256`.
    alg: String,
    /// How many sub-puzzles it has. Each needs its own nonce.
    #[schema(example = 16)]
    k: u32,
    /// A try wins when its value is below this number, a decimal string.
    #[schema(example = "281474976710656")]
    target: String,
    /// The expected tries for the whole challenge.
    #[schema(example = 1048576)]
    work: u64,
    /// When the challenge stops being accepted, in Unix seconds.
    expires_at: u64,
    /// How long it takes to solve.
    estimate: SolveEstimate,
}

/// A solved challenge.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SolutionBody {
    /// The challenge as it was sent.
    challenge: String,
    /// The winning nonce of each sub-puzzle in order: 16 lowercase hex digits each, the nonce's
    /// 8 bytes little endian.
    nonces: String,
    /// How long the solve took, in milliseconds. Only counted.
    #[serde(default)]
    elapsed_ms: Option<u64>,
}

/// A trust token.
#[derive(Debug, Serialize, ToSchema)]
pub struct TokenAnswer {
    /// Send it in `X-Trust-Token`.
    #[schema(example = "t1.1.eyJ2IjoxfQ.GEhvC5Yc2YNzTBA-0S5uGQ")]
    token: String,
    /// `general` or `signin`.
    kind: String,
    /// When it stops being accepted, in Unix seconds.
    expires_at: u64,
    /// The units it pays for, or for `signin` the attempts.
    budget: u32,
    /// When to get the next one: at 80% of its life.
    renew_at: u64,
    /// The work its solution proved.
    level: u64,
}

/// The state of the token a request sent.
#[derive(Debug, Serialize, ToSchema)]
pub struct TokenStatus {
    /// Whether the token is accepted for this caller. The other fields are set when it is.
    valid: bool,
    /// `general` or `signin`.
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    /// When it stops being accepted, in Unix seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
    /// The units or attempts it has left.
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining: Option<u32>,
    /// The work its solution proved.
    #[serde(skip_serializing_if = "Option::is_none")]
    level: Option<u64>,
}

/// Which tokens this caller needs.
#[derive(Debug, Serialize, ToSchema)]
pub struct TokenNeeds {
    /// For API requests.
    general: bool,
    /// For sign-in, sign-up and recovery.
    signin: bool,
}

/// Whether proof of work asks for tokens, and the state of the token the request sent.
#[derive(Debug, Serialize, ToSchema)]
pub struct TrustStatus {
    /// Always true: the endpoint answers 404 while proof of work is off.
    enabled: bool,
    /// Null when the request sent no token.
    token: Option<TokenStatus>,
    /// Which tokens this caller needs.
    needs: TokenNeeds,
}

fn off() -> ApiError {
    ApiError::off_site(StatusCode::NOT_FOUND, "Not found", &st::FEATURE_POW)
}

/// The answer to a refusal of the service on a bootstrap path.
fn refused(error: Error) -> ApiError {
    use crate::log::security::{Kind, puzzle};
    match error {
        Error::Disabled => off(),
        Error::Invalid | Error::Required(_, _) | Error::Exhausted | Error::NoToken => {
            puzzle(Kind::PowFailed);
            ApiError::invalid(INVALID, "challenge")
        }
        Error::Algorithm => ApiError::invalid("No supported algorithm", "algs"),
        Error::Wait(seconds) => {
            puzzle(Kind::PowWait);
            ApiError::rate(TOO_MANY, Some(u64::from(seconds)))
        }
        Error::Unavailable => ApiError::unavailable(TRY_AGAIN, None),
        Error::Settings => ApiError::internal("proof-of-work settings out of range"),
    }
}

/// Counts the request against the caps every copy shares, where the instance has a Redis. The
/// service counts it on this copy either way.
async fn shared_cap(state: &AppState, path: Bootstrap, asker: &Asker) -> Result<(), ApiError> {
    let Some(shared) = state.bus.as_ref().map(crate::bus::Bus::shared) else {
        return Ok(());
    };
    let (name, each) = path.cap();
    let (requester, wide) = asker.shares();
    for (key, limit) in [
        (format!("pow:{name}:w:{wide}"), each * 100),
        (format!("pow:{name}:r:{requester}"), each),
    ] {
        let window = Policy::Window {
            limit,
            window: Duration::from_secs(60),
        };
        if let Some(Err(wait)) = shared.try_take(&key, window, 1.0).await {
            return Err(ApiError::rate(TOO_MANY, Some(wait.as_secs().max(1))));
        }
    }
    Ok(())
}

/// The address check is available even when solving is disabled.
pub(crate) async fn network_cap(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let caller = resolve_caller(state, headers).await?;
    let asker = Asker::of(headers, caller.as_ref());
    shared_cap(state, Bootstrap::NetworkSelf, &asker).await?;
    let request = asker.request()?;
    state
        .trust
        .run(state, &[], |trust, now| {
            trust.bootstrap(Bootstrap::NetworkSelf, &request, now)
        })
        .await?
        .map_err(refused)
}

/// The caller and the settings of a bootstrap request, counted against the shared caps.
async fn begin(
    state: &AppState,
    headers: &HeaderMap,
    path: Bootstrap,
) -> Result<(Asker, std::sync::Arc<PowSettings>), ApiError> {
    let settings = PowSettings::cached(&state.db, &state.limits).await;
    if !settings.core.enabled {
        return Err(off());
    }
    let caller = resolve_caller(state, headers).await?;
    let asker = Asker::of(headers, caller.as_ref());
    shared_cap(state, path, &asker).await?;
    Ok((asker, settings))
}

/// Get a challenge
///
/// The first step to a trust token. Send the session's bearer token for a token of that
/// session; without one, send the device's `X-Trust-Client` id, and the challenge is for that
/// device at its network address. A `signin` challenge is always for the device, its address
/// and the `username`. The answer is the same for any username. Each caller gets 30 a minute.
#[utoipa::path(post, path = "/api/v1/pow/challenge", tag = "Trust", operation_id = "pow_challenge", request_body = ChallengeAsk, responses((status = 200, description = "The challenge", body = ChallengeAnswer), (status = 400, description = "`Unknown class` or `No supported algorithm` (reason `invalid`)", body = ApiErrorBody), (status = 404, description = "Proof of work is off on this site (reason `off_site`, control `pow`)", body = ApiErrorBody), (status = 429, description = "`Too many requests. Try again later` (reason `rate`, `Retry-After`): too many challenges from this caller or its network, or the caller is asked to wait before it may solve again", body = ApiErrorBody), (status = 503, description = "`Try again soon`", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn challenge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(ask): Json<ChallengeAsk>,
) -> Result<Json<ChallengeAnswer>, ApiError> {
    let (asker, settings) = begin(&state, &headers, Bootstrap::Challenge).await?;
    let ChallengeAsk {
        class,
        algs,
        min_work,
        username,
    } = ask;
    let purpose = match class.as_deref() {
        None | Some("general") => Purpose::General,
        Some("signin") => Purpose::Signin,
        Some("page") => Purpose::Page,
        Some(_) => return Err(ApiError::invalid("Unknown class", "class")),
    };
    let algs = algs.unwrap_or_else(|| vec!["s256".to_string()]);
    let algorithms: Vec<&str> = algs.iter().map(String::as_str).collect();
    let username = username.filter(|_| purpose == Purpose::Signin);
    let failures = super::score::failures(&state, asker.group(), username.as_deref()).await;
    let signals = Signals {
        failed_group_user: failures.group_user,
        failed_wide_user: failures.wide_user,
        other_failures: failures.other,
        suspect: settings
            .suspect_ranges
            .iter()
            .any(|range| range.contains(asker.group())),
        policy_weight: match super::policy::judge(
            &state.trust.policy(),
            &axum::http::Method::POST,
            "/pow/challenge",
            &headers,
            asker.group(),
            asker.signed_in(),
        ) {
            super::policy::Said::Weigh(weight) | super::policy::Said::Challenge(weight) => weight,
            super::policy::Said::Allow | super::policy::Said::Deny { .. } => 0,
        },
        in_flight: state.trust.score.in_flight(),
    };
    let request = asker.request()?;
    let ask = Ask {
        purpose,
        algorithms: &algorithms,
        username: username.as_deref(),
        min_work,
        page_cookie: None,
    };
    let made = state
        .trust
        .run(&state, &[], |trust, now| {
            trust.challenge(&request, ask, signals, now)
        })
        .await?;
    let stat = match &made {
        Ok(_) => Some(Stat::Challenge),
        Err(Error::Wait(_)) => Some(Stat::Wait),
        Err(_) => None,
    };
    if let Some(stat) = stat {
        super::stats::count(&state, stat).await;
    }
    let made = made.map_err(refused)?;
    let Challenge {
        challenge,
        alg,
        k,
        target,
        work,
        expires_at,
        estimate,
    } = made;
    Ok(Json(ChallengeAnswer {
        challenge,
        alg: alg.to_string(),
        k,
        target,
        work,
        expires_at,
        estimate: SolveEstimate {
            laptop_ms: estimate.laptop_ms,
            phone_ms: estimate.phone_ms,
            slow_phone_ms: estimate.slow_phone_ms,
        },
    }))
}

/// Trade a solution for a token
///
/// Send the challenge and its nonces with the same bearer token (or none) and the same
/// `X-Trust-Client` id as the challenge request. A solution buys one token. Every refusal has
/// one message: a challenge that is not this site's or this caller's, that expired or was
/// already used, or nonces that don't win. Each caller gets 60 a minute.
#[utoipa::path(post, path = "/api/v1/pow/token", tag = "Trust", operation_id = "pow_token", request_body = SolutionBody, responses((status = 200, description = "The token", body = TokenAnswer), (status = 400, description = "`Invalid or expired challenge` (reason `invalid`)", body = ApiErrorBody), (status = 404, description = "Proof of work is off on this site (reason `off_site`, control `pow`)", body = ApiErrorBody), (status = 429, description = "`Too many requests. Try again later` (reason `rate`, `Retry-After`)", body = ApiErrorBody), (status = 503, description = "`Try again soon`: this copy holds too many used solutions right now", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SolutionBody>,
) -> Result<Json<TokenAnswer>, ApiError> {
    let (asker, _) = begin(&state, &headers, Bootstrap::Token).await?;
    let request = asker.request()?;
    let solution = Solution {
        challenge: &body.challenge,
        nonces: &body.nonces,
        username: None,
    };
    let issued = state
        .trust
        .run(&state, &[&body.challenge], |trust, now| {
            let issued = trust.token(&request, solution, now)?;
            Ok((issued, trust.spent_key(&body.challenge)))
        })
        .await?;
    let refused_solution = async || {
        super::score::failed(&state, asker.group()).await;
        super::stats::count(&state, Stat::Failed).await;
        refused(Error::Invalid)
    };
    let (issued, spent) = match issued {
        Ok(issued) => issued,
        Err(Error::Invalid) => return Err(refused_solution().await),
        Err(e) => return Err(refused(e)),
    };
    if let Some((r, until)) = spent
        && !super::meter::first_use(&state, &r, until).await
    {
        return Err(refused_solution().await);
    }
    super::stats::count(&state, Stat::Token).await;
    if let Some(millis) = body.elapsed_ms {
        super::stats::solved_in(&state, millis);
    }
    Ok(Json(answer(issued)))
}

fn answer(issued: Issued) -> TokenAnswer {
    let Issued {
        token,
        kind,
        expires_at,
        budget,
        renew_at,
        level,
    } = issued;
    TokenAnswer {
        token,
        kind: kind.name().to_string(),
        expires_at,
        budget,
        renew_at,
        level,
    }
}

/// Read the state of a trust token
///
/// Send the token in `X-Trust-Token` as on any request, with the bearer token for a session's
/// token. A sign-in token for a username reads as not valid here. Each caller gets 30 a minute.
#[utoipa::path(get, path = "/api/v1/pow/status", tag = "Trust", operation_id = "pow_status", responses((status = 200, description = "The state", body = TrustStatus), (status = 404, description = "Proof of work is off on this site (reason `off_site`, control `pow`)", body = ApiErrorBody), (status = 429, description = "`Too many requests. Try again later` (reason `rate`, `Retry-After`)", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<TrustStatus>, ApiError> {
    let (asker, _) = begin(&state, &headers, Bootstrap::Status).await?;
    let request = asker.request()?;
    let sent = asker::token(&headers);
    let read = |trust: &mut Trust, now: u64| -> Result<_, Error> {
        let needs = trust.needs(&request);
        let token = match sent {
            Some(wire) => Some(trust.status(&request, wire, now)?),
            None => {
                trust.bootstrap(Bootstrap::Status, &request, now)?;
                None
            }
        };
        Ok((needs, token))
    };
    let (needs, mut token) = state
        .trust
        .run(&state, sent.as_slice(), read)
        .await?
        .map_err(refused)?;
    if let Some(Some(status)) = &mut token
        && let Some(total) = super::meter::shared_count(&state, status.meter_id()).await
    {
        state.trust.with(|trust| trust.meter_seen(status, total));
    }
    Ok(Json(TrustStatus {
        enabled: true,
        token: token.map(|held| match held {
            Some(status) => TokenStatus {
                valid: true,
                kind: Some(status.kind.name().to_string()),
                expires_at: Some(status.expires_at),
                remaining: Some(status.remaining),
                level: Some(status.level),
            },
            None => TokenStatus {
                valid: false,
                kind: None,
                expires_at: None,
                remaining: None,
                level: None,
            },
        }),
        needs: TokenNeeds {
            general: needs.general,
            signin: needs.signin,
        },
    }))
}

/// Checks the solution of a `general` challenge as `POST /api/v1/pow/token` does and spends
/// it, without making a token. For a handler that asks for a solution of its own: the caller
/// is the request's, and a solution counts once here or at the token endpoint. Refusals are
/// the token endpoint's and spend nothing.
pub async fn redeem(
    state: &AppState,
    headers: &HeaderMap,
    challenge: &str,
    nonces: &str,
    minimum: u64,
) -> Result<Solved, ApiError> {
    if !PowSettings::cached(&state.db, &state.limits)
        .await
        .core
        .enabled
    {
        return Err(off());
    }
    let caller = resolve_caller(state, headers).await?;
    let asker = Asker::of(headers, caller.as_ref());
    let request = asker.request()?;
    let solution = Solution {
        challenge,
        nonces,
        username: None,
    };
    let (solved, spent) = state
        .trust
        .run(state, &[challenge], |trust, now| {
            let solved = trust.redeem(&request, solution, minimum, now)?;
            Ok((solved, trust.spent_key(challenge)))
        })
        .await?
        .map_err(refused)?;
    match spent {
        Some((r, until)) if !super::meter::first_use(state, &r, until).await => {
            Err(refused(Error::Invalid))
        }
        _ => Ok(solved),
    }
}

#[cfg(test)]
mod tests;
