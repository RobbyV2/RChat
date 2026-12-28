//! Grants subscribe to the owner's feed without becoming a signed-in device.
//! Only trust renewal, transport control and permitted viewing requests go upstream.
use crate::api::SettingsExt as _;
use std::sync::Arc;

use axum::extract::ws::{Message as Frame, Utf8Bytes, WebSocket};
use tokio::time::Instant;

use super::{
    Access, AppState, ClientMsg, HashSet, Listening, PING_EVERY, SILENT_LIMIT, Settings, Topic,
    WsEvent, admit_frame, channel_for, close_frame, event_frame, frame_bucket, layout_for,
    on_event, own_timeout, presence_snapshot, ws_member_servers,
};
use crate::api::access::{
    Caller, Proof, resolve_channel, resolve_dm, resolve_message, resolve_user, typing_scope,
};
use crate::api::oauth::principal::{self, Grant, Principal};
use crate::fanout::{Fanned, Route, Target, route};
use crate::ws::drain::{Drain, send};
use crate::ws::event::Updated;
use crate::ws::{protocol, scope_map, trust};

const ENDED: (u16, &str) = (4401, "Token expired or revoked");

struct Subscription {
    user: crate::db::User,
    grant: Arc<Grant>,
}

impl Subscription {
    async fn resolve(state: &AppState, token: &str) -> Option<Self> {
        let caller = principal::resolve(state, token, principal::kind(token)?)
            .await
            .ok()??;
        let Principal::Grant(grant) = &caller.user.principal else {
            return None;
        };
        if !grant.scopes.contains("realtime") {
            return None;
        }
        let mut user = caller.user.plain();
        user.password_hash = String::new();
        Some(Self {
            user,
            grant: grant.clone(),
        })
    }

    fn picks(&self, server: &str) -> bool {
        self.user.principal.picks(server)
    }

    async fn current(&self, state: &AppState, token: &str) -> Option<Self> {
        Self::resolve(state, token).await.filter(|fresh| {
            fresh.user.uid == self.user.uid
                && fresh.user.username == self.user.username
                && fresh.grant.same_authorization(&self.grant)
        })
    }

    async fn live(&self, state: &AppState, token: &str) -> bool {
        self.current(state, token).await.is_some()
    }

    async fn channel(&self, state: &AppState, id: i64) -> bool {
        resolve_channel(&state.db, id, Some(&self.user), &Proof::none())
            .await
            .is_ok_and(|channel| self.picks(channel.server().name()))
    }

    async fn scope(&self, state: &AppState, scope: &str) -> bool {
        match typing_scope(scope) {
            Some(("d", id)) => {
                self.grant.scopes.contains("dms.read")
                    && resolve_dm(&state.db, id, &self.user).await.is_ok()
            }
            Some(("c", id)) => self.channel(state, id).await,
            Some(("t", id)) => self.message(state, id).await,
            _ => scope == "friends" && self.grant.scopes.contains("friends"),
        }
    }

    async fn message(&self, state: &AppState, id: i64) -> bool {
        let Ok(message) = resolve_message(&state.db, id, Some(&self.user), &Proof::none()).await
        else {
            return false;
        };
        let scope = message.scope();
        if scope.e2ee() {
            return false;
        }
        match (scope.server(), scope.dm_id()) {
            (Some(server), None) => {
                self.picks(server) && scope_map::permits_read(&self.grant.scopes, false)
            }
            (None, Some(_)) => scope_map::permits_read(&self.grant.scopes, true),
            _ => false,
        }
    }

    async fn accepts(&self, state: &AppState, event: &WsEvent, token: &str) -> bool {
        if event.needs_e2ee() {
            // Group membership and the signed selection can change while connected.
            if !scope_map::permits(event, &self.grant.scopes, true) {
                return false;
            }
            return self.current(state, token).await.is_some_and(|fresh| {
                fresh
                    .grant
                    .encryption
                    .as_ref()
                    .is_some_and(|access| access.signal(event))
            });
        }
        // Poll votes and thread reads carry only a message id. Resolve its home
        // before checking the permission, including for threads in a DM.
        if let Some(id) = scope_map::read_root(event) {
            return self.message(state, id).await;
        }
        if !scope_map::permits(event, &self.grant.scopes, false) {
            return false;
        }
        match event {
            WsEvent::Message { message, .. }
            | WsEvent::MessageUpdated {
                update: Updated::Full { message },
                ..
            } if message.e2ee.is_some() || !message.annotations.is_empty() => return false,
            WsEvent::UserUpdated { user, .. } => {
                let caller = Caller {
                    user: Some(&self.user),
                    proof: &Proof::none(),
                    server: None,
                    badge: None,
                };
                return resolve_user(state, &caller, &user.username).await.is_ok();
            }
            WsEvent::ReadUpdated { scope, .. }
            | WsEvent::ReadMarkedUnread { scope, .. }
            | WsEvent::GroupPingsSeen { scope, .. }
            | WsEvent::PingCount { scope, .. } => return self.scope(state, scope).await,
            WsEvent::ScheduledUpdated { scheduled, .. } => {
                return self.scope(state, &scheduled.scope).await;
            }
            WsEvent::BulkDeleteProgress { job, .. } => return self.scope(state, &job.scope).await,
            WsEvent::RtcSignal {
                channel_id: Some(id),
                ..
            } => return self.channel(state, *id).await,
            WsEvent::ScheduledRemoved { .. } => {
                return self.grant.servers.is_none() && self.grant.scopes.contains("dms.read");
            }
            WsEvent::MemberGate { server, .. }
            | WsEvent::PresenceChoice { server, .. }
            | WsEvent::ServerBanned { server, .. } => return self.picks(server),
            WsEvent::Notice { notice, .. } => {
                return notice.server.as_deref().is_some_and(|s| self.picks(s))
                    || self.grant.servers.is_none();
            }
            WsEvent::Ping { ping, .. } => return self.scope(state, &ping.scope).await,
            _ => {}
        }
        match route(event) {
            Route::Everyone => true,
            Route::To(targets) => targets.iter().all(|target| match target {
                Target::Server(s) | Target::View(s) => self.picks(s),
                Target::User(_) => true,
                Target::Admins | Target::Room(_) | Target::Remote(_) => false,
            }),
        }
    }

    async fn access(&self, state: &AppState) -> Option<Access> {
        let mut servers = ws_member_servers(&crate::ws::LAYER, &state.db, &self.user.username)
            .await
            .ok()?;
        servers.retain(|s| self.picks(s));
        let mut access = Access::new(Some(self.user.username.clone()), false, servers);
        let settings = Settings::cached(&state.db).await;
        access.read_waiting(&state.db, &settings).await.ok()?;
        access.member_lists = Some(settings.member_lists);
        access.reading = Some((settings.server_joining, settings.public_reading));
        access.since = Some(self.user.created_at);
        access.clock = state.clock.clone();
        access.note_closed(&state.db).await;
        Some(access)
    }
}

async fn projected(
    state: &AppState,
    access: &mut Access,
    fanned: &Fanned,
) -> Option<Option<Utf8Bytes>> {
    let ev = &fanned.ev;
    let local = match ev {
        WsEvent::LayoutChanged { .. } => layout_for(state, access, ev).await?,
        WsEvent::ChannelCreated { .. }
        | WsEvent::ChannelRenamed { .. }
        | WsEvent::ChannelUpdated { .. } => channel_for(state, access, fanned).await?,
        WsEvent::MemberTimeout { .. } => own_timeout(state, access, ev).await?,
        _ => None,
    };
    if let Some(local) = local {
        return Some(serde_json::to_string(&local).ok().map(Into::into));
    }
    Some(event_frame(state, access, fanned).await)
}

pub(super) async fn run(
    state: &AppState,
    socket: &mut WebSocket,
    token: &str,
    proof: Option<&str>,
    upgrade: &trust::Upgrade,
    e2ee: bool,
) {
    let binary = protocol::protobuf(socket);
    let Some(sub) = Subscription::resolve(state, token).await else {
        send(socket, close_frame(ENDED)).await;
        return;
    };
    if !state.hub.connect_ok(&sub.user.username) {
        send(socket, close_frame(super::CLOSE_TOO_OFTEN)).await;
        return;
    }
    let Ok(mut paying) = trust::Paying::open(state, upgrade, Some(token), proof).await else {
        trust::refuse(socket).await;
        return;
    };
    let conn = state.hub.next_conn();
    let mut drain = Drain::subscribe(&state.hub);
    let mut inbox = state.hub.open(
        conn,
        &HashSet::from([Topic::All, Topic::User(sub.user.username.clone())]),
    );
    let _listening = Listening {
        hub: state.hub.clone(),
        conn,
    };
    let mut epoch = state.hub.epoch();
    let Some(mut access) = sub.access(state).await else {
        return;
    };
    access.e2ee = e2ee && sub.grant.encryption.is_some();
    state.hub.reconcile(conn, &access.topics(), 0);
    if !sub.live(state, token).await {
        send(socket, close_frame(ENDED)).await;
        return;
    }
    let every = state.trust.rent_every();
    let mut rent = tokio::time::interval_at(Instant::now() + every, every);
    let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    let mut heard = Instant::now();
    let mut frames = frame_bucket(heard);
    let mut through = 0;
    let deadline = sub.grant.expires_at.map(|at| {
        std::time::Duration::from_millis(
            at.saturating_mul(1000)
                .saturating_sub(state.clock.unix_ms())
                .max(0) as u64,
        )
    });
    let expiration = tokio::time::sleep(deadline.unwrap_or_default());
    tokio::pin!(expiration);
    loop {
        tokio::select! {
            _=&mut expiration, if deadline.is_some()=>break,
            frame=drain.next()=>if !send(socket,frame).await{return},
            _=rent.tick()=>if !trust::settle(&mut paying,state,socket).await{return},
            _=ping.tick()=>{
                if !sub.live(state,token).await{break}
                if heard.elapsed()>=SILENT_LIMIT || !send(socket,Frame::Ping(Default::default())).await{return}
            }
            _=epoch.changed()=>break,
            got=inbox.rx.recv()=>{
                let Some(fanned)=got else{return};
                if inbox.lagged(){break}
                through=fanned.seq;
                let ev=&fanned.ev;
                // A batch changes the user's memberships without individual
                // join / leave frames. Rebuild only this grant's allowed set.
                if matches!(ev, WsEvent::PolicyChanged { uid: Some(uid), .. } if *uid == sub.user.uid) {
                    if !sub.live(state,token).await {break}
                    let Some(mut fresh) = sub.access(state).await else {break};
                    fresh.e2ee = access.e2ee;
                    fresh.viewing = access.viewing.take().filter(|s| fresh.member_servers.contains(s));
                    fresh.topics_dirty = true;
                    access = fresh;
                }
                if matches!(ev, WsEvent::TokensRevoked{..}|WsEvent::ProtectionsChanged{..}|WsEvent::Banned{..}|WsEvent::SettingsChanged{..}) && !sub.live(state,token).await{break}
                let Some(wants)=on_event(state,conn,&mut access,ev).await else{break};
                if access.retry.pending(){break}
                if wants && sub.accepts(state,ev,token).await {
                    if sub.grant.expires_at.is_some_and(|t|t<=state.clock.unix()){break}
                    let Some(frame)=projected(state,&mut access,&fanned).await else{break};
                    if let Some(frame)=frame && !send(socket,Frame::Text(frame)).await{return}
                }
            }
            incoming=socket.recv()=>{
                heard=Instant::now();
                let Some(Ok(frame))=incoming else{return};
                if matches!(frame, Frame::Close(_)){return}
                if !matches!(frame,Frame::Text(_) | Frame::Binary(_)){continue}
                match admit_frame(&mut frames,heard){Some(true)=>{},Some(false)=>continue,None=>return}
                let Some(text) = protocol::command(frame, binary) else {continue};
                match serde_json::from_str::<ClientMsg>(&text){
                    Ok(ClientMsg::Trust{trust})=>{paying.renew(state,&trust).await;},
                    Ok(ClientMsg::Viewing{server:Some(server)}) if sub.picks(&server) && access.member_servers.contains(&server) && sub.grant.scopes.contains("servers.read") && paying.viewing(state)=>{
                        access.viewing=Some(server.clone());
                        access.topics_dirty=true;
                        if let Some(ev)=presence_snapshot(&state.hub,&access,&server)
                            && let Ok(json)=serde_json::to_string(&ev)
                            && !send(socket,Frame::Text(json.into())).await{return}
                    }
                    Ok(ClientMsg::Viewing{server:None})=>{access.viewing=None;access.topics_dirty=true;}
                    _=>{}
                }
            }
        }
        if access.roster_dirty {
            access.note_closed(&state.db).await
        }
        if std::mem::take(&mut access.topics_dirty) {
            access.member_servers.retain(|s| sub.picks(s));
            if access.viewing.as_deref().is_some_and(|s| !sub.picks(s)) {
                access.viewing = None;
            }
            state.hub.reconcile(conn, &access.topics(), through);
        }
    }
    send(socket, close_frame(ENDED)).await;
}
