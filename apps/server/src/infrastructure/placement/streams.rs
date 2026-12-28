//! One atomic XREAD. A short main result is the ordering barrier for the
//! stateless entries in that reply. Redis ids from different keys never compare.
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Duration;

use rchat_fed::pb::api::MAX_BYTES;
use redis::RedisResult;
use redis::aio::ConnectionManager;
use redis::streams::{StreamId, StreamRangeReply, StreamReadReply};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::{Runtime, View};
use crate::api::ApiError;
use crate::bus::{decode_payload, encode_payload};
use crate::hub::{Envelope, Hub, Op, Outcome};
use crate::state::AppState;
use crate::ws::WsEvent;

const COUNT: usize = 512;
const RETIRE_SECONDS: i64 = 60;

#[derive(Serialize, Deserialize)]
struct GroupEnvelope<T> {
    origin: u32,
    gseq: u64,
    event: T,
}

pub(crate) fn encode(env: &Envelope, protobuf: bool) -> serde_json::Result<Vec<u8>> {
    if let Op::GroupBroadcast { event, .. } = &env.op {
        encode_payload(
            &GroupEnvelope {
                origin: env.origin,
                gseq: env.seq,
                event,
            },
            protobuf,
            MAX_BYTES,
        )
    } else {
        encode_payload(env, protobuf, MAX_BYTES)
    }
}

/// This is deliberately narrower than WsEvent::at(). Voice, encryption,
/// access changes and every other stateful operation stay on the main stream.
pub(crate) fn server(event: &WsEvent) -> Option<&str> {
    match event {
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
        | WsEvent::Typing { at, .. } => at.server.as_deref(),
        WsEvent::MessageUpdated { server, .. } => server.as_deref(),
        // These can invalidate or extend a connection's access. They must go
        // through the same ordered main stream on every copy.
        WsEvent::MemberJoined { .. }
        | WsEvent::MemberLeft { .. }
        | WsEvent::MemberKicked { .. }
        | WsEvent::MembersPurged { .. }
        | WsEvent::MemberGate { .. }
        | WsEvent::ServerBanned { .. }
        | WsEvent::ServerCreated { .. }
        | WsEvent::AdminChanged { .. }
        | WsEvent::RolesChanged { .. }
        | WsEvent::MemberRolesChanged { .. }
        | WsEvent::OnboardingChanged { .. }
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
        | WsEvent::GrantsChanged { .. }
        | WsEvent::SessionsChanged { .. }
        | WsEvent::TwoFactorChanged { .. }
        | WsEvent::PrivacyChanged { .. }
        // Remaining main-only events. Keep this exhaustive so a new wire
        // variant always gets a conscious routing decision.
        | WsEvent::Remote { .. }
        | WsEvent::E2eeAnnotation { .. }
        | WsEvent::E2eeAnnotationRemoved { .. }
        | WsEvent::FollowsChanged { .. }
        | WsEvent::FollowersChanged { .. }
        | WsEvent::MessagePublished { .. }
        | WsEvent::MessageUnpublished { .. }
        | WsEvent::ChannelCreated { .. }
        | WsEvent::ChannelRenamed { .. }
        | WsEvent::ChannelUpdated { .. }
        | WsEvent::MembersChanged { .. }
        | WsEvent::RoleUpdated { .. }
        | WsEvent::RolesReordered { .. }
        | WsEvent::UploadExpiryChanged { .. }
        | WsEvent::LayoutChanged { .. }
        | WsEvent::UserUpdated { .. }
        | WsEvent::UserRegistered { .. }
        | WsEvent::PresenceChanged { .. }
        | WsEvent::PresenceMode { .. }
        | WsEvent::PresenceChoice { .. }
        | WsEvent::PresenceSnapshot { .. }
        | WsEvent::ReadUpdated { .. }
        | WsEvent::ReadMarkedUnread { .. }
        | WsEvent::Ping { .. }
        | WsEvent::PingCount { .. }
        | WsEvent::VoiceState { .. }
        | WsEvent::VoiceMuted { .. }
        | WsEvent::VoiceAudio { .. }
        | WsEvent::RoomEvent { .. }
        | WsEvent::Inbox { .. }
        | WsEvent::VoiceStage { .. }
        | WsEvent::MemberTimeout { .. }
        | WsEvent::MemberProfile { .. }
        | WsEvent::PendingCount { .. }
        | WsEvent::CommandsChanged { .. }
        | WsEvent::AutomationsChanged { .. }
        | WsEvent::ReportsChanged { .. }
        | WsEvent::CallState { .. }
        | WsEvent::P2pAvailability { .. }
        | WsEvent::RtcSignal { .. }
        | WsEvent::VoiceEnded { .. }
        | WsEvent::Error { .. }
        | WsEvent::GuestName { .. }
        | WsEvent::DmCreated { .. }
        | WsEvent::DmUpdated { .. }
        | WsEvent::DmClosed { .. }
        | WsEvent::DmReopened { .. }
        | WsEvent::GroupPingsSeen { .. }
        | WsEvent::UserBlocked { .. }
        | WsEvent::UserUnblocked { .. }
        | WsEvent::PollVoted { .. }
        | WsEvent::P2pHookQueued { .. }
        | WsEvent::RoomContent { .. }
        | WsEvent::RoomUpdated { .. }
        | WsEvent::RoomVoice { .. }
        | WsEvent::RoomRtc { .. }
        | WsEvent::BulkDeleteProgress { .. }
        | WsEvent::Notice { .. }
        | WsEvent::SecurityNotice { .. }
        | WsEvent::ScheduledUpdated { .. }
        | WsEvent::ScheduledRemoved { .. }
        | WsEvent::StaffViewOpened { .. }
        | WsEvent::SealJobProgress { .. }
        | WsEvent::FriendRequestAdded { .. }
        | WsEvent::FriendRequestRemoved { .. }
        | WsEvent::FriendAdded { .. }
        | WsEvent::FriendRemoved { .. }
        | WsEvent::FriendPresence { .. }
        | WsEvent::ApplicationChanged { .. }
        | WsEvent::UserShown { .. }
        | WsEvent::BrandChanged { .. }
        | WsEvent::E2eeDevice { .. }
        | WsEvent::E2eeIdentity { .. }
        | WsEvent::E2eeHandshake { .. }
        | WsEvent::E2eeWelcome { .. }
        | WsEvent::E2eeCommitRequest { .. }
        | WsEvent::E2eeCreateRequest { .. }
        | WsEvent::E2eeApproval { .. }
        | WsEvent::E2eeVerify { .. }
        | WsEvent::E2eeCall { .. }
        | WsEvent::E2eeKeypackagesLow { .. }
        | WsEvent::P2pHosted { .. }
        | WsEvent::P2pPeer { .. }
        | WsEvent::Resync => None,
    }
}

#[derive(Default)]
struct Cursor {
    last: String,
    retired: Option<i64>,
    seen: HashMap<u32, u64>,
    sequence: u64,
    waiting: BTreeMap<u64, oneshot::Sender<Outcome>>,
}

#[derive(Default)]
struct Readers {
    cursors: BTreeMap<String, Cursor>,
    // Another copy can still remember our gseq after we stop following a
    // stream. Keep one high-water mark instead of a tombstone per old key.
    retired_high: u64,
}

#[derive(Default)]
pub(crate) struct Streams(Mutex<Readers>);

impl Streams {
    pub(crate) fn position(&self, key: &str) -> Option<super::sockets::Id> {
        let streams = self.0.lock().unwrap();
        let cursor = streams.cursors.get(key)?;
        super::sockets::Id::parse(&cursor.last)
    }
    /// A hub can read a move before its asynchronous database refresh. Start
    /// newly needed keys immediately and never move an existing reader forward.
    pub(super) fn follow_from(&self, key: &str, id: &str) {
        let mut streams = self.0.lock().unwrap();
        let cursor = streams.cursors.entry(key.to_owned()).or_default();
        cursor.retired = None;
        if cursor.last.is_empty() {
            cursor.last = id.to_owned();
        }
    }

    pub(crate) fn next(&self, key: &str, waiter: Option<oneshot::Sender<Outcome>>) -> u64 {
        let mut streams = self.0.lock().unwrap();
        let Readers {
            cursors,
            retired_high,
        } = &mut *streams;
        let c = cursors.entry(key.to_owned()).or_default();
        if c.sequence == 0 {
            c.sequence = *retired_high;
        }
        c.sequence += 1;
        if let Some(tx) = waiter {
            c.waiting.retain(|_, reply| !reply.is_closed());
            c.waiting.insert(c.sequence, tx);
        }
        c.sequence
    }

    pub(crate) fn confirm(&self, key: &str, seq: u64, result: Outcome) {
        if let Some(tx) = self
            .0
            .lock()
            .unwrap()
            .cursors
            .get_mut(key)
            .and_then(|c| c.waiting.remove(&seq))
        {
            let _ = tx.send(result);
        }
    }

    pub(super) fn followed(&self) -> Vec<String> {
        self.0.lock().unwrap().cursors.keys().cloned().collect()
    }

    pub(super) async fn prime(
        &self,
        view: &View,
        conn: &ConnectionManager,
        prefix: &str,
    ) -> RedisResult<()> {
        for group in view.catalog.groups.values().filter(|g| g.own()) {
            let last = newest(conn.clone(), prefix, &group.key).await?;
            self.0.lock().unwrap().cursors.insert(
                group.key.clone(),
                Cursor {
                    last,
                    ..Default::default()
                },
            );
        }
        Ok(())
    }

    /// Keep both streams through a move and keep reading on local pool/gate
    /// fallback. A handover changes only delivery on an individual socket.
    fn positions(&self, view: &View, now: i64) -> Vec<(String, String)> {
        let mut streams = self.0.lock().unwrap();
        let Readers {
            cursors,
            retired_high,
        } = &mut *streams;
        for group in view.catalog.groups.values().filter(|g| g.own()) {
            let c = cursors.entry(group.key.clone()).or_default();
            if c.last.is_empty() {
                c.last.clone_from(&group.stream_start);
            }
            c.retired = None;
        }
        cursors.retain(|key, cursor| {
            if view
                .catalog
                .groups
                .get(key)
                .is_some_and(super::PlacementGroup::own)
            {
                return true;
            }
            if now - *cursor.retired.get_or_insert(now) < RETIRE_SECONDS {
                return true;
            }
            *retired_high = (*retired_high).max(cursor.sequence);
            for tx in std::mem::take(&mut cursor.waiting).into_values() {
                let _ = tx.send(Outcome::Lost);
            }
            false
        });
        cursors
            .iter()
            .filter(|(_, c)| !c.last.is_empty())
            .map(|(k, c)| (k.clone(), c.last.clone()))
            .collect()
    }

    pub(crate) fn gap(&self, key: &str, newest: String) {
        if let Some(c) = self.0.lock().unwrap().cursors.get_mut(key) {
            c.last = newest;
            for tx in std::mem::take(&mut c.waiting).into_values() {
                let _ = tx.send(Outcome::Lost);
            }
        }
    }

    pub(crate) fn advance(&self, key: &str, id: String) {
        if let Some(c) = self.0.lock().unwrap().cursors.get_mut(key) {
            c.last = id;
        }
    }

    #[cfg(test)]
    pub(crate) fn deliver(&self, hub: &Hub, key: &str, bytes: &[u8]) -> Result<(), String> {
        self.deliver_at(hub, key, "1-0", bytes)
    }

    pub(crate) fn deliver_at(
        &self,
        hub: &Hub,
        key: &str,
        id: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        let env: GroupEnvelope<WsEvent> = decode_payload(bytes, MAX_BYTES)?;
        if server(&env.event).is_none() {
            return Err("event outside the group stream allow-list".into());
        }
        {
            let mut streams = self.0.lock().unwrap();
            let Some(c) = streams.cursors.get_mut(key) else {
                return Ok(());
            };
            let high = c.seen.entry(env.origin).or_default();
            if env.gseq <= *high {
                return Ok(());
            }
            *high = env.gseq;
        }
        hub.deliver_group(key, id, env.event);
        if env.origin == hub.instance() {
            self.confirm(key, env.gseq, Outcome::Done);
        }
        Ok(())
    }
}

impl Runtime {
    pub(crate) fn publish_to(&self, event: &WsEvent) -> Option<(String, u64)> {
        let name = server(event)?;
        let view = self.view.read().unwrap();
        let group = view.catalog.servers.get(name)?;
        view.pools
            .get(group)?
            .own
            .then_some((group.clone(), view.config.as_ref()?.group_maxlen))
    }

    pub(crate) fn coalesce(&self) -> Duration {
        Duration::from_millis(
            self.view
                .read()
                .unwrap()
                .config
                .as_ref()
                .map_or(0, |c| c.coalesce_ms),
        )
    }
}

async fn newest(mut conn: ConnectionManager, prefix: &str, key: &str) -> RedisResult<String> {
    let reply: StreamRangeReply = redis::cmd("XREVRANGE")
        .arg(format!("{prefix}:hub:g:{key}"))
        .arg("+")
        .arg("-")
        .arg("COUNT")
        .arg(1)
        .query_async(&mut conn)
        .await?;
    Ok(reply
        .ids
        .into_iter()
        .next()
        .map_or_else(|| "0-0".into(), |entry| entry.id))
}

pub(super) async fn position(state: &AppState, key: &str) -> Result<String, ApiError> {
    let Some(bus) = &state.bus else {
        return Ok("0-0".to_owned());
    };
    let (conn, prefix) = bus.placement_connection();
    newest(conn.clone(), prefix, key)
        .await
        .map_err(ApiError::internal)
}

pub(crate) struct Batch {
    pub(crate) main: Vec<StreamId>,
    pub(crate) anchor: bool,
    pub(crate) groups: Vec<(String, Vec<StreamId>)>,
    pub(crate) gaps: Vec<(String, String)>,
    pub(crate) drain: bool,
}

pub(crate) async fn read(
    conn: &mut ConnectionManager,
    hub: &Hub,
    main: &str,
    last: &str,
    block_ms: u64,
    drain: bool,
) -> RedisResult<Batch> {
    let runtime = hub.placement();
    let positions = if drain {
        Vec::new()
    } else {
        runtime
            .streams
            .positions(&runtime.view.read().unwrap(), crate::db::now())
    };
    let mut keys = vec![main.to_owned()];
    let mut ids = vec![last];
    for (group, id) in &positions {
        keys.push(format!("{main}:g:{group}"));
        ids.push(id);
    }
    let mut pipe = redis::pipe();
    pipe.cmd("XREAD").arg("COUNT").arg(COUNT);
    if !drain {
        pipe.arg("BLOCK").arg(block_ms);
    }
    pipe.arg("STREAMS").arg(&keys).arg(&ids);
    for (key, id) in keys.iter().zip(&ids) {
        pipe.cmd("XRANGE")
            .arg(key)
            .arg(*id)
            .arg(*id)
            .arg("COUNT")
            .arg(1);
    }
    let values: Vec<redis::Value> = pipe.query_async(conn).await?;
    let mut values = values.into_iter();
    let read: Option<StreamReadReply> =
        redis::from_redis_value(values.next().unwrap_or(redis::Value::Nil))?;
    let mut anchors = Vec::with_capacity(keys.len());
    for value in values {
        let range: StreamRangeReply = redis::from_redis_value(value)?;
        anchors.push(!range.ids.is_empty());
    }
    let mut batch = partition(read, &keys, positions, &anchors);
    // A trim asks the affected sockets to catch up from storage. Start at the
    // observed tail rather than replaying old edits to newly joined members.
    for (group, last) in &mut batch.gaps {
        let tail: StreamRangeReply = redis::cmd("XREVRANGE")
            .arg(format!("{main}:g:{group}"))
            .arg("+")
            .arg("-")
            .arg("COUNT")
            .arg(1)
            .query_async(conn)
            .await?;
        *last = tail
            .ids
            .into_iter()
            .next()
            .map_or_else(|| "0-0".into(), |entry| entry.id);
    }
    Ok(batch)
}

fn partition(
    read: Option<StreamReadReply>,
    keys: &[String],
    positions: Vec<(String, String)>,
    anchors: &[bool],
) -> Batch {
    let mut batch = Batch {
        main: Vec::new(),
        anchor: anchors.first() == Some(&true),
        groups: Vec::new(),
        gaps: Vec::new(),
        drain: false,
    };
    let mut by_key: HashMap<_, _> = read
        .into_iter()
        .flat_map(|r| r.keys)
        .map(|s| (s.key, s.ids))
        .collect();
    batch.main = by_key.remove(&keys[0]).unwrap_or_default();
    batch.drain = batch.main.len() == COUNT;
    if !batch.drain {
        for (n, (group, last)) in positions.into_iter().enumerate() {
            if last != "0-0" && anchors.get(n + 1) != Some(&true) {
                batch.gaps.push((group, last));
            } else if let Some(entries) = by_key.remove(&keys[n + 1]) {
                batch.groups.push((group, entries));
            }
        }
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::*;
    use redis::streams::StreamKey;

    #[test]
    fn group_documents_keep_deletion_filters_and_their_own_sequence() {
        let event = WsEvent::MessagesDeleted {
            at: crate::ws::At {
                server: Some("club".into()),
                channel_id: Some(2),
                ..Default::default()
            },
            thread_root_id: None,
            ids: vec![3, 4],
            created: vec![100, 101],
            notices: Some(vec![4]),
        };
        let env = Envelope {
            origin: 7,
            seq: u64::MAX,
            op: Op::GroupBroadcast {
                group: "hall".into(),
                maxlen: 4242,
                event,
            },
        };
        let bytes = encode(&env, true).unwrap();
        let json = rchat_fed::pb::api::decode(&bytes, MAX_BYTES).unwrap();
        assert_eq!(json, encode(&env, false).unwrap());
        let group: GroupEnvelope<WsEvent> = decode_payload(&bytes, MAX_BYTES).unwrap();
        assert_eq!((group.origin, group.gseq), (7, u64::MAX));
        assert!(matches!(group.event, WsEvent::MessagesDeleted {
            created, notices: Some(notices), ..
        } if created == [100, 101] && notices == [4]));
    }

    #[test]
    fn restarting_a_group_stream_does_not_reuse_this_origins_sequence() {
        let streams = Streams::default();
        let view = View::default();
        streams.follow_from("hall", "20-0");
        assert_eq!(streams.next("hall", None), 1);
        let (tx, mut rx) = oneshot::channel();
        assert_eq!(streams.next("hall", Some(tx)), 2);
        assert_eq!(streams.positions(&view, 100).len(), 1);
        assert!(streams.positions(&view, 100 + RETIRE_SECONDS).is_empty());
        assert!(matches!(rx.try_recv(), Ok(Outcome::Lost)));
        streams.follow_from("hall", "30-0");
        let (tx, mut rx) = oneshot::channel();
        let seq = streams.next("hall", Some(tx));
        assert!(seq > 2);
        streams.confirm("hall", 2, Outcome::Done);
        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        streams.confirm("hall", seq, Outcome::Done);
        assert!(matches!(rx.try_recv(), Ok(Outcome::Done)));
    }

    #[test]
    fn group_entries_wait_for_a_truncated_main_read() {
        let keys = vec!["main".to_owned(), "main:g:hall".to_owned()];
        let read = |n: usize, anchor: bool| {
            let group = StreamKey {
                key: keys[1].clone(),
                ids: vec![StreamId {
                    id: "1-1".into(),
                    ..Default::default()
                }],
            };
            let main = StreamKey {
                key: keys[0].clone(),
                ids: vec![
                    StreamId {
                        id: "200-0".into(),
                        ..Default::default()
                    };
                    n
                ],
            };
            partition(
                Some(StreamReadReply {
                    keys: vec![group, main],
                }),
                &keys,
                vec![("hall".into(), "1-0".into())],
                &[true, anchor],
            )
        };
        let full = read(COUNT, true);
        assert!(full.drain && full.groups.is_empty());
        let short = read(COUNT - 1, true);
        assert!(!short.drain);
        assert_eq!(short.main.len(), COUNT - 1);
        assert_eq!(short.groups[0].1[0].id, "1-1");
        let gap = read(0, false);
        assert!(gap.groups.is_empty());
        assert_eq!(gap.gaps[0].0, "hall");
    }
}
