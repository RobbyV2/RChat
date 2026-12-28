//! Direct-session group transport. Use the same access gate and client-frame
//! rewrite as the main connection. A group never owns presence, calls or RTC.
use std::collections::BTreeMap;
use std::time::Duration;

use super::*;
use crate::fanout::{Fanned, Inbox};
use crate::infrastructure::placement::sockets::{Fallback, Id, MAX_SERVERS, Seat};
use crate::infrastructure::placement::streams::server;
use crate::ws::{drain, trust};
use serde_json::{Value, json};

const REPLACED: (u16, &str) = (4409, "replaced");
const NO_GROUP: (u16, &str) = (4404, "no_group");

pub(super) async fn reject(socket: &mut WebSocket, key: &str) {
    let hello = json!({"type":"hello","group":key,"servers":[],"from":"0-0"});
    if drain::send(socket, Frame::Text(hello.to_string().into())).await {
        drain::send(socket, close_frame(NO_GROUP)).await;
    }
}

pub(super) fn interval(conn: u64, spread: u64) -> tokio::time::Interval {
    // Stagger passive notices across connections. Membership changes also
    // trigger immediate checks through the normal topic reconciliation.
    let ms = spread.saturating_mul(1000).max(1);
    let offset = conn.wrapping_mul(0x9e37_79b9_7f4a_7c15) % ms;
    let mut ticks = tokio::time::interval_at(
        Instant::now() + Duration::from_millis(offset),
        Duration::from_secs(2),
    );
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticks
}

async fn text(out: &Out, value: Value) -> bool {
    out.tx
        .send(protocol::outgoing(
            Frame::Text(value.to_string().into()),
            out.binary,
        ))
        .await
        .is_ok()
}

pub(super) async fn changes(
    state: &AppState,
    main: &mut MainGroups,
    access: &Access,
    out: &Out,
) -> bool {
    if access.retry.pending() {
        return true;
    }
    for notice in main.changes(
        state.hub.placement(),
        &access.member_servers,
        &access.waiting,
    ) {
        if !text(out, notice).await {
            return false;
        }
    }
    true
}

pub(super) async fn tick(
    state: &AppState,
    main: &mut MainGroups,
    access: &Access,
    out: &Out,
) -> bool {
    if !changes(state, main, access, out).await {
        return false;
    }
    if access.retry.pending() {
        return true;
    }
    let affected = main.recheck(state).await;
    affected.is_empty() || text(out, json!({"type":"resync","servers":affected})).await
}

pub(super) async fn control(
    state: &AppState,
    conn: u64,
    access: &mut Access,
    main: &mut MainGroups,
    out: &Out,
    control: GroupControl,
) -> bool {
    if access.retry.pending() {
        main.reset();
        access.missed = true;
        return true;
    }
    match control {
        GroupControl::GroupReady {
            group,
            servers,
            from,
        } => {
            if !changes(state, main, access, out).await {
                return false;
            }
            if !main.ready(state, &group, &servers, &from).await {
                // No remote receipt or no trustworthy local watermark: the
                // main socket keeps carrying all entries, including this group.
                main.decline(&group);
            }
            true
        }
        GroupControl::GroupFallback { group, after } => {
            match main.fallback(&group, after.as_deref()) {
                Fallback::Nothing => true,
                Fallback::Resync(names) => {
                    let servers: Vec<_> = names
                        .into_iter()
                        .filter(|s| access.member_servers.contains(s))
                        .collect();
                    text(out, json!({"type":"resync","servers":servers})).await
                }
                Fallback::Replay(entries) => {
                    if entries.is_empty() {
                        return true;
                    }
                    // A fallback can overtake a queued kick or revocation. Re-read
                    // the current session, memberships and gates before replaying.
                    if !access
                        .token_live(&state.db, &state.limits)
                        .await
                        .unwrap_or(false)
                    {
                        return false;
                    }
                    let Some(user) = access.user.as_deref() else {
                        return false;
                    };
                    let Ok(current) = ws_member_servers(&crate::ws::LAYER, &state.db, user).await
                    else {
                        return false;
                    };
                    access.viewable.clear();
                    access.floors.clear();
                    if access
                        .read_waiting(&state.db, &Settings::cached(&state.db).await)
                        .await
                        .is_err()
                    {
                        return false;
                    }
                    for entry in entries {
                        let Some(name) = server(&entry.ev) else {
                            continue;
                        };
                        if !current.contains(name)
                            || !access.member_servers.contains(name)
                            || access.waiting.contains(name)
                        {
                            continue;
                        }
                        if !crate::infrastructure::domains::socket_active() {
                            return false;
                        }
                        let Some(allowed) = on_event(state, conn, access, &entry.ev).await else {
                            return false;
                        };
                        if access.retry.pending() {
                            return false;
                        }
                        if allowed
                            && let Some(frame) = event_frame(state, access, &entry).await
                            && entry.position.is_some()
                            && out
                                .tx
                                .send(out.projected(&entry, entry.positioned(frame)))
                                .await
                                .is_err()
                        {
                            return false;
                        }
                    }
                    true
                }
            }
        }
    }
}

struct Group {
    key: String,
    conn: u64,
    held: BTreeMap<String, Id>,
    seat: Seat,
    revision: i64,
}

impl Group {
    /// New subscribers start above the dispatcher's position at registration.
    /// An already subscribed server keeps its own earlier lower bound.
    async fn update(
        &mut self,
        state: &AppState,
        access: &mut Access,
        out: &Out,
        first: bool,
    ) -> bool {
        let rt = state.hub.placement();
        if !rt.configured(&self.key) {
            if !first {
                text(
                    out,
                    json!({"type":"placement_changed","group":self.key,"realtime":"shared"}),
                )
                .await;
            }
            return false;
        }
        rt.restrict_tracking(&self.key, &mut access.member_servers, |s| {
            self.held.contains_key(s)
        });
        access.unread_rules.clear();
        access.moved.clear();
        access.topics_dirty = false;
        let mut names: Vec<_> = access
            .member_servers
            .difference(&access.waiting)
            .cloned()
            .collect();
        names.sort_unstable();
        if names.len() > MAX_SERVERS {
            return false;
        }
        if first && names.is_empty() {
            return false;
        }
        let before = self.held.len();
        self.held.retain(|s, _| names.binary_search(s).is_ok());
        let added: Vec<_> = names
            .iter()
            .filter(|name| !self.held.contains_key(*name))
            .cloned()
            .collect();
        let changed = first || !added.is_empty() || before != self.held.len();
        let notices = if first { Vec::new() } else { added.clone() };
        let Some(from) = state
            .hub
            .attach_group(self.conn, &self.key, &access.topics(), notices)
        else {
            return false;
        };
        for name in added {
            self.held.insert(name, from);
        }
        if changed && !self.seat.publish(state, &self.held).await {
            return false;
        }
        if first {
            return text(
                out,
                json!({"type":"hello","group":self.key,"servers":names,"from":from.to_string()}),
            )
            .await;
        }
        true
    }

    async fn reload(
        &mut self,
        state: &AppState,
        access: &mut Access,
        out: &Out,
        missed: bool,
    ) -> bool {
        self.revision = state.hub.placement().revision();
        if !access.refresh_on(state, self.conn, &state.db).await || access.retry.pending() {
            return false;
        }
        if !self.update(state, access, out, false).await {
            return false;
        }
        if missed {
            let servers: Vec<_> = self.held.keys().collect();
            if !text(out, json!({"type":"resync","servers":servers})).await {
                return false;
            }
        }
        true
    }

    async fn event(
        &mut self,
        state: &AppState,
        access: &mut Access,
        out: &Out,
        event: &Fanned,
    ) -> bool {
        if let Some((at, added)) = event.group_marker.as_deref() {
            if added.is_empty() {
                return text(out, json!({"type":"ping","at":at.to_string()})).await;
            }
            for name in added {
                if self.held.get(name) != Some(at) {
                    continue;
                }
                let notice = json!({
                    "type":"placement_changed", "server":name, "group":self.key,
                    "realtime":"own", "from":at.to_string()
                });
                if !text(out, notice).await {
                    return false;
                }
            }
            return true;
        }
        let ev = &event.ev;
        if let Some(name) = server(ev) {
            // Main stream entries always belong to the main socket. A group
            // socket consumes only its own stream, never another group's.
            let Some(at) = &event.position else {
                return true;
            };
            if at.group.as_deref() != Some(self.key.as_str())
                || self.held.get(name).is_none_or(|low| at.id <= *low)
                || !access.member_servers.contains(name)
                || access.waiting.contains(name)
            {
                return true;
            }
            let Some(deliver) = on_event(state, self.conn, access, ev).await else {
                return false;
            };
            if access.retry.pending() {
                return false;
            }
            if deliver && let Some(frame) = event_frame(state, access, event).await {
                return out
                    .tx
                    .send(out.projected(event, event.positioned(frame)))
                    .await
                    .is_ok();
            }
            return !access.retry.pending();
        }

        // The account topic also carries unrelated DMs, typing, RTC and
        // notifications. Only run the state tracker on changes relevant to
        // this connection. None are forwarded on the group transport.
        if !matches!(
            ev,
            WsEvent::MemberJoined { .. }
                | WsEvent::MemberLeft { .. }
                | WsEvent::MemberKicked { .. }
                | WsEvent::MembersPurged { .. }
                | WsEvent::ServerBanned { .. }
                | WsEvent::ServerCreated { .. }
                | WsEvent::AdminChanged { .. }
                | WsEvent::RolesChanged { .. }
                | WsEvent::MemberRolesChanged { .. }
                | WsEvent::MemberGate { .. }
                | WsEvent::OnboardingChanged { .. }
                | WsEvent::StaffViewOpened { .. }
                | WsEvent::ChannelPermsChanged { .. }
                | WsEvent::ChannelsPermsChanged { .. }
                | WsEvent::ChannelDeleted { .. }
                | WsEvent::ServerRenamed { .. }
                | WsEvent::ServerUpdated { .. }
                | WsEvent::ServerDeleted { .. }
                | WsEvent::Banned { .. }
                | WsEvent::TokensRevoked { .. }
                | WsEvent::SettingsChanged { .. }
                | WsEvent::PolicyChanged { .. }
                | WsEvent::SiteAdminChanged { .. }
                | WsEvent::ProtectionsChanged { .. }
        ) {
            return true;
        }
        if on_event(state, self.conn, access, ev).await.is_none() || access.retry.pending() {
            return false;
        }
        match ev {
            WsEvent::Banned { username } if Some(username) == access.user.as_ref() => return false,
            WsEvent::TokensRevoked { username } if Some(username) == access.user.as_ref() => {
                if !access
                    .token_live(&state.db, &state.limits)
                    .await
                    .unwrap_or(false)
                {
                    return false;
                }
            }
            WsEvent::ProtectionsChanged { username, .. }
                if Some(username) == access.user.as_ref() =>
            {
                if !access
                    .token_live(&state.db, &state.limits)
                    .await
                    .unwrap_or(false)
                {
                    return false;
                }
            }
            WsEvent::SiteAdminChanged { uid: Some(uid), .. } if Some(*uid) == access.uid => {
                if !access
                    .token_live(&state.db, &state.limits)
                    .await
                    .unwrap_or(false)
                {
                    return false;
                }
            }
            WsEvent::SettingsChanged { settings } => {
                if state.domains.refresh(state).await.is_err()
                    || !crate::infrastructure::domains::socket_active()
                    || !access.settings_changed(state, self.conn, settings).await
                {
                    return false;
                }
                access.topics_dirty = true;
            }
            _ => {}
        }
        if access.retry.pending() {
            return false;
        }
        if access.topics_dirty || !access.moved.is_empty() {
            return self.update(state, access, out, false).await;
        }
        true
    }
}

/// No voice snapshot, presence announce, drop_conn, wildcard subscription
/// or grant forwarding runs on this path. The parent owns the address slot.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run(
    state: &AppState,
    mut socket: WebSocket,
    conn: u64,
    mut inbox: Inbox,
    mut access: Access,
    mut paying: trust::Paying,
    key: String,
    binding: Binding,
) {
    let rt = state.hub.placement();
    if state.bus.is_none()
        || !state.hub.ready()
        || !rt.configured(&key)
        || access
            .member_servers
            .difference(&access.waiting)
            .next()
            .is_none()
        || access.member_servers.len() > MAX_SERVERS
        || state.hub.group_position(&key).is_none()
    {
        return reject(&mut socket, &key).await;
    }
    let Some(seat) =
        state
            .hub
            .group_sockets()
            .take(binding, conn, &key, state.hub.limits().conns_per_user)
    else {
        return reject(&mut socket, &key).await;
    };
    let mut group = Group {
        key,
        conn,
        seat,
        held: BTreeMap::new(),
        revision: rt.revision(),
    };
    let mut epoch = state.hub.epoch();
    let mut drain = drain::Drain::subscribe(&state.hub);
    let mut heard = Instant::now();
    let mut frames = frame_bucket(heard);
    let mut ping = tokio::time::interval_at(heard + PING_EVERY, PING_EVERY);
    let every = state.trust.rent_every();
    let mut rent = tokio::time::interval_at(heard + every, every);
    let mut check = tokio::time::interval(Duration::from_secs(2));
    let binary = protocol::protobuf(&socket);
    let (sink, mut stream) = socket.split();
    let out = Out::spawn(
        sink,
        state.limits.ws_out_frames,
        state.limits.ws_send_timeout(),
        binary,
    );
    if !group.update(state, &mut access, &out, true).await {
        group.seat.finish(state).await;
        return;
    }
    loop {
        if !crate::infrastructure::domains::socket_active() {
            break;
        }
        let deadline = [access.setup_deadline, access.session_ends]
            .into_iter()
            .flatten()
            .min();
        let wait = deadline.map(|at| {
            Duration::from_millis(
                at.saturating_mul(1000)
                    .saturating_sub(state.clock.unix_ms())
                    .max(0) as u64,
            )
        });
        if wait == Some(Duration::ZERO) {
            if !access
                .token_live(&state.db, &state.limits)
                .await
                .unwrap_or(false)
            {
                break;
            }
            continue;
        }
        tokio::select! {
            _ = &mut group.seat.replaced => {
                let _ = out.tx.send(close_frame(REPLACED)).await;
                break
            }
            frame = drain.next() => {
                let close = matches!(frame, Frame::Close(_));
                if out.tx.send(protocol::outgoing(frame, binary)).await.is_err() || close { break }
            }
            _ = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => continue,
            _ = rent.tick() => match paying.tick(state).await {
                trust::Next::Nothing => {}
                trust::Next::Low => if !text(&out, json!({"type":"trust_low"})).await { break },
                trust::Next::Reconnect { after_ms } => {
                    text(&out, json!({"type":"reconnect","after_ms":after_ms})).await;
                    let _ = out.tx.send(close_frame(trust::CLOSE_TRUST)).await;
                    break
                }
            },
            _ = check.tick() => {
                if group.revision != rt.revision() && !group.reload(state, &mut access, &out, false).await { break }
            }
            _ = ping.tick() => {
                if heard.elapsed() > SILENT_LIMIT || !access.token_live(&state.db, &state.limits).await.unwrap_or(false)
                    || !group.update(state, &mut access, &out, false).await
                    || !group.seat.publish(state, &group.held).await || state.hub.group_ping(conn, &group.key).is_none()
                    || out.tx.send(Frame::Ping(Default::default())).await.is_err() { break }
            }
            event = inbox.rx.recv() => {
                let Some(event) = event else { break };
                if inbox.lagged() {
                    inbox.drain();
                    if !group.reload(state, &mut access, &out, true).await { break }
                } else if !group.event(state, &mut access, &out, &event).await { break }
            }
            frame = stream.next() => {
                heard = Instant::now();
                match frame {
                    Some(Ok(data @ (Frame::Text(_) | Frame::Binary(_)))) => {
                        match admit_frame(&mut frames, heard) {
                            Some(true) => {}
                            Some(false) => continue,
                            None => break,
                        }
                        let Some(raw) = protocol::command(data, binary) else { continue };
                        // A subscribe may prompt a recheck after a join. It
                        // cannot widen this socket with public/guest grants.
                        if let Ok(ClientMsg::Subscribe { mut servers, .. }) = serde_json::from_str(&raw) {
                            servers.retain(|name| !access.member_servers.contains(name));
                            if !servers.is_empty() {
                                access.sub.want(servers, HashMap::new());
                                if access.sub.take(|names, _| names.len(), heard).is_some()
                                    && !group.reload(state, &mut access, &out, false).await { break }
                            }
                        }
                    }
                    Some(Ok(Frame::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
            Ok(()) = epoch.changed() => {
                inbox.drain();
                if !group.reload(state, &mut access, &out, true).await { break }
            }
            _ = out.tx.closed() => break,
        }
    }
    drop(out);
    group.seat.finish(state).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, temp_state};
    use crate::infrastructure::placement::sockets::Position;
    use crate::ws::At;

    fn member() -> Access {
        let mut access = Access::new(Some("pat".into()), false, HashSet::from(["club".into()]));
        access.uid = Some(9);
        access.token = Some("expired-session".into());
        access.group = Some("east".into());
        access.viewable.insert(7, ("club".into(), true, None));
        access
    }

    fn receiver(hub: &Hub) -> Group {
        let conn = hub.next_conn();
        let seat = hub
            .group_sockets()
            .take(Binding::new(9, "expired-session", "tab"), conn, "east", 20)
            .unwrap();
        Group {
            key: "east".into(),
            conn,
            seat,
            held: [("club".into(), Id::default())].into(),
            revision: 0,
        }
    }

    fn typing(key: Option<&str>) -> Fanned {
        let event = WsEvent::Typing {
            at: At {
                server: Some("club".into()),
                channel_id: Some(7),
                ..Default::default()
            },
            scope: "c7".into(),
            username: "other".into(),
            display_name: "Other".into(),
            until: 400,
        };
        let mut f = Fanned::new(event, 1);
        f.position = Position::event(&f.ev, key, "10-0");
        f
    }

    #[test]
    fn a_group_has_neither_admin_and_view_topics_nor_an_online_announcement() {
        let (hub, mut ops) = Hub::replicated();
        let mut access = member();
        access.site_admin = true;
        access.viewing = Some("club".into());
        assert_eq!(
            access.topics(),
            HashSet::from([Topic::User("pat".into()), Topic::Server("club".into())])
        );
        access.sync(&hub, hub.next_conn());
        assert!(ops.try_recv().is_err());
    }

    #[tokio::test]
    async fn group_messages_follow_channel_checks_and_revocation_without_forwarding_state() {
        let (state, path) = temp_state("placement_socket_gate").await;
        let (tx, mut rx) = mpsc::channel(8);
        let out = Out { tx, binary: false };
        let mut access = member();
        let mut group = receiver(&state.hub);
        for key in [None, Some("another")] {
            assert!(group.event(&state, &mut access, &out, &typing(key)).await);
        }
        assert!(rx.try_recv().is_err());
        assert!(
            group
                .event(&state, &mut access, &out, &typing(Some("east")))
                .await
        );
        let Frame::Text(raw) = rx.try_recv().unwrap() else {
            panic!("expected text")
        };
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["type"], "typing");
        assert_eq!(parsed["at"]["stream"], "g:east");
        let permission = Fanned::new(
            WsEvent::ChannelPermsChanged {
                server: "club".into(),
                channel_id: 7,
            },
            2,
        );
        assert!(group.event(&state, &mut access, &out, &permission).await);
        assert!(!access.viewable.contains_key(&7));
        assert!(
            group
                .event(&state, &mut access, &out, &typing(Some("east")))
                .await
        );
        assert!(rx.try_recv().is_err());
        let revoked = Fanned::new(
            WsEvent::TokensRevoked {
                username: "pat".into(),
            },
            3,
        );
        assert!(!group.event(&state, &mut access, &out, &revoked).await);
        assert!(rx.try_recv().is_err());
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_kick_removes_group_delivery_before_the_next_message() {
        let (state, path) = temp_state("placement_socket_kick").await;
        let (tx, mut rx) = mpsc::channel(8);
        let out = Out { tx, binary: false };
        let mut access = member();
        let mut group = receiver(&state.hub);
        let kick = Fanned::new(
            WsEvent::MemberKicked {
                server: "club".into(),
                username: "pat".into(),
                banned: true,
            },
            1,
        );
        let _ = group.event(&state, &mut access, &out, &kick).await;
        assert!(!access.member_servers.contains("club"));
        let _ = group
            .event(&state, &mut access, &out, &typing(Some("east")))
            .await;
        while let Ok(Frame::Text(raw)) = rx.try_recv() {
            let body: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(body["type"], "placement_changed");
        }
        done(state, path).await;
    }
}
