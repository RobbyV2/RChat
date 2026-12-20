//! Presses on the buttons and menus of automation posts.

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::api::access::{Proof, resolve_message};
use crate::api::{ApiError, ApiErrorBody, Authed, Settings};
use crate::automations::press::{self, FeedbackBody};
use crate::state::AppState;

/// The options picked in a menu.
#[derive(Deserialize, ToSchema)]
pub struct PressReq {
    /// The `value`s of the options picked, for a select menu; left out for a button.
    #[serde(default)]
    pub values: Vec<String>,
}

/// Press a button or menu
///
/// Presses component `cid` of an automation's message. A role button, or a menu whose options
/// carry roles, gives or takes the presser's roles as the automation that posted the message:
/// only roles within Mention everyone unless the role panel marks the role "May give
/// permissions", checked at every press. A `run` button, or a menu without roles, runs the
/// automations of the server whose `component` trigger names `cid`. The press waits up to 2
/// seconds for its runs; `more` says some went on after that. The answer is for the presser
/// alone. Needs read access to the message, membership let in (not waiting or locked by the
/// rules), no timeout, and automations on in the place. `COMPONENT_PRESSES_PER_10S` presses per 10
/// seconds per account (10 by default); the same press repeated within 2 seconds answers as the
/// first did without acting again. `link`
/// and `jump` buttons are followed by the app and take no press.
#[utoipa::path(post, path = "/api/v1/messages/{id}/components/{cid}", tag = "Messages", params(("id" = i64, Path, description = "Message id"), ("cid" = String, Path, description = "The component's `cid`")), request_body = PressReq, responses((status = 200, description = "What came of the press", body = FeedbackBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "Not a member of the channel's server, `Finish joining this server first`, `Agree to the updated rules to keep talking`, timed out, or automations are off for the server or channel (with a reason)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message or component, not an automation's message, a `link` or `jump` button, options the menu doesn't offer, or a message you cannot read; identical responses. Also automations off on the site (with a reason)", body = ApiErrorBody), (status = 429, description = "`Too many presses`, with `retry_after`", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn press_component(
    State(state): State<AppState>,
    Path((id, cid)): Path<(i64, String)>,
    Authed(user): Authed,
    Json(req): Json<PressReq>,
) -> Result<Json<FeedbackBody>, ApiError> {
    let resolved = resolve_message(&state.db, id, Some(&user), &Proof::none()).await?;
    let switches = resolved.switches(&Settings::cached(&state.db).await);
    let right = resolved.press_right(&state.db, &switches).await?;
    Ok(Json(
        Box::pin(press::press(&state, &right, &user, &cid, &req.values)).await?,
    ))
}
