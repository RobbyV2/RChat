//! A first-party sign-in between two verified addresses of this site.
//! Only explicit consent is supported. No handler redirects a browser or
//! sends a credential to another host.
mod discovery;
mod file;
mod flow;
mod pairs;
mod session;
#[cfg(test)]
mod tests;

pub(crate) use discovery::discovery;
pub use discovery::{HandoffProof, HandoffSource};
pub(crate) use file::{FilePair, apply_file, export_file};
pub(crate) use flow::sweep;
pub(crate) use session::end_family;

use axum::{
    Json,
    extract::{
        Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::api::{
    ApiError, ApiErrorBody,
    access::not_found,
    auth::AuthResp,
    rare::{self, Rare},
    reauth::AuthedSession,
    trust::SigninPaid,
};
use crate::secret::{Handed, Secret};
use crate::state::AppState;
use pairs::Here;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PairQuery {
    /// Exact HTTPS origin requested by the target tab.
    pub(crate) to: String,
}

/// The sign-in choice the source may show for this verified target.
#[derive(Serialize, ToSchema)]
pub(crate) struct HandoffPair {
    /// Always "ask". Require a visible confirmation each time.
    mode: String,
    /// The target host, with its port if nonstandard. Show this prominently.
    host: String,
    /// Public instance name at the target, or its canonical host when unset.
    name: String,
}

/// Request sent on the source origin after the account holder presses Continue.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandoffMint {
    /// Exact canonical HTTPS origin of the intended destination.
    to: String,
    /// S256 PKCE challenge generated in the target tab, 43 base64url characters.
    challenge: String,
    /// Must be "consent". Silent continuation is refused.
    prompt: String,
}

/// A short-lived, single-use authorization for the target browser tab.
#[derive(Serialize, ToSchema)]
pub(crate) struct HandoffCode {
    /// 32 random bytes encoded as unpadded base64url. Return only in the URL
    /// fragment with the original state. Never send this in a query string.
    #[schema(value_type = String)]
    code: Handed,
}

/// Submitted on the target origin only after checking and consuming the tab's state.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandoffExchange {
    /// One-use code from the source, valid for 60 seconds.
    #[schema(value_type = String)]
    code: Secret,
    /// PKCE verifier retained only in the target tab, 43 to 128 characters.
    #[schema(value_type = String)]
    verifier: Secret,
    /// Optional single-line client label, up to 80 characters.
    label: Option<String>,
}

fn private<T: Serialize>(answer: T) -> Response {
    (
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Json(answer),
    )
        .into_response()
}

fn invalid_grant() -> ApiError {
    ApiError::invalid("invalid_grant", "code")
}

/// Check an explicit sign-in destination
///
/// Read on the source origin before showing the destination or choosing an account.
/// Only active, recently verified pairs are visible. No account information is returned.
/// Counts against RARE_REQUESTS_PER_HOUR and RARE_REQUESTS_PER_DAY per client address.
#[utoipa::path(get, path="/api/v1/auth/handoff/pair",tag="Auth",operation_id="handoff_pair",
    params(("to"=String, Query, description="Exact canonical HTTPS target origin")),
    responses(
        (status=200,description="Show a confirmation for this target",body=HandoffPair),
        (status=404,description="No eligible pair from this source",body=ApiErrorBody),
        (status=429,description="You've done this too often. Try again later. The wait is in Retry-After.",body=ApiErrorBody),
        (status=503,description="The pair could not be checked",body=ApiErrorBody)
    ),security(()))]
pub(crate) async fn handoff_pair(
    State(state): State<AppState>,
    query: Result<Query<PairQuery>, QueryRejection>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    rare::take(&state, Rare::HandoffPair, None)?;
    let Query(query) = query.map_err(|_| not_found())?;
    let here = Here::request(&state)
        .filter(|h| h.browser(&headers, false))
        .ok_or_else(not_found)?;
    let mut conn = state.db.acquire().await?;
    let pair = here
        .outgoing(&mut conn, &query.to, state.clock.unix())
        .await?
        .ok_or_else(not_found)?;
    Ok(private(pair.public()))
}

/// Approve a sign-in on another verified domain
///
/// The source must ask for explicit consent and send its own direct sign-in
/// session. The one-use code is bound to both addresses and the target tab's
/// S256 challenge. The source bearer token stays on the source origin.
/// Limited to 20 codes per session per minute and the strict sign-in bucket.
#[utoipa::path(post, path="/api/v1/auth/handoff",tag="Auth",operation_id="handoff_mint",
    request_body=HandoffMint, responses(
        (status=200,description="Single-use code for the approved target",body=HandoffCode),
        (status=400,description="Consent required, invalid challenge or account not eligible",body=ApiErrorBody),
        (status=401,description="A live session is required",body=ApiErrorBody),
        (status=403,description="Restricted session",body=ApiErrorBody),
        (status=404,description="No eligible pair or wrong session origin",body=ApiErrorBody),
        (status=429,description="Too many sign-in requests",body=ApiErrorBody),
        (status=503,description="The sign-in could not be approved",body=ApiErrorBody)
    ), security(("bearer"=[])))]
pub(crate) async fn handoff_mint(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    headers: HeaderMap,
    body: Result<Json<HandoffMint>, JsonRejection>,
) -> Result<Response, ApiError> {
    let here = Here::request(&state)
        .filter(|h| h.browser(&headers, true))
        .ok_or_else(not_found)?;
    let Json(input) = body.map_err(|_| ApiError::invalid("Invalid handoff request", "body"))?;
    let code = flow::mint(&state, &here, &session, &input).await?;
    Ok(private(HandoffCode { code }))
}

/// Exchange an approved sign-in code
///
/// Only the target origin may exchange the code. Present the verifier from
/// the same tab, without a bearer token. A failed attempt spends the code.
/// Replaying a successful exchange revokes only the session that code issued.
/// Subject to the strict sign-in bucket.
#[utoipa::path(post,path="/api/v1/auth/handoff/exchange",tag="Auth",operation_id="handoff_exchange",
    request_body=HandoffExchange, responses(
        (status=200,description="A new session bound to the target domain",body=AuthResp),
        (status=400,description="invalid_grant for expired, refused, malformed or used codes",body=ApiErrorBody),
        (status=429,description="Too many sign-in requests",body=ApiErrorBody),
        (status=503,description="The sign-in could not be completed",body=ApiErrorBody)
    ),security(()))]
pub(crate) async fn handoff_exchange(
    State(state): State<AppState>,
    paid: SigninPaid,
    headers: HeaderMap,
    body: Result<Json<serde_json::Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    // Extract the code even from a structurally invalid request so a wrong
    // verifier type, missing verifier or additional field cannot leave it live.
    let Json(value) = body.map_err(|_| invalid_grant())?;
    let input = HandoffExchange::deserialize(&value).ok();
    let code = match &input {
        Some(request) => request.code.expose().as_str(),
        None => value
            .get("code")
            .and_then(|v| v.as_str())
            .ok_or_else(invalid_grant)?,
    };
    let hash = flow::code_hash(code).ok_or_else(invalid_grant)?;
    let here = Here::request(&state)
        .filter(|h| h.browser(&headers, true) && !headers.contains_key(header::AUTHORIZATION));
    let response = flow::exchange(&state, here.as_ref(), &hash, input.as_ref()).await?;
    Ok(private(response.with_trust(&state, &paid).await))
}
