//! Ordered rules on the signed-in recipient's unsealed Letters.

use crate::{
    api::{ApiError, ApiErrorBody, Authed},
    db::letters::rules::{self, LetterRules},
    state::AppState,
};
use axum::{Json, extract::State};

/// Read the caller's ordered Letter rules.
///
/// Only this recipient can see their own filters and actions.
#[utoipa::path(get, path="/api/v1/letters/rules", operation_id="letters_rules",tag="Letters",
    responses((status=200,description="The recipient's rules in order.",body=LetterRules),
        (status=401,description="A signed-in account is required.",body=ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn get(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<LetterRules>, ApiError> {
    rules::get(&state.read(), &user.username)
        .await
        .map(Json)
        .map_err(super::db_error)
}

/// Replace the caller's Letter rules.
///
/// Only new, accepted, unsealed deliveries are filtered. An empty list removes the rules.
#[utoipa::path(put, path="/api/v1/letters/rules", operation_id="letters_rules_save",tag="Letters",
    request_body=LetterRules,
    responses((status=200,description="The saved rules in order.",body=LetterRules),
        (status=400,description="Too many rules or an invalid match.",body=ApiErrorBody),
        (status=401,description="A signed-in account is required.",body=ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn save(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(mut data): Json<LetterRules>,
) -> Result<Json<LetterRules>, ApiError> {
    if !data.validate() {
        return Err(ApiError::invalid(
            "Use up to 32 rules with 1 to 200 characters of plain text each.",
            "rules",
        ));
    }
    rules::save(&state.db, &user.username, &data)
        .await
        .map_err(super::db_error)?;
    Ok(Json(data))
}
