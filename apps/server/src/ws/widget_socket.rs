use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Duration;

use axum::extract::ws::{Message as Frame, WebSocket};
use serde::Deserialize;
use serde_json::json;
use tokio::time::Instant;

use super::WsEvent;
use super::access::Access;
use super::calls::{VoiceWait, finalize_call_log, voice_cmd};
use super::conn::{admit_frame, frame_bucket};
use super::guests::guest_name;
use super::protocol::{self, ClientMsg, Refused};
use super::room_voice;
use crate::api::access::{Proof, not_found};
use crate::api::bridge::voice::{GUESTS_NO_VOICE, Guest, SeatHeld, ended};
use crate::api::budget::Shares;
use crate::api::widgets::frames::FrameRoom;
use crate::api::widgets::{Opened, Room, opened};
use crate::api::{ApiError, user_for_token};
use crate::db::ChannelKind;
use crate::db::{User, pool_key};
use crate::fanout::Topic;
use crate::hub::{AUDIO_EVERY, AddrSlot};
use crate::state::AppState;

static VIEWERS: LazyLock<Shares> = LazyLock::new(Shares::default);

#[derive(Deserialize)]
struct Hello {
    ticket: String,
    parent: String,
    token: Option<String>,
    grant: Option<String>,
    /// A general trust token, while the instance asks for them.
    #[serde(default)]
    trust: Option<String>,
    /// A guest's `X-Trust-Client` id, from a browser, which can't send the header here.
    #[serde(default)]
    client: Option<String>,
}

impl Hello {
    async fn viewer(&self, state: &AppState) -> Result<Option<User>, ApiError> {
        match &self.token {
            Some(t) => Ok(Some(user_for_token(state, t).await?.ok_or_else(not_found)?)),
            None => Ok(None),
        }
    }
    async fn opened(&self, state: &AppState, id: &str) -> Result<Opened, ApiError> {
        let user = self.viewer(state).await?;
        opened(
            state,
            id,
            &self.ticket,
            &self.parent,
            user.as_ref(),
            &Proof::grants(self.grant.iter().cloned().collect(), &state.limits),
        )
        .await
    }
    async fn room(&self, state: &AppState, id: &str) -> Result<Room, ApiError> {
        match self.opened(state, id).await? {
            Opened::Server(room) => Ok(*room),
            Opened::Room(_) => Err(not_found()),
        }
    }
    async fn frame(&self, state: &AppState, id: &str) -> Result<FrameRoom, ApiError> {
        match self.opened(state, id).await? {
            Opened::Room(shown) => Ok(*shown),
            Opened::Server(_) => Err(not_found()),
        }
    }
}

async fn send(socket: &mut WebSocket, value: impl serde::Serialize, wait: Duration) -> bool {
    let Ok(text) = serde_json::to_string(&value) else {
        return false;
    };
    let frame = protocol::outgoing(Frame::Text(text.into()), protocol::protobuf(socket));
    matches!(
        tokio::time::timeout(wait, socket.send(frame)).await,
        Ok(Ok(()))
    )
}

/// The longest a seat goes without reading its room again.
const RECHECK_EVERY: Duration = Duration::from_secs(30);
/// The shortest time between two reads of the room, and between two refresh notices.
const SETTLE: Duration = Duration::from_secs(1);

struct Seat<'a> {
    state: &'a AppState,
    hello: &'a Hello,
    id: &'a str,
    name: &'a str,
    server: &'a str,
    channel: i64,
    conn: u64,
    active: bool,
    allowed: bool,
    roster: bool,
    checked: Instant,
    refreshed: Instant,
    recheck_at: Option<Instant>,
    refresh_at: Option<Instant>,
    audio: VoiceWait,
}

impl Seat<'_> {
    fn owns(&self) -> bool {
        self.state
            .hub
            .owns_voice(self.name, self.channel, self.conn)
    }

    /// Re-read configuration, credentials and access.
    async fn recheck(&mut self) -> Option<bool> {
        self.checked = Instant::now();
        self.recheck_at = None;
        let room = self.hello.room(self.state, self.id).await.ok()?;
        if self.active && (!room.may_stay || !self.owns()) {
            return None;
        }
        self.roster = room.channel.shows_membership_notices();
        Some(std::mem::replace(&mut self.allowed, room.participate) != room.participate)
    }

    /// Whether an event can change whether or how this seat may use its room.
    fn policy(&self, ev: &WsEvent) -> bool {
        let me = |name: &str| name == self.name;
        let ours = |server: &str| server == self.server;
        match ev {
            WsEvent::SettingsChanged { .. } => true,
            WsEvent::PolicyChanged {
                username: Some(username),
                ..
            }
            | WsEvent::SiteAdminChanged {
                username: Some(username),
                ..
            } => me(username),
            WsEvent::TokensRevoked { username } | WsEvent::Banned { username } => me(username),
            WsEvent::ChannelPermsChanged { server, channel_id }
            | WsEvent::ChannelDeleted {
                server, channel_id, ..
            } => ours(server) && *channel_id == self.channel,
            WsEvent::ChannelsPermsChanged {
                server,
                channel_ids,
            } => ours(server) && channel_ids.contains(&self.channel),
            WsEvent::ChannelUpdated { server, channel } => {
                ours(server) && channel.id == self.channel
            }
            WsEvent::ServerUpdated { server } => ours(&server.name),
            WsEvent::ServerDeleted { name } => ours(name),
            WsEvent::RolesChanged { server } => ours(server),
            WsEvent::MemberLeft { server, username }
            | WsEvent::MemberKicked {
                server, username, ..
            }
            | WsEvent::ServerBanned { server, username }
            | WsEvent::AdminChanged {
                server, username, ..
            }
            | WsEvent::MemberRolesChanged {
                server, username, ..
            }
            | WsEvent::MemberTimeout {
                server, username, ..
            } => ours(server) && me(username),
            WsEvent::MembersPurged { server, usernames } => {
                ours(server) && usernames.iter().any(|u| me(u))
            }
            _ => false,
        }
    }

    /// The next time this seat owes a read of its room, a refresh notice or a waiting audio
    /// change.
    fn due(&self) -> Option<Instant> {
        [self.recheck_at, self.refresh_at, self.audio.due]
            .into_iter()
            .flatten()
            .min()
    }

    fn later_refresh(&mut self) {
        self.refresh_at
            .get_or_insert(Instant::now().max(self.refreshed + SETTLE));
    }

    async fn catch_up(&mut self, access: &Access, socket: &mut WebSocket) -> bool {
        let now = Instant::now();
        if self.audio.due.is_some_and(|at| at <= now)
            && let Some(cmd) = self.audio.fire(|| self.state.hub.audio_ok(self.name), now)
        {
            self.say_audio(access, cmd).await;
        }
        if self.recheck_at.is_some_and(|at| at <= now) {
            if self.recheck().await.is_none() {
                return false;
            }
            self.later_refresh();
        }
        let now = Instant::now();
        if self.refresh_at.is_some_and(|at| at <= now) {
            self.refresh_at = None;
            self.refreshed = now;
            return send(
                socket,
                json!({"type":"widget_refresh"}),
                self.state.limits.ws_send_timeout(),
            )
            .await;
        }
        true
    }

    // What the seat says about its own audio, while it holds its room.
    async fn say_audio(&self, access: &Access, cmd: ClientMsg) {
        if self.active && self.owns() {
            let _ = voice_cmd(self.state, access, self.conn, cmd).await;
        }
    }

    async fn command(&mut self, access: &Access, socket: &mut WebSocket, text: &str) -> bool {
        let Ok(cmd) = serde_json::from_str::<ClientMsg>(text) else {
            return false;
        };
        let joining = match &cmd {
            ClientMsg::VoiceAudio {
                muted: _,
                deafened: _,
                camera: _,
                screen: _,
            } => {
                let now = Instant::now();
                let name = self.name;
                let hub = &self.state.hub;
                if let Some(cmd) = self.audio.offer(cmd, || hub.audio_ok(name), now) {
                    self.say_audio(access, cmd).await;
                }
                return true;
            }
            ClientMsg::VoiceJoin {
                channel_id,
                muted: _,
                deafened: _,
            } if *channel_id == self.channel => {
                if self.recheck().await.is_none() {
                    return false;
                }
                if self.active || !self.allowed || !self.state.hub.voice_ok(self.name) {
                    return false;
                }
                self.audio.clear();
                true
            }
            ClientMsg::RtcSignal {
                channel_id: Some(id),
                dm_id: None,
                ..
            } if *id == self.channel && self.active && self.owns() => false,
            _ => return false,
        };
        if let Err(e) = voice_cmd(self.state, access, self.conn, cmd).await {
            // Negotiation or a mute update can reach us after its recipient leaves.
            if !joining && matches!(e, Refused::NoSharedVoice) {
                return true;
            }
            send(socket, e.frame(None), self.state.limits.ws_send_timeout()).await;
            return false;
        }
        self.active |= joining;
        true
    }

    async fn event(&mut self, socket: &mut WebSocket, ev: &WsEvent) -> bool {
        let here = crate::ws::audience::of(ev)
            .channel()
            .is_some_and(|(s, c)| s == self.server && c == self.channel);
        let ended = matches!(
            ev,
            WsEvent::VoiceEnded { at: crate::ws::At { channel_id: Some(id), dm_users, .. }, .. }
                if *id == self.channel
                    && dm_users.as_ref().is_none_or(|users| users.iter().any(|u| u == self.name))
        );
        let renamed =
            matches!(ev, WsEvent::ServerRenamed { old_name, .. } if old_name == self.server);
        if ended && self.active || renamed {
            return false;
        }
        if self.policy(ev) {
            self.recheck_at
                .get_or_insert(Instant::now().max(self.checked + SETTLE));
            return true;
        }
        match ev {
            WsEvent::RtcSignal {
                from,
                to,
                channel_id: Some(id),
                dm_id: None,
                ..
            } if to == self.name && *id == self.channel => {
                if !self.active
                    || !self
                        .state
                        .hub
                        .rtc_shared(self.name, from, Some(self.channel), None)
                {
                    return true;
                }
                send(socket, ev, self.state.limits.ws_send_timeout()).await
            }
            WsEvent::VoiceState { users, .. } if here && self.active => {
                if !self.owns() || !send(socket, ev, self.state.limits.ws_send_timeout()).await {
                    return false;
                }
                let Ok(silenced) = crate::api::access::ws_voice_silenced(
                    &crate::ws::LAYER,
                    &self.state.db,
                    self.server,
                    self.channel,
                    users,
                    self.state.clock.unix(),
                )
                .await
                else {
                    return false;
                };
                let staff: Vec<_> = users
                    .iter()
                    .filter(|u| self.state.hub.hushed(u, self.server))
                    .collect();
                let muted: Vec<_> = users
                    .iter()
                    .filter(|u| staff.contains(u) || silenced.contains(*u))
                    .collect();
                send(
                    socket,
                    json!({"type":"widget_mutes","users":muted,"staff":staff}),
                    self.state.limits.ws_send_timeout(),
                )
                .await
            }
            WsEvent::VoiceMuted { .. }
            | WsEvent::VoiceAudio {
                server: _,
                channel_id: _,
                username: _,
                muted: _,
                deafened: _,
                camera: _,
                screen: _,
            } if here && self.active => {
                self.owns() && send(socket, ev, self.state.limits.ws_send_timeout()).await
            }
            WsEvent::VoiceState { .. } if here => {
                !self.roster || send(socket, ev, self.state.limits.ws_send_timeout()).await
            }
            WsEvent::VoiceMuted { .. }
            | WsEvent::VoiceAudio {
                server: _,
                channel_id: _,
                username: _,
                muted: _,
                deafened: _,
                camera: _,
                screen: _,
            }
            | WsEvent::Typing { .. } => true,
            _ => {
                if here {
                    self.later_refresh();
                }
                true
            }
        }
    }
}

pub(super) async fn run(
    state: AppState,
    id: String,
    mut socket: WebSocket,
    mut slot: AddrSlot,
    mut upgrade: super::trust::Upgrade,
) {
    let auth = tokio::select! {
        _ = super::drain::Drain::stopping(&state.hub) => {
            let _ = socket.send(super::protocol::close_frame(super::drain::RESTART)).await;
            return;
        }
        auth = tokio::time::timeout(state.hub.auth_wait(), socket.recv()) => auth,
    };
    let binary = protocol::protobuf(&socket);
    let Ok(Some(Ok(first))) = auth else {
        return;
    };
    let Some(first) = protocol::command(first, binary) else {
        return;
    };
    let Ok(hello) = serde_json::from_str::<Hello>(&first) else {
        return;
    };
    let Ok(initial) = hello.opened(&state, &id).await else {
        return;
    };
    let Ok(user) = hello.viewer(&state).await else {
        return;
    };
    let guest = user.is_none();
    upgrade.known_as(hello.client.as_deref());
    let session = hello.token.as_deref().filter(|_| !guest);
    let Ok(mut paying) =
        super::trust::Paying::open(&state, &upgrade, session, hello.trust.as_deref()).await
    else {
        super::trust::refuse(&mut socket).await;
        return;
    };
    let every = state.trust.rent_every();
    let mut rent = tokio::time::interval_at(Instant::now() + every, every);
    let cap = state.limits.widget_viewers_max;
    let _viewer = if cap == 0 {
        None
    } else {
        let Some(share) = VIEWERS.take(&format!("{}:{id}", pool_key(&state.db)), 1, u64::from(cap))
        else {
            return;
        };
        Some(share)
    };
    if guest && !slot.guest() {
        return;
    }
    let initial = match initial {
        Opened::Server(room) => *room,
        Opened::Room(shown) => {
            let guest = guest.then(|| (guest_name(), slot.addr()));
            return watch(&state, &hello, &id, *shown, socket, guest, (paying, rent)).await;
        }
    };
    let name = user
        .as_ref()
        .map(|u| u.username.clone())
        .unwrap_or_else(guest_name);
    if !guest && !state.hub.connect_ok(&name) {
        return;
    }
    let server = initial.widget.server;
    let channel = initial.channel.id();
    let conn = state.hub.next_conn();
    let mut drain = super::drain::Drain::subscribe(&state.hub);
    let mut access = Access::new(user.map(|u| u.username), false, HashSet::new());
    access.subs.insert(server.clone());
    if let Some(grant) = &hello.grant {
        access.grants.insert(server.clone(), grant.clone());
    }
    if guest {
        access.guest = Some(name.clone());
        access.addr = Some(slot.addr());
    }
    let mut inbox = state.hub.open(
        conn,
        &HashSet::from([
            Topic::Server(server.clone()),
            Topic::User(name.clone()),
            Topic::All,
        ]),
    );
    let mut seat = Seat {
        state: &state,
        hello: &hello,
        id: &id,
        name: &name,
        server: &server,
        channel,
        conn,
        active: false,
        allowed: initial.participate,
        roster: initial.channel.shows_membership_notices(),
        checked: Instant::now(),
        refreshed: Instant::now(),
        recheck_at: None,
        refresh_at: None,
        audio: VoiceWait::every(AUDIO_EVERY),
    };
    let mut frames = frame_bucket(Instant::now());
    let mut check = tokio::time::interval_at(Instant::now() + RECHECK_EVERY, RECHECK_EVERY);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut heard = Instant::now();
    if send(
        &mut socket,
        json!({"type":"widget_ready","name":name}),
        state.limits.ws_send_timeout(),
    )
    .await
    {
        loop {
            tokio::select! {
                frame = drain.next() => {
                    if !super::drain::send(&mut socket, frame).await { break; }
                }
                frame = socket.recv() => {
                    heard = Instant::now();
                    match frame {
                        Some(Ok(data @ (Frame::Text(_) | Frame::Binary(_)))) => {
                            if admit_frame(&mut frames, heard) != Some(true) { break; }
                            let Some(text) = protocol::command(data, binary) else { break };
                            if !seat.command(&access, &mut socket, &text).await { break; }
                        }
                        Some(Ok(Frame::Pong(_) | Frame::Ping(_))) => {}
                        _ => break,
                    }
                }
                event = inbox.rx.recv() => {
                    let Some(event) = event else { break };
                    if inbox.lagged() || !seat.event(&mut socket, &event.ev).await { break; }
                }
                _ = tokio::time::sleep_until(seat.due().unwrap_or_else(Instant::now)), if seat.due().is_some() => {
                    if !seat.catch_up(&access, &mut socket).await { break; }
                }
                _ = rent.tick() => {
                    if !super::trust::settle(&mut paying, &state, &mut socket).await { break; }
                }
                _ = check.tick() => {
                    if heard.elapsed() > super::SILENT_LIMIT { break; }
                    let Some(changed) = seat.recheck().await else { break };
                    if changed {
                        seat.later_refresh();
                    }
                    let ping = socket.send(Frame::Ping(Default::default()));
                    if !matches!(tokio::time::timeout(state.limits.ws_send_timeout(), ping).await, Ok(Ok(()))) { break; }
                }
            }
        }
    }
    state.hub.close(conn);
    if seat.active {
        let (ends, _) = state.hub.drop_conn(&name, conn).await;
        for end in ends {
            finalize_call_log(&state, end, false).await;
        }
    }
}

/// A guest of a voice frame of a published P2P server joins the frame's channel, while the
/// frame lets it; the event that says why not otherwise.
async fn join_frame(
    state: &AppState,
    hello: &Hello,
    id: &str,
    guest: Guest<'_>,
    held: &mut Option<SeatHeld>,
) -> Option<WsEvent> {
    let name = guest.name.to_string();
    match hello.frame(state, id).await {
        Ok(shown) if shown.participate && shown.kind == ChannelKind::Voice => {
            room_voice::join(state, &shown.room, guest, &shown.frame.ch, held).await
        }
        Ok(shown) => {
            *held = None;
            Some(ended(
                &name,
                &shown.frame.publication,
                &shown.frame.ch,
                GUESTS_NO_VOICE.into(),
            ))
        }
        Err(_) => {
            *held = None;
            None
        }
    }
}

/// The seat of a frame's guest ends once the frame no longer lets it join; the event that says
/// so.
async fn keep_seat(
    state: &AppState,
    hello: &Hello,
    id: &str,
    name: &str,
    held: &mut Option<SeatHeld>,
) -> Option<WsEvent> {
    let seat = held.as_ref()?;
    let still = hello
        .frame(state, id)
        .await
        .is_ok_and(|shown| shown.participate && shown.kind == ChannelKind::Voice);
    if still {
        return None;
    }
    let ev = ended(
        name,
        seat.publication(),
        seat.channel(),
        GUESTS_NO_VOICE.into(),
    );
    *held = None;
    Some(ev)
}

/// Serves a frame of a published P2P server: the frame is told to read its room again when
/// the bridge says something moved in its channel or in the room, and the socket closes once
/// the frame no longer opens for its viewer. A guest of a voice frame may join its channel.
async fn watch(
    state: &AppState,
    hello: &Hello,
    id: &str,
    shown: FrameRoom,
    mut socket: WebSocket,
    guest: Option<(String, std::net::IpAddr)>,
    (mut paying, mut rent): (super::trust::Paying, tokio::time::Interval),
) {
    let publication = shown.frame.publication.clone();
    let room = shown.room.room().to_string();
    let channel = shown.frame.ch.clone();
    let conn = state.hub.next_conn();
    let mut drain = super::drain::Drain::subscribe(&state.hub);
    let name = guest
        .as_ref()
        .map(|(name, _)| name.clone())
        .unwrap_or_default();
    let mut topics = HashSet::from([Topic::Room(publication.clone()), Topic::All]);
    if guest.is_some() {
        topics.insert(Topic::User(name.clone()));
    }
    let mut inbox = state.hub.open(conn, &topics);
    let mut held: Option<SeatHeld> = None;
    let mut notices = state.bridge.frame_notices();
    let wait = state.limits.ws_send_timeout();
    let binary = protocol::protobuf(&socket);
    let mut frames = frame_bucket(Instant::now());
    let mut check = tokio::time::interval_at(Instant::now() + RECHECK_EVERY, RECHECK_EVERY);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut heard = Instant::now();
    let mut refreshed = Instant::now();
    let mut refresh_at: Option<Instant> = None;
    if send(
        &mut socket,
        json!({"type":"widget_ready","name":name}),
        wait,
    )
    .await
    {
        loop {
            tokio::select! {
                frame = drain.next() => {
                    if !super::drain::send(&mut socket, frame).await { break; }
                }
                frame = socket.recv() => {
                    heard = Instant::now();
                    match frame {
                        Some(Ok(data @ (Frame::Text(_) | Frame::Binary(_)))) => {
                            if admit_frame(&mut frames, heard) != Some(true) { break; }
                            let Some(text) = protocol::command(data, binary) else { break };
                            let Some((name, addr)) = &guest else { continue };
                            match serde_json::from_str::<ClientMsg>(&text) {
                                Ok(ClientMsg::RoomVoiceJoin { publication: _, channel: _ }) => {
                                    let who = Guest { name, addr: Some(*addr) };
                                    if let Some(ev) = join_frame(state, hello, id, who, &mut held).await
                                        && !send(&mut socket, &ev, wait).await
                                    {
                                        break;
                                    }
                                }
                                Ok(ClientMsg::RoomVoiceLeave) => held = None,
                                Ok(ClientMsg::RoomRtc { to, payload }) => {
                                    room_voice::signal(state, name, held.as_ref(), &to, payload);
                                }
                                Ok(_) | Err(_) => {}
                            }
                        }
                        Some(Ok(Frame::Pong(_) | Frame::Ping(_))) => {}
                        _ => break,
                    }
                }
                event = inbox.rx.recv() => {
                    let Some(event) = event else { break };
                    if inbox.lagged() { break; }
                    let ours = match &event.ev {
                        WsEvent::SettingsChanged { .. } => true,
                        WsEvent::RoomUpdated { publication: p } => *p == publication,
                        _ => false,
                    };
                    let mine = match &event.ev {
                        WsEvent::RoomVoice { to, .. } | WsEvent::RoomRtc { to, .. } => {
                            guest.is_some() && *to == name
                        }
                        _ => false,
                    };
                    if mine && !send(&mut socket, &event.ev, wait).await {
                        break;
                    }
                    if ours {
                        refresh_at.get_or_insert(Instant::now().max(refreshed + SETTLE));
                        if let Some(ev) = keep_seat(state, hello, id, &name, &mut held).await
                            && !send(&mut socket, &ev, wait).await
                        {
                            break;
                        }
                    }
                }
                notice = notices.recv() => {
                    let ours = match notice {
                        Ok((r, ch)) => r == room && ch.is_none_or(|ch| ch == channel),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    if ours {
                        refresh_at.get_or_insert(Instant::now().max(refreshed + SETTLE));
                    }
                }
                _ = tokio::time::sleep_until(refresh_at.unwrap_or_else(Instant::now)), if refresh_at.is_some() => {
                    refresh_at = None;
                    refreshed = Instant::now();
                    if !send(&mut socket, json!({"type":"widget_refresh"}), wait).await { break; }
                }
                _ = rent.tick() => {
                    if !super::trust::settle(&mut paying, state, &mut socket).await { break; }
                }
                _ = check.tick() => {
                    if heard.elapsed() > super::SILENT_LIMIT { break; }
                    // A bridge that does not answer now may answer the frame's next read.
                    if hello.frame(state, id).await.is_err_and(|e| !e.failed()) { break; }
                    if let Some(ev) = keep_seat(state, hello, id, &name, &mut held).await
                        && !send(&mut socket, &ev, wait).await
                    {
                        break;
                    }
                    let ping = socket.send(Frame::Ping(Default::default()));
                    if !matches!(tokio::time::timeout(wait, ping).await, Ok(Ok(()))) { break; }
                }
            }
        }
    }
    state.hub.close(conn);
}
