//! The voice seat of a signed ServersService.Realtime connection. Its name
//! comes from the authenticated stream, never from a client frame. In particular
//! a remote member has no local account to pass to ws_voice_channel.
use super::{membership, not_found, peers, permitted};
use crate::{
    api::{
        self, ApiError, Settings, SettingsExt,
        access::{self, Proof, ResolvedChannel, perms::held, switches::Switches},
    },
    automations::produce,
    db::{self, AvatarKind, ChannelKind, User},
    hub::Audio,
    state::AppState,
    ws::{self, WsEvent},
};
use axum::http::StatusCode;
use rchat_access_policy::Switch;
use rchat_fed::{
    health::Dir,
    servers::{REALTIME, Status},
};
use rchat_settings::features::{Calls, ScreenShare, Video};
use rchat_wire::{ClientMsg, VoiceStageAction};
use serde_json::Value;
use std::borrow::Cow;

mod sfu;
pub(super) use sfu::{HolderSfu, sfu_outbound};

fn video(msg: &ClientMsg) -> (bool, bool) {
    match msg {
        ClientMsg::VoiceAudio { camera, screen, .. } => (*camera, *screen),
        ClientMsg::RtcSignal { payload, .. } => {
            let publishing = |flag: &str, source: &str| {
                payload
                    .get(flag)
                    .is_some_and(|v| v.as_bool() != Some(false))
                    || payload
                        .get("sources")
                        .and_then(|s| s.get(source))
                        .is_some_and(|v| !v.is_null())
            };
            (publishing("cam", "camera"), publishing("screen", "screen"))
        }
        _ => (false, false),
    }
}

fn media(switches: &Switches, camera: bool, screen: bool) -> Result<(), ApiError> {
    if camera {
        switches.on::<Video>()?;
    }
    if screen {
        switches.on::<ScreenShare>()?;
    }
    Ok(())
}

/// Member-instance policy, in addition to the stream's authentication and
/// active membership checks. Text subscriptions and cleanup need no Calls.
pub(super) async fn outbound(
    state: &AppState,
    username: &str,
    msg: &ClientMsg,
) -> Result<(), ApiError> {
    match msg {
        ClientMsg::VoiceLeave | ClientMsg::Typing { .. } | ClientMsg::TypingStop { .. } => {
            return Ok(());
        }
        ClientMsg::VoiceJoin { .. }
        | ClientMsg::VoiceAudio { .. }
        | ClientMsg::VoiceStage { .. }
        | ClientMsg::RtcSignal {
            channel_id: Some(_),
            dm_id: None,
            ..
        } => {}
        _ => return Err(not_found()),
    }
    if !api::names::could_be_username(username)
        || !api::access_profiles::policy_for(&state.db, username)
            .await?
            .enabled(Switch::Calls)
    {
        return Err(not_found());
    }
    let switches = Switches::site(&Settings::cached(&state.db).await);
    switches.on::<Calls>()?;
    let (camera, screen) = video(msg);
    media(&switches, camera, screen)
}

struct Room {
    channel: ResolvedChannel,
    switches: Switches,
    // A stage audience mute is temporary. Never broadcast it as a
    // permission mute, which would survive promotion to speaker.
    silenced: bool,
    speak: bool,
    video: bool,
}

/// Recheck against the primary, even when a stream was opened before the
/// latest ban, role change or deletion. No guest proof or staff fallback.
async fn room(state: &AppState, user: &str, server: &str, id: i64) -> Result<Room, ApiError> {
    let db = &state.db;
    let (local, host) = user.split_once('@').ok_or_else(not_found)?;
    let origin = peers::origin(host).ok_or_else(not_found)?;
    if local.is_empty() || origin.authority() != host || ws::is_guest(user) {
        return Err(not_found());
    }
    permitted(db, &origin, REALTIME, Dir::In).await?;
    let display: String = sqlx::query_scalar(
        "SELECT display_name FROM fed_people WHERE name=$1 AND username=$2 AND host=$3
         AND gone_at IS NULL AND NOT EXISTS(SELECT 1 FROM users WHERE username=$1)",
    )
    .bind(user)
    .bind(local)
    .bind(host)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    let actor = User::stand_in(
        user.to_owned(),
        display,
        "!remote",
        AvatarKind::Identicon,
        None,
    );
    let channel = access::resolve_channel(db, id, Some(&actor), &Proof::none()).await?;
    if channel.kind() != ChannelKind::Voice || channel.server().member()?.name() != server {
        return Err(not_found());
    }
    membership(&mut *db.acquire().await?, server, &origin)
        .await?
        .check(
            &origin,
            state.limits.fed_remote_members_per_server,
            0,
            Status::Member,
        )
        .map_err(|_| not_found())?;
    let rights = channel.member_rights(db).await?;
    if !rights.holds(held::CONNECT) {
        return Err(not_found());
    }
    let switches = channel.switches(&Settings::cached(db).await);
    switches.on::<Calls>()?;
    let restricted = access::acting_refusal(db, server, user).await?.is_some();
    let silenced = restricted || !rights.holds(held::SPEAK);
    let active =
        !restricted && !state.hub.hushed(user, server) && state.hub.stage_can_send_audio(id, user);
    Ok(Room {
        channel,
        switches,
        silenced,
        speak: active && rights.holds(held::SPEAK),
        video: active && rights.holds(held::VIDEO),
    })
}

/// A keepalive may only extend a seat still held by this virtual connection.
/// A newer tab can take it even when both tabs are open on the same channel.
pub(super) async fn still_joined(
    state: &AppState,
    user: &str,
    conn: u64,
    server: &str,
    channel: i64,
) -> bool {
    state.hub.owns_voice(user, channel, conn)
        && room(state, user, server, channel).await.is_ok()
        && state.hub.in_room(server, channel, user)
        && state.hub.owns_voice(user, channel, conn)
}

/// Disconnect by connection, never by name. A delayed close from a previous
/// tab must not evict the new owner of the seat.
pub(super) async fn disconnect(state: &AppState, user: &str, conn: u64) {
    if let Some(id) = state.hub.seat_of(user, conn) {
        let _ = state.hub.drop_conn(user, conn).await;
        if !state.hub.voice_rooms_of(user).contains(&id) {
            produce::voice(state, id, user, false).await;
        }
    }
}

async fn join(
    state: &AppState,
    user: &str,
    conn: u64,
    server: &str,
    id: i64,
    muted: bool,
    deafened: bool,
) -> Result<(), ApiError> {
    if !state.hub.voice_ok(user) {
        return Err(ApiError::rate("Too many voice changes", None));
    }
    let before = room(state, user, server, id).await?;
    before.channel.timeout_gate(&state.db).await?;
    let muted_by_mod = api::rooms::controls::admit(state, id, user).await?;
    let capacity = before.channel.voice_capacity(
        state.limits.voice_room_max,
        before.channel.rights().holds(held::MOVE_MEMBERS),
    );
    let was = state.hub.voice_rooms_of(user);
    state
        .hub
        .voice_join_with(
            &before.switches.on::<Calls>()?,
            user,
            conn,
            (server, id),
            capacity,
            Audio::sound(muted || deafened || muted_by_mod || !before.speak, deafened),
        )
        .await
        .map_err(|e| ApiError::conflict(StatusCode::CONFLICT, e.message()))?;
    // As for a socket, the room could have closed while the hub was seating us.
    let current = match room(state, user, server, id).await {
        Ok(current) if state.hub.owns_voice(user, id, conn) => current,
        _ => {
            disconnect(state, user, conn).await;
            return Err(not_found());
        }
    };
    api::rooms::controls::joined(state, id, user).await?;
    for old in was.into_iter().filter(|old| *old != id) {
        produce::voice(state, old, user, false).await;
    }
    produce::voice(state, id, user, true).await;
    if current.silenced {
        state.hub.broadcast(WsEvent::VoiceMuted {
            server: server.to_owned(),
            channel_id: id,
            username: user.to_owned(),
            muted: true,
            staff: false,
        });
    }
    db::touch_interaction(&state.db, server, user).await?;
    Ok(())
}

pub(super) async fn dispatch(
    state: &AppState,
    user: &str,
    conn: u64,
    server: &str,
    msg: ClientMsg,
) -> Result<(), ApiError> {
    let id = match &msg {
        ClientMsg::VoiceJoin {
            channel_id,
            muted,
            deafened,
        } => return join(state, user, conn, server, *channel_id, *muted, *deafened).await,
        ClientMsg::VoiceLeave => {
            if state.hub.room_in(user, server) == state.hub.seat_of(user, conn) {
                disconnect(state, user, conn).await;
            }
            return Ok(());
        }
        ClientMsg::VoiceAudio { .. } => state.hub.seat_of(user, conn).ok_or_else(not_found)?,
        ClientMsg::RtcSignal {
            channel_id: Some(id),
            dm_id: None,
            ..
        }
        | ClientMsg::VoiceStage { channel_id: id, .. } => *id,
        _ => return Err(not_found()),
    };
    if !state.hub.owns_voice(user, id, conn) || !state.hub.in_room(server, id, user) {
        return Err(not_found());
    }
    let current = match room(state, user, server, id).await {
        Ok(room) => room,
        Err(e) => {
            disconnect(state, user, conn).await;
            return Err(e);
        }
    };
    let (camera, screen) = video(&msg);
    if (camera || screen) && !current.video {
        return Err(not_found());
    }
    media(&current.switches, camera, screen)?;
    if !state.hub.owns_voice(user, id, conn) {
        return Err(not_found());
    }
    match msg {
        ClientMsg::VoiceAudio {
            muted, deafened, ..
        } => {
            if !state.hub.audio_ok(user) {
                return Err(ApiError::rate("Too many audio changes", None));
            }
            state.hub.voice_audio(
                user,
                conn,
                Audio {
                    muted: muted || deafened || !current.speak,
                    deafened,
                    camera,
                    screen,
                },
            );
        }
        ClientMsg::RtcSignal {
            to, mut payload, ..
        } => {
            let to = to.to_lowercase();
            if user == to || ws::is_guest(&to) || !state.hub.rtc_shared(user, &to, Some(id), None) {
                return Err(not_found());
            }
            let object = payload.as_object_mut().ok_or_else(not_found)?;
            if !current.speak {
                object.insert("muted".into(), Value::Bool(true));
            }
            let bytes = serde_json::to_vec(&payload)
                .map_err(ApiError::internal)?
                .len();
            if bytes > ws::SIGNAL_MAX || !state.hub.signal_ok(user, bytes) {
                return Err(not_found());
            }
            state.hub.broadcast(WsEvent::RtcSignal {
                to,
                from: user.to_owned(),
                channel_id: Some(id),
                dm_id: None,
                payload,
            });
        }
        ClientMsg::VoiceStage { action, .. } => {
            current.channel.timeout_gate(&state.db).await?;
            // A scheduled stage also updates the durable event and reminder
            // state. Never manufacture that transition with a hub action.
            if let VoiceStageAction::Start {
                topic,
                event_id: Some(event_id),
            } = &action
            {
                use api::rooms::events::{StartRoomEvent, start_event};
                let actor = current.channel.server().viewer().ok_or_else(not_found)?;
                let _ = Box::pin(start_event(
                    axum::extract::State(state.clone()),
                    api::Authed(actor.clone()),
                    axum::extract::Path(id),
                    axum::Json(StartRoomEvent {
                        event_id: *event_id,
                        topic: Some(topic.clone()),
                        notify: None,
                    }),
                ))
                .await?;
                return Ok(());
            }
            let own_action = matches!(
                action,
                VoiceStageAction::RaiseHand | VoiceStageAction::LowerHand
            ) || matches!(&action, VoiceStageAction::MoveDown { username } if username == user);
            if !matches!(
                action,
                VoiceStageAction::Start { .. } | VoiceStageAction::Mute { .. }
            ) && !state.hub.stage_live(id)
            {
                return Err(not_found());
            }
            if !own_action {
                let event = state.hub.live_event(id);
                if event.is_some() || !current.channel.rights().holds(held::MOVE_MEMBERS) {
                    api::rooms::events::moderator(&state.db, &current.channel, user).await?;
                }
                match &action {
                    VoiceStageAction::Start { topic, .. }
                        if event.is_some()
                            || !(1..=120).contains(&topic.trim().chars().count()) =>
                    {
                        return Err(not_found());
                    }
                    VoiceStageAction::Spotlight { users } if users.len() > 4 => {
                        return Err(not_found());
                    }
                    VoiceStageAction::End => {
                        if let Some(event) = event
                            && !api::rooms::events::finish_by(state, id, event, user).await?
                        {
                            return Err(not_found());
                        }
                    }
                    _ => {}
                }
            }
            if !state.hub.owns_voice(user, id, conn) {
                return Err(not_found());
            }
            if api::rooms::controls::intercept(state, &current.channel, user, &action).await? {
                return Ok(());
            }
            if !state.hub.owns_voice(user, id, conn) {
                return Err(not_found());
            }
            state.hub.voice_stage(user, id, action);
        }
        _ => return Err(not_found()),
    }
    Ok(())
}

/// In addition to the stream's current server/channel access check. In
/// particular RTC negotiation is private even from another tab of the user.
pub(super) fn wants(
    state: &AppState,
    user: &str,
    conn: u64,
    server: &str,
    channel: i64,
    ev: &WsEvent,
) -> bool {
    match ev {
        WsEvent::RtcSignal {
            to,
            from,
            channel_id: Some(id),
            dm_id: None,
            ..
        } => {
            *id == channel
                && to == user
                && from != user
                && !ws::is_guest(from)
                && state.hub.owns_voice(user, channel, conn)
                && state.hub.in_room(server, channel, from)
        }
        WsEvent::VoiceEnded { at, .. } => {
            at.channel_id == Some(channel)
                && at.dm_id.is_none()
                && match (&at.server, &at.dm_users) {
                    (Some(s), None) => s == server,
                    (None, Some(users)) => users.len() == 1 && users[0] == user,
                    _ => false,
                }
        }
        WsEvent::VoiceState {
            server: s,
            channel_id,
            ..
        }
        | WsEvent::VoiceAudio {
            server: s,
            channel_id,
            ..
        }
        | WsEvent::VoiceMuted {
            server: s,
            channel_id,
            ..
        }
        | WsEvent::VoiceStage {
            server: s,
            channel_id,
            ..
        } => s == server && *channel_id == channel && state.hub.owns_voice(user, channel, conn),
        _ => false,
    }
}

/// A guest's opaque connection name stays at its own instance. This runs
/// at the stream serializer for both initial snapshots and later updates.
pub(super) fn for_relay(event: &WsEvent) -> Option<Cow<'_, WsEvent>> {
    let member = |name: &String| !ws::is_guest(name);
    match event {
        WsEvent::VoiceAudio { username, .. } | WsEvent::VoiceMuted { username, .. }
            if !member(username) =>
        {
            None
        }
        WsEvent::RtcSignal { from, to, .. } if !member(from) || !member(to) => None,
        WsEvent::VoiceState {
            server,
            channel_id,
            users,
            audio,
        } if users.iter().any(|u| !member(u))
            || audio
                .as_ref()
                .is_some_and(|seats| seats.iter().any(|s| !member(&s.username))) =>
        {
            Some(Cow::Owned(WsEvent::VoiceState {
                server: server.clone(),
                channel_id: *channel_id,
                users: users.iter().filter(|u| member(u)).cloned().collect(),
                audio: audio.as_ref().map(|seats| {
                    seats
                        .iter()
                        .filter(|s| member(&s.username))
                        .cloned()
                        .collect()
                }),
            }))
        }
        WsEvent::VoiceStage {
            server,
            channel_id,
            stage,
        } => {
            let mut stage = stage.clone();
            stage.speakers.retain(member);
            stage.hands.retain(member);
            stage.muted.retain(member);
            stage.spotlight.retain(member);
            Some(Cow::Owned(WsEvent::VoiceStage {
                server: server.clone(),
                channel_id: *channel_id,
                stage,
            }))
        }
        _ => Some(Cow::Borrowed(event)),
    }
}

/// A new participant must know about existing forced mutes before playing
/// any remote audio, even if nobody toggles their microphone again.
pub(super) async fn snapshot(
    state: &AppState,
    server: &str,
    channel: i64,
    user: &str,
    conn: u64,
) -> Result<Vec<WsEvent>, ApiError> {
    if !state.hub.owns_voice(user, channel, conn) || !state.hub.in_room(server, channel, user) {
        return Err(not_found());
    }
    let mut events = state.hub.voice_snapshot_for([&server.to_owned()], None);
    events.retain(|ev| wants(state, user, conn, server, channel, ev));
    let Some(WsEvent::VoiceState { users, audio, .. }) = events.first() else {
        return Err(not_found());
    };
    // An established WebRTC link does not need to signal again. Do not renew
    // an active video publisher whose role or media switches were revoked.
    if let Some(seat) = audio
        .as_ref()
        .and_then(|seats| seats.iter().find(|s| s.username == user))
        && (seat.camera || seat.screen)
    {
        let current = room(state, user, server, channel).await?;
        if !current.video {
            return Err(not_found());
        }
        media(&current.switches, seat.camera, seat.screen)?;
    }
    let muted = ws::calls::remote_silenced(state, server, channel, users).await?;
    if !state.hub.owns_voice(user, channel, conn) {
        return Err(not_found());
    }
    for username in muted {
        events.push(WsEvent::VoiceMuted {
            server: server.to_owned(),
            channel_id: channel,
            username,
            muted: true,
            staff: false,
        });
    }
    Ok(events)
}

#[cfg(test)]
#[path = "voice_tests.rs"]
mod tests;
