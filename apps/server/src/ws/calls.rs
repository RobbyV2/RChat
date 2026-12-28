use crate::api::SettingsExt as _;
use std::time::Duration;

use sqlx::Row;
use tokio::time::Instant;

use super::access::{Access, channel_gate};
use super::conn::{Out, sent};
use super::event::{Updated, WsEvent};
use super::guests::{ACCOUNT_FOR_VOICE, admitted, guest_voice};
use super::p2p::{CALLING_TOO_OFTEN, RECONNECTING, TOO_FAST};
use super::protocol::{ClientMsg, Refused};
use super::{CallKind, SIGNAL_MAX};

use crate::api::Settings;
use crate::api::access::perms::held;
use crate::api::access::switches::{On, Switches};
use crate::api::access::{ws_dm_users, ws_voice_channel, ws_voice_rights, ws_voice_silenced};
use crate::api::messages::load_broadcast;
use crate::db::{ChannelKind, touch_interaction};
use crate::hub::{Audio, CallEnd, VOICE_EVERY};
use crate::state::AppState;
use rchat_settings::features::{Calls, P2pFeature, ScreenShare, Video};
use rchat_wire::VoiceStageAction;

pub(super) mod stage;

/// The refusal of a voice join without Connect in the channel.
pub(crate) const NO_CONNECT: &str = "You can't join this voice channel";
/// The refusal of a camera or a screen share without Video in the channel.
pub(crate) const NO_VIDEO: &str = "You can't share video in this voice channel";

async fn insert_call_log(
    state: &AppState,
    dm_id: i64,
    caller: &str,
    (kind, video): (CallKind, bool),
) -> Result<i64, sqlx::Error> {
    let kind = match kind {
        CallKind::Rtc => "rtc",
        CallKind::P2p => "p2p",
    };
    sqlx::query(
        "INSERT INTO messages(dm_id, author, content, kind, call_kind, call_video, created_at) VALUES($1, $2, '', 'call', $3, $4, $5) RETURNING id",
    )
    .bind(dm_id)
    .bind(caller)
    .bind(kind)
    .bind(i64::from(video))
    .bind(state.clock.unix())
    .fetch_one(&state.db)
    .await?
    .try_get(0)
}

async fn broadcast_call_log(state: &AppState, dm_id: i64, dm_users: Vec<String>, log_id: i64) {
    if let Ok(Some(message)) = load_broadcast(&state.read(), log_id).await {
        crate::api::dms::reopen_for(state, dm_id, &message.author.username, &dm_users).await;
        state.hub.broadcast(WsEvent::Message {
            at: crate::ws::At {
                server: None,
                channel_id: None,
                dm_id: Some(dm_id),
                dm_users: Some(dm_users),
            },
            message: Box::new(message),
        });
    }
}

async fn broadcast_call_update(state: &AppState, dm_users: Vec<String>, log_id: i64) {
    if let Ok(Some(message)) = load_broadcast(&state.read(), log_id).await {
        state.hub.broadcast(WsEvent::MessageUpdated {
            server: None,
            channel_id: None,
            update: Updated::full(message),
            dm_users,
        });
    }
}

async fn answer_call_log(state: &AppState, dm_users: Vec<String>, log_id: i64) {
    let res = sqlx::query(
        "UPDATE messages SET call_answered_at = $1 WHERE id = $2 AND call_answered_at IS NULL",
    )
    .bind(state.clock.unix())
    .bind(log_id)
    .execute(&state.db)
    .await;
    if matches!(res, Ok(r) if r.rows_affected() > 0) {
        broadcast_call_update(state, dm_users, log_id).await;
    }
}

/// Ends the call on DM `dm_id`, if there is one, for `user` (a block): a ringing call is logged
/// as declined.
pub(crate) async fn end_dm_call(state: &AppState, user: &str, dm_id: i64) {
    if let Ok(end) = state.hub.call_end(user, dm_id).await {
        finalize_call_log(state, end, true).await;
    }
}

pub(super) async fn finalize_call_log(state: &AppState, end: CallEnd, declined: bool) {
    let CallEnd {
        log_id,
        answered,
        dm_users,
    } = end;
    let outcome = match (answered, declined) {
        (true, _) => "completed",
        (false, true) => "declined",
        (false, false) => "missed",
    };
    let res = sqlx::query(
        "UPDATE messages SET call_ended_at = $1, call_outcome = $2 WHERE id = $3 AND call_ended_at IS NULL",
    )
    .bind(state.clock.unix())
    .bind(outcome)
    .bind(log_id)
    .execute(&state.db)
    .await;
    if matches!(res, Ok(r) if r.rows_affected() > 0) {
        broadcast_call_update(state, dm_users, log_id).await;
    }
}

/// Initial mute state for a signed remote member joining a voice room.
pub(crate) async fn remote_silenced(
    state: &AppState,
    server: &str,
    channel: i64,
    users: &[String],
) -> Result<std::collections::HashSet<String>, crate::api::ApiError> {
    ws_voice_silenced(
        &crate::ws::LAYER,
        &state.db,
        server,
        channel,
        users,
        state.clock.unix(),
    )
    .await
}

/// Whether `user` is in voice channel `channel` of `server` now.
pub fn in_voice(state: &AppState, server: &str, channel: i64, user: &str) -> bool {
    state.hub.in_room(server, channel, user)
}

/// Whether `user` is a joined participant of the call in DM `dm` now: an RTC call (not P2P) that
/// was answered, with them in it, the rule `rtc_shared` uses for DM signalling. A ringing call
/// does not count, unlike the busy check of `call_start`.
pub fn in_call(state: &AppState, dm: i64, user: &str) -> bool {
    state.hub.in_active_call(dm, user)
}

/// What a voice room's users are told when the instance turns calls off.
const CALLS_ENDED: &str = "Calls were turned off";

pub(crate) const CALLS_OFF: &str = "Calls are turned off on this site";
pub(crate) const P2P_OFF: &str = "P2P is turned off on this site";

pub(crate) enum CallRight<'a> {
    Rtc(On<'a, Calls>),
    P2p(On<'a, P2pFeature>),
}

impl CallRight<'_> {
    pub(crate) fn kind(&self) -> CallKind {
        match self {
            Self::Rtc(_on) => CallKind::Rtc,
            Self::P2p(_on) => CallKind::P2p,
        }
    }
}

#[cfg(test)]
impl CallRight<'static> {
    pub(crate) fn fixture(kind: CallKind) -> Self {
        match kind {
            CallKind::Rtc => Self::Rtc(On::fixture()),
            CallKind::P2p => Self::P2p(On::fixture()),
        }
    }
}

pub(super) fn voice_on(settings: &Settings) -> Result<On<'_, Calls>, Refused> {
    On::at_site(settings).ok_or_else(|| {
        crate::api::policy::refused(
            &rchat_settings::items::FEATURE_CALLS,
            crate::api::ApiError::perm(CALLS_OFF, "member"),
        )
        .into()
    })
}

fn switched_on(settings: &Settings, kind: CallKind) -> Result<CallRight<'_>, Refused> {
    match kind {
        CallKind::Rtc => voice_on(settings).map(CallRight::Rtc),
        CallKind::P2p => On::at_site(settings).map(CallRight::P2p).ok_or_else(|| {
            crate::api::policy::refused(
                crate::api::features::Feature::P2p.item(),
                crate::api::ApiError::perm(P2P_OFF, "member"),
            )
            .into()
        }),
    }
}

/// Ends what the instance's switches no longer allow: every voice room and every call through
/// the instance while `calls` is off, every P2P call while `p2p` is off. Nothing else changes:
/// the voice channels and the call logs stay.
pub(crate) async fn end_switched_off(state: &AppState) {
    let allowed = crate::api::policy::effective(&state.db, None).await;
    if !allowed.calls() {
        for (channel_id, users) in state.hub.rooms() {
            for user in users {
                state.hub.end_voice(&user, channel_id, CALLS_ENDED);
            }
        }
    }
    for (dm_id, kind, user) in state.hub.calls() {
        let off = match kind {
            CallKind::Rtc => !allowed.calls(),
            CallKind::P2p => !allowed.p2p(),
        };
        if off && let Ok(end) = state.hub.call_end(&user, dm_id).await {
            finalize_call_log(state, end, false).await;
        }
    }
}

/// A call of `kind` just started or grew: when its switch went off meanwhile, it ends with the
/// rest and the caller gets the refusal.
pub(super) async fn still_on(state: &AppState, kind: CallKind) -> Result<(), Refused> {
    match switched_on(&Settings::cached(&state.db).await, kind) {
        Ok(_) => Ok(()),
        Err(refusal) => {
            end_switched_off(state).await;
            Err(Refused::AfterJoin(Box::new(refusal)))
        }
    }
}

async fn call_settings(state: &AppState, user: &str) -> Result<Settings, Refused> {
    use rchat_access_policy::Switch;
    let mut settings = Settings::cached(&state.db).await;
    let mut conn = state.db.acquire().await?;
    settings.calls =
        crate::api::access_profiles::enabled_in(&mut conn, user, Switch::Calls, settings.calls)
            .await?;
    settings.p2p =
        crate::api::access_profiles::enabled_in(&mut conn, user, Switch::P2p, settings.p2p).await?;
    Ok(settings)
}

pub(super) async fn voice_msg(
    state: &AppState,
    user: &str,
    conn: u64,
    msg: ClientMsg,
) -> Result<(), Refused> {
    match msg {
        ClientMsg::VoiceJoin {
            channel_id,
            muted,
            deafened,
        } => {
            let settings = call_settings(state, user).await?;
            voice_on(&settings)?;
            let channel = ws_voice_channel(&crate::ws::LAYER, &state.db, user, channel_id).await?;
            if channel.kind() != ChannelKind::Voice {
                return Err(Refused::invalid("Not a voice channel", "channel_id"));
            }
            if channel.server().via() == crate::api::access::Via::Staff {
                return Err(Refused::perm("Join this server to use voice", "member"));
            }
            let rights = channel.member_rights(&state.db).await?;
            if !rights.holds(held::CONNECT) {
                return Err(Refused::perm(NO_CONNECT, "Connect"));
            }
            channel.timeout_gate(&state.db).await?;
            let switches = channel.switches(&settings);
            let on = switches.on::<Calls>()?;
            let server = channel.server().name().to_string();
            let room_muted = crate::api::rooms::controls::admit(state, channel_id, user).await?;
            let was = state.hub.voice_rooms_of(user);
            let ends = state
                .hub
                .voice_join_with(
                    &on,
                    user,
                    conn,
                    (&server, channel_id),
                    channel.voice_capacity(
                        state.limits.voice_room_max,
                        rights.holds(held::MOVE_MEMBERS),
                    ),
                    Audio::sound(muted || room_muted, deafened),
                )
                .await?;
            for end in ends {
                finalize_call_log(state, end, false).await;
            }
            still_on(state, CallKind::Rtc).await?;
            // A server can close its voice channels while this join is waiting for the hub.
            let allowed = ws_voice_channel(&crate::ws::LAYER, &state.db, user, channel_id)
                .await
                .and_then(|current| current.switches(&settings).on::<Calls>().map(|_| ()));
            if let Err(refusal) = allowed {
                state.hub.end_voice(user, channel_id, refusal.error());
                return Err(Refused::AfterJoin(Box::new(refusal.into())));
            }
            if let Err(refusal) = crate::api::rooms::controls::joined(state, channel_id, user).await
            {
                return Err(Refused::AfterJoin(Box::new(refusal.into())));
            }
            let now = state.hub.voice_rooms_of(user);
            for left in was.into_iter().filter(|c| !now.contains(c)) {
                crate::automations::produce::voice(state, left, user, false).await;
            }
            crate::automations::produce::voice(state, channel_id, user, true).await;
            if !rights.holds(held::SPEAK)
                || crate::api::access::acting_refusal(&state.db, &server, user)
                    .await?
                    .is_some()
            {
                state.hub.broadcast(WsEvent::VoiceMuted {
                    server: server.clone(),
                    channel_id,
                    username: user.to_string(),
                    muted: true,
                    staff: false,
                });
            }
            Ok(touch_interaction(&state.db, &server, user).await?)
        }
        ClientMsg::VoiceLeave => {
            let rooms = state.hub.voice_rooms_of(user);
            state.hub.voice_leave(user).await;
            for channel in rooms {
                crate::automations::produce::voice(state, channel, user, false).await;
            }
            Ok(())
        }
        ClientMsg::VoiceAudio {
            muted,
            deafened,
            camera,
            screen,
        } => {
            let said = Audio {
                muted,
                deafened,
                camera,
                screen,
            };
            state
                .hub
                .voice_audio(user, conn, shown(state, user, conn, None, said).await);
            Ok(())
        }
        ClientMsg::VoiceStage { channel_id, action } => {
            let settings = call_settings(state, user).await?;
            voice_on(&settings)?;
            let channel = ws_voice_channel(&crate::ws::LAYER, &state.db, user, channel_id).await?;
            if channel.kind() != ChannelKind::Voice {
                return Err(Refused::invalid("Not a voice channel", "channel_id"));
            }
            channel.switches(&settings).on::<Calls>()?;
            channel.timeout_gate(&state.db).await?;
            let rights = channel.member_rights(&state.db).await?;
            if !rights.holds(held::CONNECT) || !state.hub.owns_voice(user, channel_id, conn) {
                return Err(Refused::state("Join this voice room first"));
            }
            if let VoiceStageAction::Start {
                topic,
                event_id: Some(event_id),
            } = &action
            {
                use crate::api::rooms::events::{StartRoomEvent, start_event};
                let actor = channel
                    .server()
                    .viewer()
                    .ok_or_else(|| Refused::state("Join this room first"))?;
                let _ = start_event(
                    axum::extract::State(state.clone()),
                    crate::api::Authed(actor.clone()),
                    axum::extract::Path(channel_id),
                    axum::Json(StartRoomEvent {
                        event_id: *event_id,
                        topic: Some(topic.clone()),
                        notify: None,
                    }),
                )
                .await?;
                return Ok(());
            }
            let needs_moderator = match &action {
                VoiceStageAction::LowerHand | VoiceStageAction::RaiseHand => false,
                VoiceStageAction::MoveDown { username } if username == user => false,
                _ => true,
            };
            let event = state.hub.live_event(channel_id);
            if needs_moderator && (event.is_some() || !rights.holds(held::MOVE_MEMBERS)) {
                crate::api::rooms::events::moderator(&state.db, &channel, user).await?;
            }
            if !matches!(
                action,
                VoiceStageAction::Start { .. } | VoiceStageAction::Mute { .. }
            ) && !state.hub.stage_live(channel_id)
            {
                return Err(Refused::state("This stage is no longer live"));
            }
            if crate::api::rooms::controls::intercept(state, &channel, user, &action).await? {
                return Ok(());
            }
            if let VoiceStageAction::Start { topic, .. } = &action {
                let chars = topic.trim().chars().count();
                if !(1..=120).contains(&chars) || topic.chars().any(char::is_control) {
                    return Err(Refused::invalid(
                        "Topic must be 1 to 120 characters",
                        "topic",
                    ));
                }
            }
            if matches!(action, VoiceStageAction::End)
                && let Some(id) = event
                && !crate::api::rooms::events::finish_by(state, channel_id, id, user).await?
            {
                return Err(Refused::state("This stage has already ended"));
            }
            state.hub.voice_stage(user, channel_id, action);
            Ok(())
        }
        ClientMsg::CallStart {
            attempt_id: _,
            dm_id,
            p2p,
            video,
            peer_id,
            relays,
        } => {
            let kind = match p2p {
                true => CallKind::P2p,
                false => CallKind::Rtc,
            };
            let settings = call_settings(state, user).await?;
            let on = switched_on(&settings, kind)?;
            let peer_id = call_peer_id(peer_id)?;
            let relays = match p2p {
                true => relay_hosts(relays)?,
                false => Vec::new(),
            };
            if !state.hub.call_ok(user, dm_id) {
                return Err(Refused::rate(CALLING_TOO_OFTEN));
            }
            let (a, b) = ws_dm_users(&crate::ws::LAYER, &state.read(), dm_id, user)
                .await?
                .ok_or_else(|| Refused::missing(crate::api::access::Missing::Dm))?;
            if a == b {
                return Err(Refused::invalid("Cannot call yourself", "dm_id"));
            }
            let other = match a == user {
                true => &b,
                false => &a,
            };
            crate::api::blocks::check_dm(&state.db, user, other).await?;
            if video {
                Switches::site(&settings).on::<Video>()?;
            }
            if let Some(busy) = state.hub.call_busy(user, other) {
                return Err(Refused::state(busy));
            }
            let dm_users = vec![a, b];
            let log_id = insert_call_log(state, dm_id, user, (kind, video)).await?;
            match state
                .hub
                .call_start_from(
                    user,
                    conn,
                    dm_id,
                    dm_users.clone(),
                    (&on, video),
                    log_id,
                    (peer_id, relays),
                )
                .await
            {
                Ok(()) => {
                    if let Some(recipient) = dm_users.iter().find(|name| name.as_str() != user) {
                        crate::api::push::call(state, recipient, log_id).await;
                    }
                    broadcast_call_log(state, dm_id, dm_users, log_id).await;
                    still_on(state, kind).await
                }
                Err(e) => {
                    let _ = sqlx::query("DELETE FROM messages WHERE id = $1")
                        .bind(log_id)
                        .execute(&state.db)
                        .await;
                    Err(Refused::state(e))
                }
            }
        }
        ClientMsg::CallAccept {
            attempt_id: _,
            dm_id,
            peer_id,
            relays,
        } => {
            let peer_id = call_peer_id(peer_id)?;
            if !state.hub.accept_ok(user) {
                return Err(Refused::rate(TOO_FAST));
            }
            let (a, b) = ws_dm_users(&crate::ws::LAYER, &state.read(), dm_id, user)
                .await?
                .ok_or_else(|| Refused::state("No incoming call"))?;
            let ringing = state.hub.call_kind(dm_id);
            let settings = call_settings(state, user).await?;
            let on = ringing
                .map(|kind| switched_on(&settings, kind))
                .transpose()?;
            let relays = match ringing {
                Some(CallKind::P2p) => relay_hosts(relays)?,
                Some(CallKind::Rtc) | None => Vec::new(),
            };
            let other = match a == user {
                true => &b,
                false => &a,
            };
            crate::api::blocks::check_dm(&state.db, user, other).await?;
            let on = on.ok_or_else(|| Refused::state("No incoming call"))?;
            let (log_id, dm_users) = state
                .hub
                .call_accept_from(&on, user, conn, dm_id, (peer_id, relays))
                .await
                .map_err(Refused::state)?;
            answer_call_log(state, dm_users, log_id).await;
            still_on(state, on.kind()).await
        }
        ClientMsg::CallDecline { dm_id } => {
            let end = state
                .hub
                .call_end(user, dm_id)
                .await
                .map_err(Refused::state)?;
            finalize_call_log(state, end, true).await;
            Ok(())
        }
        ClientMsg::CallLeave { dm_id } => {
            let end = state
                .hub
                .call_end(user, dm_id)
                .await
                .map_err(Refused::state)?;
            finalize_call_log(state, end, false).await;
            Ok(())
        }
        ClientMsg::RtcSignal {
            to,
            channel_id,
            dm_id,
            payload,
        } => relay_signal(state, user, to, channel_id, dm_id, payload, None).await,
        ClientMsg::Auth {
            token: _,
            caps: _,
            trust: _,
            client: _,
        }
        | ClientMsg::Trust { trust: _ }
        | ClientMsg::Viewing { server: _ }
        | ClientMsg::Subscribe {
            servers: _,
            grants: _,
        }
        | ClientMsg::P2pHosting {
            peer_id: _,
            ids: _,
            relays: _,
            relay_sets: _,
        }
        | ClientMsg::P2pPeer {
            message_id: _,
            peer_id: _,
        }
        | ClientMsg::P2pWho { hosters: _ }
        | ClientMsg::Typing { scope: _ }
        | ClientMsg::TypingStop { scope: _ }
        | ClientMsg::Remote { .. }
        | ClientMsg::RoomFollow { publications: _ }
        | ClientMsg::RoomVoiceJoin {
            publication: _,
            channel: _,
        }
        | ClientMsg::RoomVoiceLeave
        | ClientMsg::RoomRtc { to: _, payload: _ }
        | ClientMsg::E2eeVerify {
            to: _,
            device: _,
            txn: _,
            payload: _,
        }
        | ClientMsg::E2eeCall {
            scope: _,
            payload: _,
        } => Ok(()),
    }
}

/// The switches `user` sends a camera or a screen share under in the voice channel `channel_id`
/// (a guest brings the ones it was admitted with), or in a call without one. Refused where
/// `user` may not act or holds no Video permission.
async fn video_switches(
    state: &AppState,
    user: &str,
    channel_id: Option<i64>,
    guest: Option<Switches>,
) -> Result<Switches, Refused> {
    let settings = Settings::cached(&state.db).await;
    let Some(cid) = channel_id else {
        return Ok(Switches::site(&settings));
    };
    let server = state.hub.room_server(cid).ok_or(Refused::NoSharedVoice)?;
    if !state.hub.stage_can_send_audio(cid, user) {
        return Err(Refused::perm(
            "Only unmuted speakers can share on stage",
            "Speak",
        ));
    }
    if let Some(refused) = crate::api::access::acting_refusal(&state.db, &server, user).await? {
        return Err(refused.into());
    }
    if !ws_voice_rights(&crate::ws::LAYER, &state.db, &server, cid, user)
        .await
        .holds(held::VIDEO)
    {
        return Err(Refused::perm(NO_VIDEO, "Video"));
    }
    match guest {
        Some(choices) => Ok(choices),
        None => Ok(ws_voice_channel(&crate::ws::LAYER, &state.db, user, cid)
            .await?
            .switches(&settings)),
    }
}

/// What the seat connection `conn` of `user` holds says about itself, with a camera or a screen
/// share only where its room lets `user` send one.
pub(super) async fn shown(
    state: &AppState,
    user: &str,
    conn: u64,
    guest: Option<Switches>,
    said: Audio,
) -> Audio {
    let Audio {
        muted,
        deafened,
        camera,
        screen,
    } = said;
    let room = state.hub.seat_of(user, conn);
    let switches = match room.filter(|_| camera || screen) {
        Some(cid) => video_switches(state, user, Some(cid), guest).await.ok(),
        None => None,
    };
    if room.is_some_and(|cid| !state.hub.stage_can_send_audio(cid, user)) {
        return Audio::sound(true, deafened);
    }
    match switches {
        Some(switches) => Audio {
            muted,
            deafened,
            camera: camera && switches.on::<Video>().is_ok(),
            screen: screen && switches.on::<ScreenShare>().is_ok(),
        },
        None => Audio::sound(muted, deafened),
    }
}

/// A connection's seat says `said` about itself: an account's or a guest's.
pub(super) async fn seat_says(state: &AppState, access: &Access, conn: u64, said: Audio) {
    let Some(name) = access.voice_name() else {
        return;
    };
    let quiet = Audio::sound(said.muted, said.deafened);
    let said = match (&access.user, state.hub.seat_of(name, conn)) {
        (Some(_), _) => shown(state, name, conn, None, said).await,
        (None, Some(cid)) => match admitted(state, access, cid).await {
            Some(switches) => shown(state, name, conn, Some(switches), said).await,
            None => quiet,
        },
        (None, None) => quiet,
    };
    state.hub.voice_audio(name, conn, said);
}

/// Passes an RTC signal from `user` to `to` when they share the voice room or the call.
pub(super) async fn relay_signal(
    state: &AppState,
    user: &str,
    to: String,
    channel_id: Option<i64>,
    dm_id: Option<i64>,
    payload: serde_json::Value,
    guest: Option<Switches>,
) -> Result<(), Refused> {
    let to = to.to_lowercase();
    let size = serde_json::to_string(&payload).map_or(usize::MAX, |p| p.len());
    if size > SIGNAL_MAX {
        return Err(Refused::invalid("Signal too large", "payload"));
    }
    if !state.hub.signal_ok(user, size) {
        return Err(Refused::rate(TOO_FAST));
    }
    if !state.hub.rtc_shared(user, &to, channel_id, dm_id) {
        return Err(Refused::NoSharedVoice);
    }
    if dm_id.is_some() {
        crate::api::blocks::check_dm(&state.db, user, &to).await?;
    }
    let camera = payload.get("cam").and_then(serde_json::Value::as_bool) == Some(true);
    let screen = payload.get("screen").and_then(serde_json::Value::as_bool) == Some(true);
    if camera || screen {
        let switches = video_switches(state, user, channel_id, guest).await?;
        if camera {
            switches.on::<Video>()?;
        }
        if screen {
            switches.on::<ScreenShare>()?;
        }
    }
    state.hub.broadcast(WsEvent::RtcSignal {
        to,
        from: user.to_string(),
        channel_id,
        dm_id,
        payload,
    });
    Ok(())
}

fn relay_hosts(relays: Vec<String>) -> Result<Vec<String>, Refused> {
    crate::p2p::relay_hosts(relays).map_err(|e| Refused::invalid(e, "relays"))
}

pub(super) fn call_peer_id(peer_id: Option<String>) -> Result<Option<String>, Refused> {
    match peer_id {
        Some(id) if !crate::p2p::valid_peer_id(&id) => {
            Err(Refused::invalid("Invalid peer id", "peer_id"))
        }
        other => Ok(other),
    }
}

pub(super) async fn send_voice_snapshot(state: &AppState, out: &Out, access: &mut Access) -> bool {
    let snapshot = state.hub.voice_snapshot_for(
        access.member_servers.iter().chain(access.subs.iter()),
        access.user.as_deref(),
    );
    for ev in snapshot {
        if !access.wants(&ev) {
            continue;
        }
        if let Some((server, cid)) = crate::ws::audience::of(&ev).channel() {
            match channel_gate(state, access, server, cid).await {
                Some(true) => {}
                Some(false) => continue,
                None => return false,
            }
        }
        if stage::private_roster(state, access, &ev) {
            continue;
        }
        let ev = stage::for_viewer(state, access, &ev).await.unwrap_or(ev);
        if !sent(access, out.event(&ev)) {
            return false;
        }
        if let WsEvent::VoiceState {
            server,
            channel_id,
            users,
            audio: _,
        } = &ev
            && !users.is_empty()
        {
            let muted = ws_voice_silenced(
                &crate::ws::LAYER,
                &state.read(),
                server,
                *channel_id,
                users,
                state.clock.unix(),
            )
            .await
            .unwrap_or_default();
            for username in users.iter().filter(|u| muted.contains(*u)) {
                let ev = WsEvent::VoiceMuted {
                    server: server.clone(),
                    channel_id: *channel_id,
                    username: username.clone(),
                    muted: true,
                    staff: false,
                };
                if !sent(access, out.event(&ev)) {
                    return false;
                }
            }
        }
    }
    true
}

/// What `msg` says about the sender's own audio: `voice_audio` does, and so does a join.
fn stated_audio(msg: &ClientMsg) -> Option<Audio> {
    match msg {
        ClientMsg::VoiceJoin {
            channel_id: _,
            muted,
            deafened,
        } => Some(Audio::sound(*muted, *deafened)),
        ClientMsg::VoiceAudio {
            muted,
            deafened,
            camera,
            screen,
        } => Some(Audio {
            muted: *muted,
            deafened: *deafened,
            camera: *camera,
            screen: *screen,
        }),
        _ => None,
    }
}

/// A voice frame of a connection about to run. A join or a leave carries the audio state that
/// matters, so a change still waiting for the pace (`audio`) goes; what the frame states is
/// kept in `stated`, to say again when the realtime state was rebuilt.
pub(super) fn noted_voice(msg: &ClientMsg, audio: &mut VoiceWait, stated: &mut Option<Audio>) {
    match msg {
        ClientMsg::VoiceJoin {
            channel_id: _,
            muted: _,
            deafened: _,
        } => audio.clear(),
        ClientMsg::VoiceLeave => {
            audio.clear();
            *stated = None;
            return;
        }
        _ => {}
    }
    if let Some(said) = stated_audio(msg) {
        *stated = Some(said);
    }
}

pub(super) async fn voice_cmd(
    state: &AppState,
    access: &Access,
    conn: u64,
    msg: ClientMsg,
) -> Result<(), Refused> {
    let audio = matches!(
        msg,
        ClientMsg::VoiceAudio {
            muted: _,
            deafened: _,
            camera: _,
            screen: _,
        }
    );
    // A connection without a voice name holds no seat to say anything about.
    if audio && access.voice_name().is_none() {
        return Ok(());
    }
    // Leaving, and what a seat says about its own audio, need no access read again.
    let held = audio
        || matches!(
            msg,
            ClientMsg::VoiceLeave
                | ClientMsg::CallLeave { dm_id: _ }
                | ClientMsg::CallDecline { dm_id: _ }
        );
    if let ClientMsg::CallAccept { dm_id, .. } = &msg
        && !access.e2ee
        && state.hub.call_encrypted(*dm_id)
    {
        return Err(Refused::state(crate::e2ee::content::UPDATE_TO_JOIN_CALL));
    }
    match (&access.user, &access.guest, access.retry.pending() && !held) {
        (Some(_), _, true) | (None, Some(_), true) => Err(Refused::unavailable(RECONNECTING)),
        (Some(user), _, false) => voice_msg(state, user, conn, msg).await,
        (None, Some(name), false) => guest_voice(state, access, name, conn, msg).await,
        (None, None, _) => Err(Refused::account(ACCOUNT_FOR_VOICE)),
    }
}

// A connection's `voice_join` / `voice_leave` (or, on a wait of its own, `voice_audio`) past its
// user's pace: the latest waits and runs once the pace allows, and replaces any earlier one still
// waiting. It tries again every `every`.
pub(super) struct VoiceWait {
    pub(super) wanted: Option<ClientMsg>,
    pub(super) due: Option<Instant>,
    every: Duration,
}

impl Default for VoiceWait {
    fn default() -> VoiceWait {
        VoiceWait::every(VOICE_EVERY)
    }
}

impl VoiceWait {
    pub(super) fn every(every: Duration) -> VoiceWait {
        VoiceWait {
            wanted: None,
            due: None,
            every,
        }
    }

    pub(super) fn offer(
        &mut self,
        msg: ClientMsg,
        ok: impl FnOnce() -> bool,
        now: Instant,
    ) -> Option<ClientMsg> {
        if self.wanted.is_none() && ok() {
            return Some(msg);
        }
        self.wanted = Some(msg);
        self.due.get_or_insert(now + self.every);
        None
    }

    // Drops what is waiting: a join or leave carries the state that matters now.
    pub(super) fn clear(&mut self) {
        self.wanted = None;
        self.due = None;
    }

    pub(super) fn fire(&mut self, ok: impl FnOnce() -> bool, now: Instant) -> Option<ClientMsg> {
        if self.wanted.is_some() && !ok() {
            self.due = Some(now + self.every);
            return None;
        }
        self.due = None;
        self.wanted.take()
    }
}
