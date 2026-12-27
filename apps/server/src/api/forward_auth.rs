//! The authenticated page gives the browser a short-lived code. Only the API issues a session.
use crate::api::SettingsExt as _;
use axum::{
    Json,
    extract::{Query, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use super::{
    ApiError,
    oidc::{ExchangeReq, ExchangeResp},
    trust::SigninPaid,
};
use crate::{server::client_ip::ClientIp, sso::flow, state::AppState};

#[derive(Deserialize)]
pub(crate) struct Start {
    challenge: Option<String>,
    to: Option<String>,
}

fn error(status: StatusCode) -> Response {
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        if status == StatusCode::NOT_FOUND {
            "Not found"
        } else {
            "Invalid challenge"
        },
    )
        .into_response()
}

pub(crate) async fn start(
    State(state): State<AppState>,
    Query(query): Query<Start>,
    req: Request,
) -> Result<Response, ApiError> {
    let missing = || Ok(error(StatusCode::NOT_FOUND));
    if req.method() != axum::http::Method::GET {
        return missing();
    }
    let Some(config) = &state.sso.config.forward else {
        return missing();
    };
    let Some(peer) = ClientIp::direct_peer(req.extensions()) else {
        return missing();
    };
    let Some((identity, amr)) = config
        .identity(
            &state.sso,
            &crate::sso::groups::profile_groups(&state.db).await?,
            peer,
            req.headers(),
            state.clock.unix(),
        )
        .await
    else {
        return missing();
    };
    let Some(challenge) = query
        .challenge
        .filter(|c| rchat_identity::pkce::challenge_shape(c))
    else {
        return Ok(error(StatusCode::BAD_REQUEST));
    };
    let linked: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM sso_links WHERE issuer=$1 AND subject=$2")
            .bind(&identity.issuer)
            .bind(identity.subject.as_str())
            .fetch_optional(&state.db)
            .await?;
    if linked.is_none() {
        if !config.auto_create
            || !super::Settings::cached(&state.db)
                .await
                .registration
                .provider_signup()
        {
            return missing();
        }
        if config.first.as_ref() != Some(&identity.subject)
            && crate::db::accounts::any_account(&mut *state.db.acquire().await?).await? == 0
        {
            return missing();
        }
    }
    let to = rchat_pow::safe_target(query.to.as_deref().unwrap_or("/"));
    let code = flow::forward_code(&state, identity, amr, challenge, to).await?;
    Ok((
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, format!("/login/?forward_code={code}")),
            (header::CACHE_CONTROL, "no-store".into()),
            (header::REFERRER_POLICY, "no-referrer".into()),
        ],
    )
        .into_response())
}

/// Exchange a proxy sign-in code on the same browser.
///
/// Supply the original verifier. If the suggested account name is taken, repeat with a chosen
/// username. The exchange uses only the saved identity and never reads proxy identity headers.
#[utoipa::path(post, path="/api/v1/auth/forward/exchange", tag="Auth", operation_id="forward_exchange",
    request_body=ExchangeReq, responses(
        (status=200,description="Signed in or waiting for a username",body=ExchangeResp),
        (status=400,description="Invalid or expired code or invalid username",body=super::ApiErrorBody),
        (status=401,description="A local second factor is required",body=super::ApiErrorBody),
        (status=403,description="Sign-in refused by account or registration policy",body=super::ApiErrorBody),
        (status=429,description="Sign-in or request limit reached",body=super::ApiErrorBody)
    ), security(()))]
pub(crate) async fn forward_exchange(
    State(state): State<AppState>,
    paid: SigninPaid,
    Json(body): Json<ExchangeReq>,
) -> Result<Response, ApiError> {
    super::oidc::exchange_code(state, paid, body, super::oidc::Exchange::Forward).await
}

#[cfg(test)]
mod tests;
