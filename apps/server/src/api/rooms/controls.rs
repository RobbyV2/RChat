//! Room moderation, shared by scheduled and spontaneous stages.
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use rchat_wire::VoiceStageAction;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use super::events;
use crate::api::access::perms::held;
use crate::api::access::{Proof, ResolvedChannel, not_found, resolve_channel};
use crate::api::audit::{self, Action, Details};
use crate::api::{ApiError, Authed, OkResp, Settings, SettingsExt as _, ok};
use crate::db::{ChannelKind, User, lock_server};
use crate::hub::RoomControl;
use crate::state::AppState;

pub(super) mod announcement;
mod restrictions;
pub(crate) use restrictions::{admit, joined, sweep};

fn conflict(text: &str) -> ApiError {
    ApiError::conflict(StatusCode::CONFLICT, text)
}

async fn room(state: &AppState, user: &User, id: i64) -> Result<ResolvedChannel, ApiError> {
    let channel = resolve_channel(&state.db, id, Some(&user.plain()), &Proof::none()).await?;
    channel.server().member()?;
    if channel.kind() != ChannelKind::Voice || !channel.rights().view() {
        return Err(not_found());
    }
    let settings = Settings::cached(&state.db).await;
    channel
        .switches(&settings)
        .on::<rchat_settings::features::Calls>()?;
    if !crate::api::policy::effective(&state.db, Some(user))
        .await
        .calls()
    {
        return Err(ApiError::perm(
            "Calls are turned off for this account",
            "calls",
        ));
    }
    Ok(channel)
}

pub(super) async fn seated(
    state: &AppState,
    user: &User,
    id: i64,
    moderate: bool,
) -> Result<ResolvedChannel, ApiError> {
    let channel = room(state, user, id).await?;
    if !channel.rights().holds(held::CONNECT)
        || !state
            .hub
            .in_room(channel.server().name(), id, &user.username)
    {
        return Err(conflict("Join this room first"));
    }
    if moderate {
        events::moderator(&state.db, &channel, &user.username).await?;
    } else {
        channel.timeout_gate(&state.db).await?;
    }
    Ok(channel)
}

/// A moderator mute currently in effect in this room.
#[derive(Serialize, ToSchema)]
pub struct RoomSilence {
    /// Username of the muted member.
    pub username: String,
    /// Expiry in Unix seconds, or `null` if the room must stay empty for five minutes.
    pub until: Option<i64>,
}

/// A room's live stage and the caller's own speaking invitation.
/// Only moderators see other members' pending invites, hands and room mutes.
#[derive(Serialize, ToSchema)]
pub struct RoomStatus {
    /// ID of the voice channel that hosts the room.
    pub channel_id: i64,
    /// Name of the server that contains the room.
    pub server: String,
    /// Whether the caller has permission to moderate this room.
    pub can_manage: bool,
    /// Whether the caller may notify `@everyone` when starting a stage.
    pub can_announce: bool,
    /// Whether a stage is live in this room.
    pub live: bool,
    /// Current stage topic, or `null` when no stage is live.
    pub topic: Option<String>,
    /// ID of the scheduled event on stage, or `null` if none is live.
    pub event_id: Option<i64>,
    /// Usernames of members currently on stage, including muted speakers.
    pub speakers: Vec<String>,
    /// Raised hands in queue order. Only moderators see hands other than their own.
    pub hands: Vec<String>,
    /// Up to four highlighted tiles, identified by username or `username:screen` for a share.
    pub spotlight: Vec<String>,
    /// Username of the moderator who invited the caller to speak, or `null` if no invite is pending.
    pub invited_by: Option<String>,
    /// Usernames of listeners with pending invitations. Empty for non-moderators.
    pub invited: Vec<String>,
    /// Active room mutes, including absent members. Non-moderators see only their own mute.
    pub muted: Vec<RoomSilence>,
}

/// Read the room's stage and your invitation.
///
/// Server members who can view the room can check the topic, speakers and spotlight
/// before joining. Moderators also see the full hand queue, pending invitations
/// and up to 1,000 active room mutes.
#[utoipa::path(get, path = "/api/v1/channels/{id}/room", tag = "Servers",
    params(("id" = i64, Path, description = "Room id")),
    responses((status = 200, description = "Current stage and moderation permissions", body = RoomStatus),
    (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn room_status(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<RoomStatus>, ApiError> {
    let channel = room(&state, &user, id).await?;
    let server = channel.server();
    let db = &state.db;
    let can_manage = crate::api::access::acting_refusal(db, server.name(), &user.username)
        .await?
        .is_none()
        && events::managed(db, server, &user.username)
            .await?
            .contains(&id);
    let mut stage = state.hub.room_stage(id).unwrap_or_default();
    if !can_manage {
        stage.hands.retain(|name| name == &user.username);
    }
    let rows = sqlx::query(
        "SELECT username, until FROM room_mutes WHERE channel_id=$1
         AND (until>$2 OR (until IS NULL AND (empty_since IS NULL OR empty_since>$5)))
         AND ($3=1 OR username=$4)
         ORDER BY username LIMIT 1000",
    )
    .bind(id)
    .bind(state.clock.unix())
    .bind(i64::from(can_manage))
    .bind(&user.username)
    .bind(state.clock.unix() - restrictions::EMPTY_GRACE)
    .fetch_all(db)
    .await?;
    let mut muted = Vec::new();
    for row in rows {
        muted.push(RoomSilence {
            username: row.try_get(0)?,
            until: row.try_get(1)?,
        });
    }
    Ok(Json(RoomStatus {
        channel_id: id,
        server: server.name().to_owned(),
        can_manage,
        can_announce: can_manage && announcement::allowed(&state, &channel).await?,
        live: stage.live,
        topic: stage.topic,
        event_id: stage.event_id,
        speakers: stage.speakers,
        hands: stage.hands,
        spotlight: stage.spotlight,
        invited_by: state.hub.invited_by(id, &user.username),
        invited: if can_manage {
            state.hub.stage_invited(id)
        } else {
            Vec::new()
        },
        muted,
    }))
}

/// How long a moderator's mute should apply.
#[derive(Deserialize, ToSchema)]
pub struct RoomMuteRequest {
    /// Use `empty` (default) until the room stays empty for five minutes, or `hour` or `day` for a fixed duration.
    pub span: Option<String>,
}

/// Mute a member across room reconnects.
///
/// A moderator in the room can mute a present member or replace the duration
/// of an existing mute. The mute applies in open rooms and survives stage changes.
#[utoipa::path(put, path = "/api/v1/channels/{id}/room/mutes/{username}", tag = "Servers", request_body = RoomMuteRequest,
    params(("id" = i64, Path, description = "Room id"), ("username" = String, Path, description = "Member name")),
    responses((status = 200, description = "Room mute applied", body = OkResp),
    (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn mute_member(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, username)): Path<(i64, String)>,
    Json(req): Json<RoomMuteRequest>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = seated(&state, &user, id, true).await?;
    restrictions::mute(
        &state,
        &channel,
        &user.username,
        &username,
        Some(req.span.as_deref().unwrap_or("empty")),
    )
    .await?;
    Ok(ok())
}

/// Lift a room mute, even while the member is away.
///
/// A moderator in the room can remove a member's mute before it expires.
/// This leaves the member's microphone setting, timeouts and stage role unchanged.
#[utoipa::path(delete, path = "/api/v1/channels/{id}/room/mutes/{username}", tag = "Servers",
    params(("id" = i64, Path, description = "Room id"), ("username" = String, Path, description = "Member name")),
    responses((status = 200, description = "Room mute removed", body = OkResp),
    (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn unmute_member(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, username)): Path<(i64, String)>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = seated(&state, &user, id, true).await?;
    restrictions::mute(&state, &channel, &user.username, &username, None).await?;
    Ok(ok())
}

/// Optional delay before a disconnected member may rejoin this room.
#[derive(Deserialize, ToSchema)]
pub struct DisconnectRequest {
    /// Omit to allow an immediate rejoin. Otherwise 5, 15, 60 or 1440 minutes.
    pub keep_out_minutes: Option<i64>,
}

/// Disconnect a member from this room with an optional rejoin delay.
///
/// A moderator in the room can remove a present member. Set `keep_out_minutes`
/// to prevent the member from returning to this room for the selected duration.
#[utoipa::path(post, path = "/api/v1/channels/{id}/room/disconnect/{username}", tag = "Servers", request_body = DisconnectRequest,
    params(("id" = i64, Path, description = "Room id"), ("username" = String, Path, description = "Member name")),
    responses((status = 200, description = "Member disconnected", body = OkResp),
    (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn disconnect_member(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, username)): Path<(i64, String)>,
    Json(req): Json<DisconnectRequest>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = seated(&state, &user, id, true).await?;
    restrictions::disconnect(
        &state,
        &channel,
        &user.username,
        &username,
        req.keep_out_minutes,
    )
    .await?;
    Ok(ok())
}

/// Start an unscheduled stage or update the topic of a live one.
#[derive(Deserialize, ToSchema)]
pub struct StartStage {
    /// Topic of 1 to 120 characters after trimming, with no control characters.
    pub topic: String,
    /// Use `none` (default) or `everyone`. A topic edit cannot send another announcement.
    pub notify: Option<String>,
}

/// Start a stage now or change the live topic.
///
/// A moderator in the room joins the new stage as a speaker. With permission
/// to mention everyone, the moderator can send one announcement at startup.
/// On a live stage this operation only changes the topic.
#[utoipa::path(post, path = "/api/v1/channels/{id}/stage", tag = "Servers", request_body = StartStage,
    params(("id" = i64, Path, description = "Room id")),
    responses((status = 200, description = "Live stage updated", body = OkResp),
    (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn start_stage(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<StartStage>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = seated(&state, &user, id, true).await?;
    let topic = req.topic.trim();
    if !(1..=120).contains(&topic.chars().count()) || topic.chars().any(char::is_control) {
        return Err(ApiError::invalid(
            "Enter a topic of 1 to 120 characters",
            "topic",
        ));
    }
    let everyone = match req.notify.as_deref() {
        None | Some("none") => false,
        Some("everyone") => true,
        _ => return Err(ApiError::invalid("Choose everyone or none", "notify")),
    };
    if everyone {
        announcement::authorize(&state, &channel).await?;
    }
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, channel.server().name()).await?;
    let notice = if everyone {
        if state.hub.stage_live(id) {
            return Err(conflict("This stage has already started"));
        }
        Some(
            announcement::store(
                &state,
                &mut tx,
                &channel,
                &user.username,
                topic,
                state.clock.unix(),
            )
            .await?,
        )
    } else {
        None
    };
    tx.commit().await?;
    state.hub.voice_stage(
        &user.username,
        id,
        VoiceStageAction::Start {
            topic: topic.to_owned(),
            event_id: None,
        },
    );
    if let Some(message) = notice {
        announcement::publish(&state, &channel, message).await?;
    }
    Ok(ok())
}

/// A moderator's invitation or immediate move to a live stage.
#[derive(Deserialize, ToSchema)]
pub struct SpeakerRequest {
    /// Username of a member currently in the room.
    pub username: String,
    /// Use `invite` to wait for acceptance or `move` to promote immediately.
    pub how: String,
    /// Required as `true` when moving another member directly. Older clients may activate the microphone.
    pub confirmed: Option<bool>,
}

/// Invite a listener to speak or move them to the stage.
///
/// A moderator in the room can invite a listener, which lowers their hand
/// and waits for a reply. Moving another member immediately requires confirmation.
/// Moderators can move themselves without confirmation.
#[utoipa::path(post, path = "/api/v1/channels/{id}/stage/speakers", tag = "Servers", request_body = SpeakerRequest,
    params(("id" = i64, Path, description = "Room id")),
    responses((status = 200, description = "Invitation or move sent", body = OkResp),
    (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn offer_speaker(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<SpeakerRequest>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = seated(&state, &user, id, true).await?;
    let action = match req.how.as_str() {
        "invite" => VoiceStageAction::Invite {
            username: req.username,
        },
        "move" if req.username == user.username || req.confirmed == Some(true) => {
            VoiceStageAction::MoveUp {
                username: req.username,
            }
        }
        "move" => {
            return Err(conflict(
                "Their app may turn their microphone on. Confirm the move first.",
            ));
        }
        _ => return Err(ApiError::invalid("Choose invite or move", "how")),
    };
    if !intercept(&state, &channel, &user.username, &action).await? {
        state.hub.voice_stage(&user.username, id, action);
    }
    Ok(ok())
}

/// The invited listener's response to a pending speaking invitation.
#[derive(Deserialize, ToSchema)]
pub struct InviteAnswer {
    /// Set to `true` to join the stage or `false` to remain a listener.
    pub accept: bool,
    /// Expected inviting moderator's username. A different inviter causes a conflict.
    pub by: Option<String>,
}

/// Accept or decline your pending invitation to speak.
///
/// Respond while both you and the inviting moderator are still in the room.
/// Acceptance requires an available speaker slot. Either response clears the invitation.
#[utoipa::path(post, path = "/api/v1/channels/{id}/stage/invite", tag = "Servers", request_body = InviteAnswer,
    params(("id" = i64, Path, description = "Room id")),
    responses((status = 200, description = "Invitation answered", body = OkResp),
    (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn answer_invite(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<InviteAnswer>,
) -> Result<Json<OkResp>, ApiError> {
    let _channel = seated(&state, &user, id, false).await?;
    let by = state
        .hub
        .invited_by(id, &user.username)
        .filter(|by| req.by.as_ref().is_none_or(|expected| expected == by))
        .ok_or_else(|| conflict("No invite to answer"))?;
    if !state
        .hub
        .room_control(
            id,
            RoomControl::Answer {
                username: user.username,
                by,
                accept: req.accept,
            },
        )
        .await
    {
        return Err(conflict("The invitation changed or the stage is full"));
    }
    Ok(ok())
}

/// Select which raised hands a moderator wants to lower.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LowerQuery {
    /// The listener whose hand to lower. Omit for all raised hands.
    pub username: Option<String>,
}

/// Lower one or all raised hands.
///
/// A moderator in a live room can specify a listener's `username` or omit it
/// to clear the queue. Each affected listener must wait ten minutes to raise
/// their hand again in this room.
#[utoipa::path(delete, path = "/api/v1/channels/{id}/stage/hands", tag = "Servers",
    params(("id" = i64, Path, description = "Room id"), LowerQuery),
    responses((status = 200, description = "Hands lowered", body = OkResp),
    (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn lower_hands(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(req): Query<LowerQuery>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = seated(&state, &user, id, true).await?;
    let mut hands = state
        .hub
        .room_stage(id)
        .filter(|s| s.live)
        .ok_or_else(|| conflict("No live stage"))?
        .hands;
    if let Some(name) = req.username {
        hands.retain(|u| *u == name);
    }
    if hands.is_empty() {
        return Err(conflict("No hands to lower"));
    }
    restrictions::lower(&state, &channel, &user.username, hands).await?;
    Ok(ok())
}

/// The common gate after the local or federated transport has checked its
/// seat and moderator authority. A true result consumed the command.
pub(crate) async fn intercept(
    state: &AppState,
    channel: &ResolvedChannel,
    user: &str,
    action: &VoiceStageAction,
) -> Result<bool, ApiError> {
    let id = channel.id();
    match action {
        VoiceStageAction::Mute { username, muted } => {
            restrictions::mute(state, channel, user, username, muted.then_some("empty")).await?;
            return Ok(true);
        }
        VoiceStageAction::MoveDown { username } => {
            events::moderation::check_target(state, channel, user, username, true).await?;
        }
        VoiceStageAction::RaiseHand => restrictions::can_raise(state, id, user).await?,
        VoiceStageAction::MoveUp { username } | VoiceStageAction::Invite { username } => {
            let stage = state
                .hub
                .room_stage(id)
                .filter(|s| s.live)
                .ok_or_else(|| conflict("No live stage"))?;
            if !state.hub.in_room(channel.server().name(), id, username)
                || crate::ws::is_guest(username)
            {
                return Err(conflict("This member is no longer in the room"));
            }
            if stage.speakers.len() >= 25 {
                return Err(conflict("The stage is full"));
            }
            if matches!(action, VoiceStageAction::Invite { .. }) {
                if !state
                    .hub
                    .room_control(
                        id,
                        RoomControl::Offer {
                            by: user.into(),
                            username: username.clone(),
                        },
                    )
                    .await
                {
                    return Err(conflict("This listener is no longer available"));
                }
                return Ok(true);
            }
        }
        VoiceStageAction::Spotlight { users } => {
            let stage = state
                .hub
                .room_stage(id)
                .filter(|s| s.live)
                .ok_or_else(|| conflict("No live stage"))?;
            if users.len() > 4
                || users.iter().any(|key| {
                    let name = key.strip_suffix(":screen").unwrap_or(key);
                    !stage.speakers.iter().any(|speaker| speaker == name)
                })
            {
                return Err(ApiError::invalid(
                    "Choose up to four speaker tiles",
                    "users",
                ));
            }
        }
        VoiceStageAction::Start { .. } | VoiceStageAction::End | VoiceStageAction::LowerHand => {}
    }
    Ok(false)
}

#[cfg(test)]
mod tests;
