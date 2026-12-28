use super::*;
use crate::ws;
use tokio::sync::oneshot;

struct Dispatch {
    command: Command,
    done: oneshot::Sender<bool>,
}

struct Socket {
    admitted: bool,
    username: String,
    channel: i64,
    send: mpsc::Sender<Dispatch>,
}

/// Reservations count against both caps before starting any async work.
/// Only successfully authorized subscriptions add to the peer's allowance.
#[derive(Default)]
pub(super) struct HostSockets {
    sockets: HashMap<Conn, Socket>,
    reserved: HashMap<String, usize>,
    live: HashMap<String, usize>,
}

impl HostSockets {
    pub(super) fn live(&self) -> usize {
        self.live.len()
    }

    fn reserve(
        &mut self,
        id: Conn,
        socket: Socket,
        host_cap: usize,
        member_cap: usize,
    ) -> Result<(), &'static str> {
        if self.sockets.len() >= host_cap
            || self.reserved.get(&socket.username).copied().unwrap_or(0) >= member_cap
            || self.sockets.contains_key(&id)
        {
            return Err("full");
        }
        *self.reserved.entry(socket.username.clone()).or_default() += 1;
        self.sockets.insert(id, socket);
        Ok(())
    }

    fn admit(&mut self, id: Conn) {
        if let Some(socket) = self.sockets.get_mut(&id)
            && !socket.admitted
        {
            *self.live.entry(socket.username.clone()).or_default() += 1;
            socket.admitted = true;
        }
    }

    fn remove(&mut self, id: Conn) {
        let Some(socket) = self.sockets.remove(&id) else {
            return;
        };
        let subtract = |table: &mut HashMap<String, usize>| {
            if let Some(n) = table.get_mut(&socket.username) {
                *n -= 1;
                if *n == 0 {
                    table.remove(&socket.username);
                }
            }
        };
        subtract(&mut self.reserved);
        if socket.admitted {
            subtract(&mut self.live);
        }
    }
}

/// A verified caller owns a random connection id only for the user and
/// channel under which it first subscribed.
pub(super) async fn accept(
    state: &AppState,
    peer: &Peer,
    frame: pb::Frame,
) -> Result<(), &'static str> {
    let id: Conn = frame.conn.try_into().map_err(|_| "invalid")?;
    let (format, command) = Command::decode(&frame.msg, media::decode_command).ok_or("invalid")?;
    let channel = command.channel;
    let username = frame.username;
    let user = peer.qualified(&username).map_err(|_| "invalid")?;
    let host = peer.0.authority();
    if channel <= 0 {
        return Err("invalid");
    }
    let send = {
        let mut sockets = state.remote_streams.sockets.lock().unwrap();
        if let Some(socket) = sockets.get(host).and_then(|group| group.sockets.get(&id)) {
            if socket.username != username || socket.channel != channel {
                return Err("forbidden");
            }
            socket.send.clone()
        } else {
            if command.kind() != "subscribe" {
                return Err("unknown_conn");
            }
            let (send, rx) = mpsc::channel(32);
            sockets.entry(host.to_owned()).or_default().reserve(
                id,
                Socket {
                    username: username.clone(),
                    channel,
                    send: send.clone(),
                    admitted: false,
                },
                state.limits.fed_server_vconns_per_host,
                state.limits.fed_server_vconns_per_member,
            )?;
            let socket = Virtual {
                state: state.clone(),
                peer: Peer(peer.0.clone()),
                id,
                username,
                user,
                channel,
                conn: state.hub.next_conn(),
                server: String::new(),
                format,
            };
            tokio::spawn(socket.run(rx));
            send
        }
    };
    let (done, reply) = oneshot::channel();
    send.try_send(Dispatch { command, done })
        .map_err(|_| "full")?;
    match tokio::time::timeout(Duration::from_secs(3), reply).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err("forbidden"),
        _ => Err("unknown_conn"),
    }
}

struct Virtual {
    state: AppState,
    peer: Peer,
    id: Conn,
    username: String,
    user: String,
    channel: i64,
    conn: u64,
    server: String,
    format: Payload,
}

impl Virtual {
    async fn resolve(&self) -> Result<(User, access::ResolvedChannel), ApiError> {
        let db = &self.state.db;
        permitted(db, &self.peer.0, REALTIME, Dir::In).await?;
        let actor = self.peer.person(db, &self.username).await?;
        let channel =
            access::resolve_channel(db, self.channel, Some(&actor), &access::Proof::none()).await?;
        let server = channel.server().member()?.name().to_owned();
        if !self.server.is_empty() && self.server != server {
            return Err(not_found());
        }
        membership(&mut *db.acquire().await?, &server, &self.peer.0)
            .await?
            .check(
                &self.peer.0,
                self.state.limits.fed_remote_members_per_server,
                0,
                Status::Member,
            )
            .map_err(|_| not_found())?;
        Ok((actor, channel))
    }

    async fn run(mut self, mut rx: mpsc::Receiver<Dispatch>) {
        if let Ok((_, channel)) = self.resolve().await {
            self.server = channel.server().name().to_owned();
            tokio::select! {
                biased;
                _ = cluster::lost(&self.state) => (),
                _ = self.listen(&mut rx) => (),
            }
            self.state
                .remote_streams
                .presence
                .remove(&self.state.hub, &self.user, self.conn);
            if self.state.hub.seat_of(&self.user, self.conn).is_some() {
                voice::disconnect(&self.state, &self.user, self.conn).await;
            } else {
                let _ = self.state.hub.drop_conn(&self.user, self.conn).await;
            }
            self.state.hub.close(self.conn);
        } else if let Some(req) = rx.recv().await {
            let _ = req.done.send(false);
        }
        let host = self.peer.0.authority();
        let mut sockets = self.state.remote_streams.sockets.lock().unwrap();
        if let Some(group) = sockets.get_mut(host) {
            group.remove(self.id);
            if group.sockets.is_empty() {
                sockets.remove(host);
            }
        }
    }

    async fn listen(&self, rx: &mut mpsc::Receiver<Dispatch>) {
        let mut inbox = self.state.hub.open(
            self.conn,
            &[
                Topic::Server(self.server.clone()),
                Topic::View(self.server.clone()),
                Topic::User(self.user.clone()),
            ]
            .into_iter()
            .collect(),
        );
        let Some(out) = delivery::sender(&self.state, &self.peer.0, self.format) else {
            return;
        };
        let mut in_voice = false;
        let mut sfu = voice::HolderSfu::default();
        let mut roster_due: Option<Instant> = None;
        let mut previous = None;
        let mut publish_snapshot = false;
        let mut deadline = Instant::now() + Duration::from_secs(60);
        loop {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => break,
                _ = tokio::time::sleep_until(roster_due.unwrap_or(deadline)), if roster_due.is_some() => {
                    roster_due=None;
                    let Ok((_,channel))=self.resolve().await else {
                        out.resync(self.id,self.channel);
                        break;
                    };
                    let next=presence::snapshot(&self.state,&channel).await.unwrap_or(None);
                    if next != previous || publish_snapshot && next.is_some() {
                        out.presence(self.id,self.channel,&self.server,next.and_then(|s|s.count));
                    }
                    previous=next;
                    publish_snapshot=false;
                }
                frame = rx.recv() => {
                    let Some(req) = frame else { break };
                    if req.command.kind() == "close" {
                        let _ = req.done.send(true);
                        break;
                    }
                    let kind = req.command.kind();
                    let subscribe = kind == "subscribe";
                    let keep = kind == "keep";
                    let next_voice = match kind {
                        "voice_join" => true,
                        "voice_leave" => false,
                        _ => in_voice,
                    };
                    let ok = !req.done.is_closed()
                        && (!keep || !in_voice || self.still_joined().await)
                        && self.command(&out,&mut sfu,req.command).await.is_ok();
                    in_voice = next_voice;
                    if ok && subscribe
                        && let Some(group)=self.state.remote_streams.sockets.lock().unwrap().get_mut(self.peer.0.authority()) {
                        group.admit(self.id);
                    }
                    if req.done.send(ok).is_err() { break; }
                    if !ok {
                        out.resync(self.id, self.channel);
                        break;
                    }
                    if (subscribe || keep) && !in_voice {
                        publish_snapshot=true;
                        roster_due.get_or_insert(Instant::now()+Duration::from_millis(250));
                    }
                    deadline = Instant::now() + Duration::from_secs(60);
                }
                got = inbox.rx.recv() => {
                    let Some(item) = got else { break };
                    if inbox.lagged() {
                        inbox.drain();
                        out.resync(self.id,self.channel);
                        if !in_voice {
                            publish_snapshot=true;
                            roster_due=Some(Instant::now());
                        }
                        continue;
                    }
                    let ev = &item.ev;
                    let permissions = membership_event(ev, &self.server, &self.user, self.channel);
                    if !in_voice && (permissions
                        || matches!(ev,WsEvent::PresenceChanged {server,..} if server==&self.server)
                        || matches!(ev,WsEvent::ServerUpdated {server} if server.name==self.server)
                        || matches!(ev,WsEvent::SettingsChanged{..})) {
                        // One writer-side roster check per burst. Leave RTC
                        // traffic independent of membership list activity.
                        roster_due.get_or_insert(Instant::now()+Duration::from_secs(1));
                    }
                    if in_voice && (permissions || matches!(ev, WsEvent::VoiceState { channel_id, .. } if *channel_id == self.channel))
                        && !self.still_joined().await {
                        out.resync(self.id, self.channel);
                        break;
                    }
                    let voice = voice::wants(&self.state, &self.user, self.conn, &self.server, self.channel, ev);
                    let text = ws::remote_wants(ev,&self.user,&self.server,self.channel);
                    if !voice && !text && !permissions { continue; }
                    let Ok((_,channel)) = self.resolve().await else {
                        out.resync(self.id, self.channel);
                        break;
                    };
                    if let WsEvent::Typing { username, scope, .. } = ev {
                        // Thread scopes may have an older history floor. Only
                        // forward visible channel typers, never hidden people.
                        if text && scope == &format!("c{}",self.channel)
                            && self.state.hub.is_online(&self.server,username)
                            && (username.contains('@') || self.state.hub.shown_anywhere(username))
                        {
                            out.event(self.id, self.channel, ev);
                        }
                    } else if voice {
                        out.event(self.id, self.channel, ev);
                    } else if permissions && !in_voice {
                        out.resync(self.id, self.channel);
                    } else if text {
                        // The history endpoint applies floors, thread visibility, redactions,
                        // reaction and notice rules. Do not send unfiltered message bodies.
                        let head = self.head(&channel, ev).await;
                        out.changed(self.id, self.channel, head);
                    }
                }
            }
        }
    }

    async fn head(&self, channel: &access::ResolvedChannel, ev: &WsEvent) -> Option<i64> {
        let WsEvent::Message { message, .. } = ev else {
            return None;
        };
        if message.kind != "user"
            || message.channel_id != Some(self.channel)
            || message.dm_id.is_some()
            || message.thread_root_id.is_some()
            || message
                .expires_at
                .is_some_and(|t| t <= self.state.clock.unix())
        {
            return None;
        }
        let floor = channel.history_floor(&self.state.db).await.ok()?;
        floor
            .since()
            .is_none_or(|since| message.created_at >= since)
            .then_some(message.id)
    }

    async fn still_joined(&self) -> bool {
        voice::still_joined(
            &self.state,
            &self.user,
            self.conn,
            &self.server,
            self.channel,
        )
        .await
    }

    async fn command(
        &self,
        out: &delivery::Sender,
        sfu: &mut voice::HolderSfu,
        command: Command,
    ) -> Result<(), ApiError> {
        let (user, channel) = self.resolve().await?;
        if command.kind() == "voice_leave" {
            *sfu = Default::default();
        }
        let state = &self.state;
        let joined = || state.hub.owns_voice(&self.user, self.channel, self.conn);
        if matches!(command.kind(), "subscribe" | "keep") {
            state.remote_streams.presence.update(
                &state.hub,
                &self.user,
                self.conn,
                &self.server,
                &command.msg,
            );
        }
        match command.kind() {
            "subscribe" => {
                // Close the race between the initial REST page and installing the virtual inbox.
                if !joined() {
                    out.resync(self.id, self.channel);
                    return Ok(());
                }
            }
            "keep" if !joined() => return Ok(()),
            "keep" => {}
            "voice_sfu" if joined() => return sfu.send(command.msg),
            _ => {
                let action = channel_msg(self.channel, &command.msg).ok_or_else(not_found)?;
                let joining = matches!(&action, ClientMsg::VoiceJoin { .. });
                match action {
                    ClientMsg::Typing { scope } | ClientMsg::TypingStop { scope } => {
                        if !state.remote_streams.presence.visible(
                            &self.user,
                            self.conn,
                            &self.server,
                        ) || !channel.can_send_text(&state.db).await?
                            || channel
                                .switches(&Settings::cached(&state.db).await)
                                .part::<rchat_settings::features::Typing>()
                                .is_none()
                            || spend(&state.db, format!("typing\n{}", self.user), 60, 60).is_err()
                        {
                            return Ok(());
                        }
                        state.hub.broadcast(WsEvent::Typing {
                            at: ws::At {
                                server: Some(self.server.clone()),
                                channel_id: Some(self.channel),
                                dm_id: None,
                                dm_users: None,
                            },
                            scope,
                            username: user.username,
                            display_name: user.display_name,
                            until: if command.kind() == "typing" {
                                state.clock.unix() + ws::TYPING_TTL
                            } else {
                                0
                            },
                        });
                        return Ok(());
                    }
                    ClientMsg::VoiceAudio { .. } | ClientMsg::VoiceLeave if !joined() => {
                        return Err(not_found());
                    }
                    msg => voice::dispatch(state, &self.user, self.conn, &self.server, msg).await?,
                }
                if !joining {
                    return Ok(());
                }
            }
        }
        for event in
            voice::snapshot(state, &self.server, self.channel, &self.user, self.conn).await?
        {
            out.event(self.id, self.channel, &event);
        }
        if command.kind() == "voice_join" {
            let (out, id, channel) = (out.clone(), self.id, self.channel);
            *sfu = voice::HolderSfu::start(
                state,
                &self.user,
                self.conn,
                &self.server,
                channel,
                move |event| out.put(id, channel, event),
            );
        }
        Ok(())
    }
}

fn membership_event(ev: &WsEvent, server: &str, user: &str, channel: i64) -> bool {
    match ev {
        WsEvent::MemberLeft {
            server: s,
            username,
        }
        | WsEvent::MemberKicked {
            server: s,
            username,
            ..
        }
        | WsEvent::ServerBanned {
            server: s,
            username,
        }
        | WsEvent::MemberRolesChanged {
            server: s,
            username,
            ..
        }
        | WsEvent::AdminChanged {
            server: s,
            username,
            ..
        } => s == server && username == user,
        WsEvent::ChannelDeleted {
            server: s,
            channel_id,
            ..
        }
        | WsEvent::ChannelPermsChanged {
            server: s,
            channel_id,
        } => s == server && *channel_id == channel,
        WsEvent::ChannelsPermsChanged {
            server: s,
            channel_ids,
        } => s == server && channel_ids.contains(&channel),
        WsEvent::ChannelUpdated {
            server: s,
            channel: target,
        } => s == server && target.id == channel,
        WsEvent::RolesChanged { server: s }
        | WsEvent::ServerDeleted { name: s }
        | WsEvent::MembersPurged { server: s, .. }
        | WsEvent::MembersChanged { server: s, .. }
        | WsEvent::ServerRenamed { old_name: s, .. } => s == server,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn socket(user: &str) -> Socket {
        Socket {
            username: user.into(),
            channel: 1,
            admitted: false,
            send: mpsc::channel(1).0,
        }
    }

    #[test]
    fn pending_seats_count_toward_caps_but_only_live_accounts_grow_the_allowance() {
        let mut host = HostSockets::default();
        host.reserve([1; 8], socket("alice"), 3, 2).unwrap();
        host.reserve([2; 8], socket("alice"), 3, 2).unwrap();
        assert_eq!(host.reserve([3; 8], socket("alice"), 3, 2), Err("full"));
        assert_eq!(host.live(), 0);
        host.admit([1; 8]);
        host.admit([1; 8]);
        host.admit([2; 8]);
        assert_eq!(host.live(), 1);
        host.reserve([3; 8], socket("bob"), 3, 2).unwrap();
        assert_eq!(host.reserve([4; 8], socket("carol"), 3, 2), Err("full"));
        host.admit([3; 8]);
        assert_eq!(host.live(), 2);
        host.remove([1; 8]);
        host.remove([1; 8]);
        assert_eq!(host.live(), 2);
        host.remove([2; 8]);
        assert_eq!(host.live(), 1);
        host.reserve([4; 8], socket("alice"), 3, 2).unwrap();
        host.remove([4; 8]);
        host.remove([3; 8]);
        assert!(host.reserved.is_empty() && host.live() == 0 && host.sockets.is_empty());
    }
}
