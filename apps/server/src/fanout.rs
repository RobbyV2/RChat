use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use axum::body::Bytes;
use axum::extract::ws::Utf8Bytes;
use tokio::sync::{OnceCell, mpsc};

use crate::api::access::ChannelPolicy;
use crate::infrastructure::placement::sockets::{Id, Position};
use crate::ws::WsEvent;

/// Events each connection's inbox holds by default.
pub const INBOX: usize = 512;
/// Channel policies kept by default.
pub const CHANNELS_KEPT: usize = 100_000;

pub struct Fanned {
    pub ev: WsEvent,
    pub seq: u64,
    pub(crate) position: Option<Position>,
    pub(crate) group_marker: Option<Box<(Id, Vec<String>)>>,
    json: OnceLock<Option<Utf8Bytes>>,
    positioned: OnceLock<Utf8Bytes>,
    binary: OnceLock<Option<Bytes>>,
    positioned_binary: OnceLock<Option<Bytes>>,
    order: OnceCell<Arc<Vec<i64>>>,
}

impl Fanned {
    pub fn new(ev: WsEvent, seq: u64) -> Fanned {
        Fanned {
            ev,
            seq,
            position: None,
            group_marker: None,
            json: OnceLock::new(),
            positioned: OnceLock::new(),
            binary: OnceLock::new(),
            positioned_binary: OnceLock::new(),
            order: OnceCell::new(),
        }
    }

    /// The channel order of `server`, loaded once for all connections that get this event.
    pub async fn channel_order(
        &self,
        db: &crate::db::Db,
        server: &str,
    ) -> sqlx::Result<Arc<Vec<i64>>> {
        self.order
            .get_or_try_init(|| async {
                crate::api::categories::channel_order(db, server)
                    .await
                    .map(Arc::new)
            })
            .await
            .cloned()
    }

    pub fn frame(&self) -> Option<Utf8Bytes> {
        self.json
            .get_or_init(|| {
                let json = match &self.ev {
                    WsEvent::MembersPurged {
                        server,
                        usernames: _,
                    } => serde_json::to_string(&WsEvent::RolesChanged {
                        server: server.clone(),
                    }),
                    ev => serde_json::to_string(ev),
                };
                json.ok().map(Utf8Bytes::from)
            })
            .clone()
    }

    /// Cache the extension only for the shared client serialization. A poll
    /// or bulk deletion rewritten for one viewer must stay private to them.
    pub(crate) fn positioned(&self, frame: Utf8Bytes) -> Utf8Bytes {
        let Some(at) = &self.position else {
            return frame;
        };
        if self
            .json
            .get()
            .and_then(Option::as_ref)
            .is_some_and(|shared| std::ptr::eq(shared.as_str(), frame.as_str()))
        {
            self.positioned.get_or_init(|| at.annotate(frame)).clone()
        } else {
            at.annotate(frame)
        }
    }

    /// Encode the exact authorized view. As for positions, only an identical
    /// shared buffer can reuse a cached result. Never cache a viewer's rewrite.
    pub(crate) fn protobuf(&self, frame: &Utf8Bytes) -> Option<Bytes> {
        let encode = || rchat_fed::pb::realtime::encode_event(frame).map(Bytes::from);
        let same = |shared: &Utf8Bytes| std::ptr::eq(shared.as_str(), frame.as_str());
        if self.json.get().and_then(Option::as_ref).is_some_and(same) {
            self.binary.get_or_init(encode).clone()
        } else if self.positioned.get().is_some_and(same) {
            self.positioned_binary.get_or_init(encode).clone()
        } else {
            encode()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Topic {
    All,
    Admin,
    User(String),
    Server(String),
    View(String),
    Room(String),
    Remote(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target<'a> {
    Admins,
    User(&'a str),
    Server(&'a str),
    View(&'a str),
    Room(&'a str),
    Remote(&'a str),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Route<'a> {
    Everyone,
    To(Vec<Target<'a>>),
}

fn scoped<'a>(server: &'a Option<String>, dm_users: &'a Option<Vec<String>>) -> Vec<Target<'a>> {
    match (server, dm_users) {
        (Some(s), _) => vec![Target::Server(s)],
        (None, Some(users)) => users.iter().map(|u| Target::User(u)).collect(),
        (None, None) => Vec::new(),
    }
}

fn users(list: &[String]) -> Vec<Target<'_>> {
    list.iter().map(|u| Target::User(u)).collect()
}

// Both routing and socket filtering match these events by the same single recipient.
macro_rules! single_user_event {
    ($user:ident) => {
        WsEvent::Banned { username: $user }
            | WsEvent::ServerBanned {
                server: _,
                username: $user,
            }
            | WsEvent::PresenceMode {
                username: $user,
                appear_offline: _,
                seq: _,
            }
            | WsEvent::PresenceChoice {
                username: $user,
                server: _,
                choice: _,
            }
            | WsEvent::ReadUpdated {
                username: $user,
                scope: _,
                last_read: _,
                pings_until: _,
            }
            | WsEvent::ReadMarkedUnread {
                username: $user,
                scope: _,
                last_read: _,
            }
            | WsEvent::Ping {
                username: $user,
                ping: _,
            }
            | WsEvent::PingCount {
                username: $user,
                scope: _,
                pings: _,
                pings_until: _,
                mention_until: _,
                thread_pings: _,
            }
            | WsEvent::DmClosed {
                username: $user,
                dm_id: _,
            }
            | WsEvent::DmReopened {
                username: $user,
                dm_id: _,
            }
            | WsEvent::GroupPingsSeen {
                username: $user,
                scope: _,
                message_ids: _,
            }
            | WsEvent::UserBlocked {
                username: $user,
                blocked: _,
            }
            | WsEvent::UserUnblocked {
                username: $user,
                blocked: _,
            }
            | WsEvent::PollVoted {
                username: $user,
                message_id: _,
            }
            | WsEvent::BulkDeleteProgress {
                username: $user,
                job: _,
            }
            | WsEvent::P2pHookQueued {
                username: $user,
                hook_id: _,
                pending: _,
            }
            | WsEvent::Notice {
                username: $user,
                notice: _,
            }
            | WsEvent::SecurityNotice {
                username: $user,
                kind: _,
            }
            | WsEvent::ScheduledUpdated {
                username: $user,
                scheduled: _,
            }
            | WsEvent::ScheduledRemoved {
                username: $user,
                id: _,
                sent_message_id: _,
            }
            | WsEvent::StaffViewOpened {
                username: $user,
                channel_id: _,
            }
            | WsEvent::SealJobProgress {
                username: $user,
                job: _,
            }
            | WsEvent::MemberGate {
                server: _,
                username: $user,
                state: _,
                missing: _,
            }
            | WsEvent::FriendRequestAdded {
                username: $user,
                request: _,
            }
            | WsEvent::FriendRequestRemoved {
                username: $user,
                other: _,
            }
            | WsEvent::FriendAdded {
                username: $user,
                friend: _,
            }
            | WsEvent::FriendRemoved {
                username: $user,
                friend: _,
            }
            | WsEvent::FriendPresence {
                username: $user,
                friend: _,
                online: _,
            }
            | WsEvent::PrivacyChanged {
                username: $user,
                privacy: _,
            }
            | WsEvent::ApplicationChanged {
                username: $user,
                application: _,
            }
            | WsEvent::GrantsChanged { username: $user }
            | WsEvent::SessionsChanged { username: $user }
            | WsEvent::TwoFactorChanged {
                username: $user,
                on: _,
            }
            | WsEvent::ProtectionsChanged {
                username: $user,
                restricted: _,
                next: _,
            }
            | WsEvent::E2eeKeypackagesLow {
                device_id: _,
                count: _,
                username: $user,
            }
            | WsEvent::E2eeWelcome {
                id: _,
                group: _,
                epoch: _,
                device_id: _,
                username: $user,
            }
            | WsEvent::E2eeCommitRequest {
                group: _,
                epoch: _,
                after: _,
                refs: _,
                reason: _,
                deadline: _,
                device_id: _,
                username: $user,
            }
            | WsEvent::E2eeCreateRequest {
                space: _,
                group: _,
                audience: _,
                compliance: _,
                public: _,
                deadline: _,
                device_id: _,
                username: $user,
            }
            | WsEvent::E2eeApproval {
                device_id: _,
                username: $user,
            }
            | WsEvent::E2eeVerify {
                from: _,
                device: _,
                to_device: _,
                txn: _,
                payload: _,
                username: $user,
            }
            | WsEvent::RtcSignal {
                to: $user,
                from: _,
                channel_id: _,
                dm_id: _,
                payload: _,
            }
    };
}
pub(crate) use single_user_event;

pub fn route(ev: &WsEvent) -> Route<'_> {
    let to = Route::To;
    match ev {
        WsEvent::Remote { target, .. } => match target.strip_prefix("/member/") {
            Some(user) => to(vec![Target::User(user)]),
            None => to(vec![Target::Remote(target)]),
        },
        WsEvent::RoomContent {
            publication,
            channel: _,
            message: _,
        }
        | WsEvent::RoomUpdated { publication } => to(vec![Target::Room(publication)]),
        WsEvent::Message { at, .. }
        | WsEvent::MessageDeleted { at, .. }
        | WsEvent::MessagesDeleted { at, .. }
        | WsEvent::MediaRemoved { at, .. }
        | WsEvent::EmbedsResolved { at, .. }
        | WsEvent::EmbedsRemoved { at, .. }
        | WsEvent::ReactionAdded { at, .. }
        | WsEvent::ReactionRemoved { at, .. }
        | WsEvent::PollUpdated { at, .. }
        | WsEvent::MessagePinned { at, .. }
        | WsEvent::MessageUnpinned { at, .. }
        | WsEvent::VoiceEnded { at, .. }
        | WsEvent::Typing { at, .. }
        | WsEvent::E2eeAnnotation { at, .. }
        | WsEvent::E2eeAnnotationRemoved { at, .. } => to(scoped(&at.server, &at.dm_users)),
        WsEvent::MessageUpdated {
            server: Some(server),
            channel_id: _,
            update: _,
            dm_users: _,
        } => to(vec![Target::Server(server)]),
        WsEvent::MessageUpdated {
            server: None,
            channel_id: _,
            update: _,
            dm_users,
        }
        | WsEvent::DmCreated { dm_id: _, dm_users }
        | WsEvent::DmUpdated {
            dm_id: _,
            dm_users,
            seal: _,
        }
        | WsEvent::CallState {
            dm_id: _,
            dm_users,
            state: _,
            from: _,
            kind: _,
            video: _,
            call_id: _,
            answered_at: _,
            peers: _,
            relays: _,
        } => to(users(dm_users)),
        WsEvent::FollowsChanged {
            server,
            channel_id: _,
            counts: _,
        }
        | WsEvent::FollowersChanged {
            server,
            channel_id: _,
            count: _,
        }
        | WsEvent::MessagePublished {
            server,
            channel_id: _,
            id: _,
            published_at: _,
            created_at: _,
        }
        | WsEvent::MessageUnpublished {
            server,
            channel_id: _,
            id: _,
            created_at: _,
        } => to(vec![Target::Server(server)]),
        WsEvent::ChannelCreated { server, channel: _ }
        | WsEvent::ChannelRenamed { server, channel: _ }
        | WsEvent::ChannelUpdated { server, channel: _ }
        | WsEvent::ChannelDeleted {
            server,
            channel_id: _,
            rules: _,
        }
        | WsEvent::RolesChanged { server }
        | WsEvent::RoleUpdated { server, role: _ }
        | WsEvent::RolesReordered {
            server,
            order: _,
            display: _,
            version: _,
        }
        | WsEvent::UploadExpiryChanged { server }
        | WsEvent::OnboardingChanged { server, version: _ }
        | WsEvent::ChannelPermsChanged {
            server,
            channel_id: _,
        }
        | WsEvent::ChannelsPermsChanged {
            server,
            channel_ids: _,
        }
        | WsEvent::LayoutChanged {
            server,
            layout: _,
            created: _,
            deleted: _,
            before: _,
            after: _,
        }
        | WsEvent::VoiceState {
            server,
            channel_id: _,
            users: _,
            audio: _,
        }
        | WsEvent::VoiceMuted {
            server,
            channel_id: _,
            username: _,
            muted: _,
            staff: _,
        }
        | WsEvent::VoiceAudio {
            server,
            channel_id: _,
            username: _,
            muted: _,
            deafened: _,
            camera: _,
            screen: _,
        } => to(vec![Target::Server(server)]),
        WsEvent::Inbox { username, .. } => to(vec![Target::User(username)]),
        WsEvent::RoomEvent { server, .. }
        | WsEvent::VoiceStage {
            server,
            channel_id: _,
            stage: _,
        } => to(vec![Target::Server(server)]),
        WsEvent::MemberTimeout {
            server,
            username,
            until: _,
            remaining: _,
            reason: _,
        } => to(vec![Target::Server(server), Target::User(username)]),
        WsEvent::MemberProfile {
            server,
            username,
            profile: _,
            bio: _,
            view_only,
        } => to(vec![
            match view_only {
                true => Target::View(server),
                false => Target::Server(server),
            },
            Target::User(username),
        ]),
        WsEvent::ReportsChanged {
            server: Some(server),
            about: _,
            channel: _,
        } => to(vec![Target::Server(server)]),
        WsEvent::PendingCount { server, count: _ } => to(vec![Target::Server(server)]),
        WsEvent::AutomationsChanged { server, version: _ }
        | WsEvent::CommandsChanged { server, version: _ } => to(vec![Target::Server(server)]),
        WsEvent::ReportsChanged {
            server: None,
            about: _,
            channel: _,
        } => to(vec![Target::Admins]),
        WsEvent::MemberJoined { server, member } => to(vec![
            Target::Server(server),
            Target::User(&member.user.username),
        ]),
        WsEvent::MemberLeft { server, username }
        | WsEvent::MemberKicked {
            server,
            username,
            banned: _,
        }
        | WsEvent::AdminChanged {
            server,
            username,
            is_admin: _,
            perms: _,
        }
        | WsEvent::MemberRolesChanged {
            server,
            username,
            role_ids: _,
        } => to(vec![Target::Server(server), Target::User(username)]),
        WsEvent::MembersPurged { server, usernames } => {
            let mut targets = vec![Target::Server(server)];
            targets.extend(users(usernames));
            to(targets)
        }
        WsEvent::PresenceChanged {
            server,
            username: _,
            online: _,
            online_count: _,
        } => to(vec![Target::View(server)]),
        WsEvent::PresenceSnapshot {
            server: _,
            online: _,
            online_count: _,
        } => to(Vec::new()),
        single_user_event!(user) | WsEvent::TokensRevoked { username: user } => {
            to(vec![Target::User(user)])
        }
        WsEvent::E2eeCall {
            scope: _,
            from: _,
            device: _,
            payload: _,
            to: list,
        } => to(users(list)),
        WsEvent::E2eeDevice {
            username,
            device_id: _,
            state: _,
            peers,
        }
        | WsEvent::E2eeIdentity {
            username,
            identity_seq: _,
            peers,
        } => {
            let mut targets = vec![Target::User(username)];
            targets.extend(users(peers));
            to(targets)
        }
        WsEvent::E2eeHandshake {
            group: _,
            id: _,
            epoch: _,
            kind: _,
            bytes: _,
            data: _,
            users: list,
        } => to(users(list)),
        WsEvent::RoomVoice {
            to: user,
            publication: _,
            channel: _,
            users: _,
            hushed: _,
            ended: _,
        }
        | WsEvent::RoomRtc {
            to: user,
            from: _,
            publication: _,
            channel: _,
            payload: _,
        } => to(vec![Target::User(user)]),
        WsEvent::ServerCreated { server } => {
            let mut targets = vec![Target::Admins, Target::Server(&server.name)];
            targets.extend(server.creator.as_deref().map(Target::User));
            to(targets)
        }
        WsEvent::ServerRenamed { old_name, server } => to(vec![
            Target::Admins,
            Target::Server(old_name),
            Target::Server(&server.name),
        ]),
        WsEvent::ServerUpdated { server } => to(vec![Target::Admins, Target::Server(&server.name)]),
        WsEvent::ServerDeleted { name } => to(vec![Target::Admins, Target::Server(name)]),
        WsEvent::P2pAvailability {
            hoster,
            peer_id: _,
            ids: _,
            online: _,
            scope_servers,
            scope_users,
        } => {
            let mut targets = vec![Target::User(hoster)];
            targets.extend(scope_servers.iter().map(|s| Target::Server(s)));
            targets.extend(users(scope_users));
            to(targets)
        }
        WsEvent::UserRegistered { user: _ } => to(vec![Target::Admins]),
        WsEvent::UserUpdated { user, scope } => {
            let crate::ws::UserScope {
                servers,
                views,
                users: partners,
            } = scope;
            let mut targets = vec![Target::User(&user.username)];
            targets.extend(servers.iter().map(|s| Target::Server(s)));
            targets.extend(views.iter().map(|s| Target::View(s)));
            targets.extend(users(partners));
            to(targets)
        }
        WsEvent::PolicyChanged {
            scope: rchat_wire::event::PolicyScope::Account,
            username,
            ..
        } => to(username.iter().map(|name| Target::User(name)).collect()),
        // A socket checks its own profile before accepting a shared invalidation.
        WsEvent::PolicyChanged { .. } => Route::Everyone,
        WsEvent::SiteAdminChanged { username, .. } => {
            let mut targets = vec![Target::Admins];
            targets.extend(username.iter().map(|name| Target::User(name)));
            to(targets)
        }
        WsEvent::MembersChanged { server, .. } => to(vec![Target::View(server)]),
        WsEvent::SettingsChanged { settings: _ } | WsEvent::BrandChanged { brand: _ } => {
            Route::Everyone
        }
        WsEvent::Error {
            request: _,
            message: _,
            reason: _,
        }
        | WsEvent::P2pHosted {
            live: _,
            checked: _,
            key: _,
            peer_id: _,
            now: _,
        }
        | WsEvent::P2pPeer {
            message_id: _,
            peer_id: _,
            token: _,
            expires_at: _,
            error: _,
            relays: _,
        }
        | WsEvent::UserShown {
            username: _,
            online: _,
        }
        | WsEvent::GuestName { name: _ }
        | WsEvent::Resync => to(Vec::new()),
    }
}

fn grants(ev: &WsEvent) -> Vec<(Target<'_>, Topic)> {
    match ev {
        WsEvent::MemberJoined { server, member } => vec![(
            Target::User(&member.user.username),
            Topic::Server(server.clone()),
        )],
        WsEvent::ServerCreated { server } => server
            .creator
            .as_deref()
            .map(|c| (Target::User(c), Topic::Server(server.name.clone())))
            .into_iter()
            .collect(),
        WsEvent::ServerRenamed { old_name, server } if *old_name != server.name => vec![
            (Target::Server(old_name), Topic::Server(server.name.clone())),
            (Target::View(old_name), Topic::View(server.name.clone())),
        ],
        _ => Vec::new(),
    }
}

struct Reg {
    tx: mpsc::Sender<Arc<Fanned>>,
    group_socket: bool,
    lagged: Arc<AtomicBool>,
    evicted: Arc<AtomicBool>,
    topics: HashMap<Topic, u64>,
}

impl Reg {
    fn push(&self, ev: &Arc<Fanned>) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(ev.clone()) {
            self.lagged.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
struct Index {
    conns: HashMap<u64, Reg>,
    wild: HashSet<u64>,
    admins: HashSet<u64>,
    users: HashMap<String, HashSet<u64>>,
    servers: HashMap<String, HashSet<u64>>,
    views: HashMap<String, HashSet<u64>>,
    rooms: HashMap<String, HashSet<u64>>,
    remote: HashMap<String, HashSet<u64>>,
}

impl Index {
    fn bucket<'a, 'b>(
        &'a mut self,
        topic: &'b Topic,
    ) -> Option<(&'a mut HashMap<String, HashSet<u64>>, &'b str)> {
        match topic {
            Topic::All | Topic::Admin => None,
            Topic::User(u) => Some((&mut self.users, u)),
            Topic::Server(s) => Some((&mut self.servers, s)),
            Topic::View(s) => Some((&mut self.views, s)),
            Topic::Remote(s) => Some((&mut self.remote, s)),
            Topic::Room(s) => Some((&mut self.rooms, s)),
        }
    }

    fn link(&mut self, conn: u64, topic: &Topic) {
        if *topic == Topic::All {
            self.wild.insert(conn);
            return;
        }
        match self.bucket(topic) {
            None => {
                self.admins.insert(conn);
            }
            Some((map, key)) => {
                let key = key.to_string();
                map.entry(key).or_default().insert(conn);
            }
        }
    }

    fn unlink(&mut self, conn: u64, topic: &Topic) {
        if *topic == Topic::All {
            self.wild.remove(&conn);
            return;
        }
        match self.bucket(topic) {
            None => {
                self.admins.remove(&conn);
            }
            Some((map, key)) => {
                if let Some(set) = map.get_mut(key) {
                    set.remove(&conn);
                    if set.is_empty() {
                        map.remove(key);
                    }
                }
            }
        }
    }

    fn add(&mut self, conn: u64, topic: Topic, at: u64) {
        let Some(reg) = self.conns.get_mut(&conn) else {
            return;
        };
        // Membership grants for group sockets are installed explicitly after
        // their placement and access checks, with a dispatcher position.
        if reg.group_socket && at != 0 {
            return;
        }
        if let Some(seen) = reg.topics.get_mut(&topic) {
            *seen = (*seen).max(at);
            return;
        }
        reg.topics.insert(topic.clone(), at);
        self.link(conn, &topic);
    }

    fn members(&self, target: Target) -> Option<&HashSet<u64>> {
        match target {
            Target::Admins => Some(&self.admins),
            Target::User(u) => self.users.get(u),
            Target::Server(s) => self.servers.get(s),
            Target::View(s) => self.views.get(s),
            Target::Remote(s) => self.remote.get(s),
            Target::Room(s) => self.rooms.get(s),
        }
    }

    fn push(&self, conn: u64, ev: &Arc<Fanned>) {
        if let Some(reg) = self.conns.get(&conn) {
            reg.push(ev);
        }
    }
}

pub struct Router {
    index: RwLock<Index>,
    seq: AtomicU64,
    inbox: AtomicUsize,
}

impl Default for Router {
    fn default() -> Router {
        Router {
            index: RwLock::default(),
            seq: AtomicU64::new(0),
            inbox: AtomicUsize::new(INBOX),
        }
    }
}

pub struct Inbox {
    pub rx: mpsc::Receiver<Arc<Fanned>>,
    pub lagged: Arc<AtomicBool>,
    evicted: Arc<AtomicBool>,
}

impl Inbox {
    /// Whether the inbox was closed because its user opened too many connections.
    pub fn evicted(&self) -> bool {
        self.evicted.load(Ordering::Relaxed)
    }

    pub fn lagged(&self) -> bool {
        self.lagged.swap(false, Ordering::Relaxed)
    }

    pub fn drain(&mut self) -> Option<u64> {
        let mut last = None;
        while let Ok(ev) = self.rx.try_recv() {
            last = Some(ev.seq);
        }
        self.lagged.store(false, Ordering::Relaxed);
        last
    }
}

impl Router {
    /// Events each new connection's inbox holds (`WS_INBOX_FRAMES`).
    pub fn set_inbox(&self, frames: usize) {
        self.inbox.store(frames.max(1), Ordering::Relaxed);
    }

    pub fn open(&self, conn: u64, topics: &HashSet<Topic>) -> Inbox {
        self.open_for(conn, topics, false)
    }

    pub(crate) fn open_for(&self, conn: u64, topics: &HashSet<Topic>, group_socket: bool) -> Inbox {
        let (tx, rx) = mpsc::channel(self.inbox.load(Ordering::Relaxed));
        let lagged = Arc::new(AtomicBool::new(false));
        let evicted = Arc::new(AtomicBool::new(false));
        let mut index = self.index.write().unwrap();
        index.conns.insert(
            conn,
            Reg {
                tx,
                group_socket,
                lagged: lagged.clone(),
                evicted: evicted.clone(),
                topics: HashMap::new(),
            },
        );
        for topic in topics {
            index.add(conn, topic.clone(), 0);
        }
        Inbox {
            rx,
            lagged,
            evicted,
        }
    }

    /// Closes `conn`'s inbox and marks it evicted, so the connection ends with that reason.
    pub fn evict(&self, conn: u64) {
        if let Some(reg) = self.index.read().unwrap().conns.get(&conn) {
            reg.evicted.store(true, Ordering::Relaxed);
        }
        self.close(conn);
    }

    pub fn close(&self, conn: u64) {
        let mut index = self.index.write().unwrap();
        if let Some(reg) = index.conns.remove(&conn) {
            for topic in reg.topics.keys() {
                index.unlink(conn, topic);
            }
        }
    }

    pub fn add(&self, conn: u64, topics: &[Topic]) {
        let mut index = self.index.write().unwrap();
        for topic in topics {
            index.add(conn, topic.clone(), 0);
        }
    }

    pub fn reconcile(&self, conn: u64, want: &HashSet<Topic>, through: u64) {
        let mut index = self.index.write().unwrap();
        let Some(reg) = index.conns.get(&conn) else {
            return;
        };
        let stale: Vec<Topic> = reg
            .topics
            .iter()
            .filter(|(t, at)| !want.contains(*t) && **at <= through)
            .map(|(t, _)| t.clone())
            .collect();
        let fresh: Vec<Topic> = want
            .iter()
            .filter(|t| !reg.topics.contains_key(*t))
            .cloned()
            .collect();
        for topic in stale {
            if let Some(reg) = index.conns.get_mut(&conn) {
                reg.topics.remove(&topic);
            }
            index.unlink(conn, &topic);
        }
        for topic in fresh {
            index.add(conn, topic, 0);
        }
    }

    pub fn topics(&self, conn: u64) -> HashSet<Topic> {
        self.index
            .read()
            .unwrap()
            .conns
            .get(&conn)
            .map(|reg| reg.topics.keys().cloned().collect())
            .unwrap_or_default()
    }

    pub fn connections(&self) -> usize {
        self.index.read().unwrap().conns.len()
    }

    /// A lost stateless stream affects only listeners to those servers. Wake
    /// them through their normal inbox-overflow path, behind earlier entries.
    pub(crate) fn lag_servers(&self, servers: &[String]) {
        let index = self.index.read().unwrap();
        let mut affected = index.wild.clone();
        for server in servers {
            if let Some(listeners) = index.servers.get(server) {
                affected.extend(listeners);
            }
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let wake = Arc::new(Fanned::new(WsEvent::Resync, seq));
        for id in affected {
            if let Some(reg) = index.conns.get(&id) {
                reg.lagged.store(true, Ordering::Relaxed);
                reg.push(&wake);
            }
        }
    }

    /// Whether any connection of this process listens for `user`'s own events.
    pub fn has_user(&self, user: &str) -> bool {
        self.index
            .read()
            .unwrap()
            .users
            .get(user)
            .is_some_and(|conns| !conns.is_empty())
    }

    /// Let a revoked local session recheck its token before the bus round trip.
    pub(crate) fn notify_local_user(&self, username: &str, event: &WsEvent) {
        let index = self.index.read().unwrap();
        if let Some(conns) = index.users.get(username) {
            let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
            let fanned = Arc::new(Fanned::new(event.clone(), seq));
            for conn in conns {
                index.push(*conn, &fanned);
            }
        }
    }

    /// Called under the hub's dispatch lock. An ordinary socket never sees
    /// this internal marker, even on a wildcard subscription.
    pub(crate) fn group_marker(&self, conn: u64, at: Id, added: Vec<String>) {
        let index = self.index.read().unwrap();
        if let Some(reg) = index.conns.get(&conn).filter(|r| r.group_socket) {
            let mut marker = Fanned::new(
                WsEvent::Resync,
                self.seq.fetch_add(1, Ordering::Relaxed) + 1,
            );
            marker.group_marker = Some(Box::new((at, added)));
            reg.push(&Arc::new(marker));
        }
    }

    pub fn deliver(&self, ev: WsEvent) {
        self.deliver_at(ev, None);
    }

    pub(crate) fn deliver_at(&self, ev: WsEvent, position: Option<Position>) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let added = grants(&ev);
        if !added.is_empty() {
            let mut index = self.index.write().unwrap();
            for (from, topic) in added {
                let conns: Vec<u64> = index
                    .members(from)
                    .map(|set| set.iter().copied().collect())
                    .unwrap_or_default();
                for conn in conns {
                    index.add(conn, topic.clone(), seq);
                }
            }
        }
        let mut fanned = Fanned::new(ev, seq);
        fanned.position = position;
        let fanned = Arc::new(fanned);
        let index = self.index.read().unwrap();
        match route(&fanned.ev) {
            Route::Everyone => {
                for reg in index.conns.values() {
                    reg.push(&fanned);
                }
            }
            Route::To(targets) => match targets.as_slice() {
                [one] => {
                    let set = index.members(*one);
                    if let Some(set) = set {
                        for conn in set {
                            index.push(*conn, &fanned);
                        }
                    }
                    for conn in &index.wild {
                        if !set.is_some_and(|set| set.contains(conn)) {
                            index.push(*conn, &fanned);
                        }
                    }
                }
                many => {
                    let mut seen = HashSet::new();
                    for conn in &index.wild {
                        if seen.insert(*conn) {
                            index.push(*conn, &fanned);
                        }
                    }
                    for target in many {
                        if let Some(set) = index.members(*target) {
                            for conn in set {
                                if seen.insert(*conn) {
                                    index.push(*conn, &fanned);
                                }
                            }
                        }
                    }
                }
            },
        }
    }
}

type ChannelSlot = Arc<OnceCell<Option<ChannelPolicy>>>;

pub struct Channels {
    slots: Mutex<HashMap<i64, ChannelSlot>>,
    kept: AtomicUsize,
}

impl Default for Channels {
    fn default() -> Channels {
        Channels {
            slots: Mutex::default(),
            kept: AtomicUsize::new(CHANNELS_KEPT),
        }
    }
}

impl Channels {
    /// Channel policies kept before they all start over (`WS_CHANNEL_SLOTS`).
    pub fn set_kept(&self, kept: usize) {
        self.kept.store(kept.max(1), Ordering::Relaxed);
    }

    pub fn slot(&self, channel_id: i64) -> ChannelSlot {
        let mut slots = self.slots.lock().unwrap();
        let kept = self.kept.load(Ordering::Relaxed);
        if slots.len() >= kept && !slots.contains_key(&channel_id) {
            slots.clear();
        }
        slots.entry(channel_id).or_default().clone()
    }

    fn forget_server(&self, name: &str) {
        self.slots
            .lock()
            .unwrap()
            .retain(|_, slot| match slot.get() {
                Some(Some(policy)) => policy.server != name,
                Some(None) => true,
                None => false,
            });
    }

    pub fn observe(&self, ev: &WsEvent) {
        match ev {
            WsEvent::ChannelCreated { server: _, channel }
            | WsEvent::ChannelRenamed { server: _, channel }
            | WsEvent::ChannelUpdated { server: _, channel } => {
                self.slots.lock().unwrap().remove(&channel.id);
            }
            WsEvent::ChannelDeleted {
                server: _,
                channel_id,
                rules: _,
            }
            | WsEvent::ChannelPermsChanged {
                server: _,
                channel_id,
            } => {
                self.slots.lock().unwrap().remove(channel_id);
            }
            WsEvent::ChannelsPermsChanged {
                server: _,
                channel_ids,
            } => {
                let mut slots = self.slots.lock().unwrap();
                for id in channel_ids {
                    slots.remove(id);
                }
            }
            WsEvent::ServerRenamed {
                old_name,
                server: _,
            } => self.forget_server(old_name),
            WsEvent::ServerUpdated { server } => self.forget_server(&server.name),
            WsEvent::ServerDeleted { name }
            | WsEvent::RolesChanged { server: name }
            | WsEvent::OnboardingChanged {
                server: name,
                version: _,
            } => self.forget_server(name),
            _ => {}
        }
    }

    pub fn clear(&self) {
        self.slots.lock().unwrap().clear();
    }

    pub fn len(&self) -> usize {
        self.slots.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_string()
    }

    fn topics(list: &[Topic]) -> HashSet<Topic> {
        list.iter().cloned().collect()
    }

    fn drain(inbox: &mut Inbox) -> Vec<u64> {
        std::iter::from_fn(|| inbox.rx.try_recv().ok())
            .map(|f| f.seq)
            .collect()
    }

    fn roles(server: &str) -> WsEvent {
        WsEvent::RolesChanged { server: s(server) }
    }

    #[test]
    fn events_reach_only_their_topics() {
        let router = Router::default();
        let mut club = router.open(1, &topics(&[Topic::Server(s("club"))]));
        let mut other = router.open(2, &topics(&[Topic::Server(s("other"))]));
        let mut both = router.open(
            3,
            &topics(&[Topic::Server(s("club")), Topic::User(s("carol"))]),
        );
        router.deliver(roles("club"));
        router.deliver(WsEvent::MemberKicked {
            server: s("club"),
            username: s("carol"),
            banned: false,
        });
        router.deliver(WsEvent::Banned {
            username: s("carol"),
        });
        assert_eq!(drain(&mut club), vec![1, 2]);
        assert_eq!(drain(&mut other), Vec::<u64>::new());
        assert_eq!(drain(&mut both), vec![1, 2, 3]);
        router.close(1);
        router.deliver(roles("club"));
        assert_eq!(drain(&mut both), vec![4]);
        assert_eq!(router.connections(), 2);
    }

    #[test]
    fn a_published_room_reaches_only_its_followers() {
        let router = Router::default();
        let mut follower = router.open(1, &topics(&[Topic::Room(s("pub1"))]));
        let mut other = router.open(2, &topics(&[Topic::Room(s("pub2"))]));
        let mut member = router.open(3, &topics(&[Topic::Server(s("pub1"))]));
        router.deliver(WsEvent::RoomContent {
            publication: s("pub1"),
            channel: s("c1"),
            message: None,
        });
        router.deliver(WsEvent::RoomUpdated {
            publication: s("pub1"),
        });
        assert_eq!(drain(&mut follower), vec![1, 2]);
        assert_eq!(drain(&mut other), Vec::<u64>::new());
        assert_eq!(drain(&mut member), Vec::<u64>::new());
    }

    #[test]
    fn server_looks_reach_the_server_or_only_its_viewers() {
        let router = Router::default();
        let mut member = router.open(1, &topics(&[Topic::Server(s("club"))]));
        let mut viewer = router.open(2, &topics(&[Topic::View(s("club"))]));
        let mut own = router.open(3, &topics(&[Topic::User(s("bob"))]));
        let look = |view_only: bool| WsEvent::MemberProfile {
            server: s("club"),
            username: s("bob"),
            profile: None,
            bio: false,
            view_only,
        };
        router.deliver(look(false));
        assert_eq!(drain(&mut member).len(), 1);
        assert_eq!(drain(&mut viewer).len(), 0);
        assert_eq!(drain(&mut own).len(), 1);
        router.deliver(look(true));
        assert_eq!(drain(&mut member).len(), 0);
        assert_eq!(drain(&mut viewer).len(), 1);
        assert_eq!(drain(&mut own).len(), 1);
    }

    #[test]
    fn joins_are_heard_before_the_connection_catches_up() {
        let router = Router::default();
        let mut alice = router.open(1, &topics(&[Topic::User(s("alice"))]));
        router.deliver(WsEvent::RolesChanged { server: s("club") });
        router.deliver(WsEvent::MemberJoined {
            server: s("club"),
            member: Box::new(crate::api::Member {
                user: crate::api::UserRef {
                    username: s("alice"),
                    display_name: s("alice"),
                    avatar_kind: crate::db::AvatarKind::Identicon,
                    avatar_color: None,
                    avatar_image: None,
                    reply_preference: None,
                },
                is_admin: false,
                is_creator: false,
                online: false,
                perms: 0,
                role_ids: Vec::new(),
                joined_via: None,
                invited_by: None,
                timeout: None,
                profile: None,
            }),
        });
        router.deliver(roles("club"));
        assert_eq!(drain(&mut alice), vec![2, 3]);
        let mine = topics(&[Topic::User(s("alice"))]);
        router.reconcile(1, &mine, 1);
        router.deliver(roles("club"));
        assert_eq!(drain(&mut alice), vec![4]);
        router.reconcile(1, &mine, 4);
        router.deliver(roles("club"));
        assert!(drain(&mut alice).is_empty());
    }

    #[test]
    fn renames_carry_listeners_along() {
        let router = Router::default();
        let mut viewer = router.open(1, &topics(&[Topic::View(s("a")), Topic::Server(s("a"))]));
        router.deliver(WsEvent::ServerRenamed {
            old_name: s("a"),
            server: crate::api::ServerSummaryLite {
                seal: Default::default(),
                name: s("b"),
                display_name: s("b"),
                creator: None,
                has_password: false,
                banner_color: None,
                name_color: None,
                public_read: None,
                guest_voice: false,
                guest_chat: false,
                members_visible: true,
                hide_members: false,
                join_mode: Default::default(),
                listed: true,
                profiles_mode: Default::default(),
                description: None,
                icon_kind: Default::default(),
                icon_image: None,
                joins_paused: None,
                mod_totp: false,
                features: Vec::new(),
            },
        });
        router.deliver(WsEvent::PresenceChanged {
            server: s("b"),
            username: s("x"),
            online: true,
            online_count: 1,
        });
        router.deliver(roles("b"));
        assert_eq!(drain(&mut viewer), vec![1, 2, 3]);
    }

    #[test]
    fn updates_reach_the_server_and_admins_only() {
        let router = Router::default();
        let mut member = router.open(1, &topics(&[Topic::Server(s("a"))]));
        let mut admin = router.open(2, &topics(&[Topic::Admin]));
        let mut other = router.open(3, &topics(&[Topic::Server(s("b"))]));
        let channel = crate::api::Channel {
            id: 9,
            name: s("general"),
            kind: crate::db::ChannelKind::Text,
            slowmode_seconds: 5,
            disappear_seconds: None,
            user_limit: 0,
            member_posts: true,
            announcement: false,
            auto_publish: false,
            follows_max: None,
            follows: None,
            followers: None,
            sensitive: false,
            text_only: false,
            restrict_view: false,
            restrict_send: false,
            topic: None,
            category_id: None,
            position: 0,
            features: Vec::new(),
            perm_sync: false,
            my_perms: None,
        };
        router.deliver(WsEvent::ServerUpdated {
            server: crate::api::ServerSummaryLite {
                seal: Default::default(),
                name: s("a"),
                display_name: s("a"),
                creator: None,
                has_password: true,
                banner_color: None,
                name_color: None,
                public_read: None,
                guest_voice: false,
                guest_chat: false,
                members_visible: true,
                hide_members: false,
                join_mode: Default::default(),
                listed: true,
                profiles_mode: Default::default(),
                description: None,
                icon_kind: Default::default(),
                icon_image: None,
                joins_paused: None,
                mod_totp: false,
                features: Vec::new(),
            },
        });
        router.deliver(WsEvent::ChannelUpdated {
            server: s("a"),
            channel,
        });
        assert_eq!(drain(&mut member), vec![1, 2]);
        assert_eq!(drain(&mut admin), vec![1]);
        assert!(drain(&mut other).is_empty());
    }

    #[test]
    fn wildcard_listeners_hear_everything_once() {
        let router = Router::default();
        let mut early = router.open(1, &topics(&[Topic::All]));
        let mut admin = router.open(2, &topics(&[Topic::Admin]));
        router.deliver(roles("club"));
        router.deliver(WsEvent::UserRegistered {
            user: crate::api::UserRef {
                username: s("new"),
                display_name: s("new"),
                avatar_kind: crate::db::AvatarKind::Identicon,
                avatar_color: None,
                avatar_image: None,
                reply_preference: None,
            },
        });
        assert_eq!(drain(&mut early), vec![1, 2]);
        assert_eq!(drain(&mut admin), vec![2]);
        router.reconcile(1, &HashSet::new(), 0);
        router.deliver(roles("club"));
        assert!(drain(&mut early).is_empty());
    }

    #[test]
    fn overflow_marks_the_connection_lagged() {
        let router = Router::default();
        let mut inbox = router.open(1, &topics(&[Topic::Server(s("club"))]));
        for _ in 0..INBOX + 5 {
            router.deliver(roles("club"));
        }
        assert!(inbox.lagged());
        assert!(!inbox.lagged());
        assert_eq!(drain(&mut inbox).len(), INBOX);
    }

    #[test]
    fn serialized_once_and_purges_hide_the_list() {
        let fanned = Fanned::new(
            WsEvent::MembersPurged {
                server: s("club"),
                usernames: crate::bounded::Bounded::cut(vec![s("bob")]),
            },
            1,
        );
        let first = fanned.frame().unwrap();
        assert_eq!(
            first.as_str(),
            r#"{"type":"roles_changed","server":"club"}"#
        );
        assert_eq!(fanned.frame().unwrap().as_str(), first.as_str());
        assert_eq!(
            serde_json::to_string(&fanned.ev).unwrap(),
            r#"{"type":"members_purged","server":"club"}"#
        );
        assert!(
            crate::ws::to_bus_json(&fanned.ev)
                .unwrap()
                .contains(r#""usernames":["bob"]"#)
        );
    }

    #[tokio::test]
    async fn channel_cache_forgets_on_changes() {
        let channels = Channels::default();
        let fill = |cid: i64, owner: &str, open: bool| {
            let slot = channels.slot(cid);
            slot.set(Some(ChannelPolicy {
                server: s(owner),
                public_view: open,
                limits_history: false,
            }))
            .unwrap();
        };
        fill(1, "a", true);
        fill(2, "a", true);
        fill(3, "b", false);
        channels.observe(&WsEvent::ChannelPermsChanged {
            server: s("a"),
            channel_id: 1,
        });
        assert!(channels.slot(1).get().is_none());
        fill(1, "a", true);
        channels.observe(&WsEvent::ChannelsPermsChanged {
            server: s("a"),
            channel_ids: vec![1, 9],
        });
        assert!(channels.slot(1).get().is_none());
        assert!(
            channels.slot(2).get().is_some(),
            "channels not listed keep theirs"
        );
        channels.observe(&WsEvent::ServerDeleted { name: s("a") });
        assert!(channels.slot(2).get().is_none());
        let kept = Some(ChannelPolicy {
            server: s("b"),
            public_view: false,
            limits_history: false,
        });
        assert_eq!(channels.slot(3).get(), Some(&kept));
        fill(4, "c", true);
        channels.observe(&roles("c"));
        assert!(
            channels.slot(4).get().is_none(),
            "what everyone holds changed"
        );
        assert_eq!(channels.slot(3).get(), Some(&kept));
        channels.clear();
        assert!(channels.slot(3).get().is_none());
    }
}
