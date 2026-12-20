use super::policy::DeliveryKind;
use super::{
    crypto::{self, Keys},
    device_key,
    policy::{self, Options, PushDocument},
    subscriptions::{self, Attachment},
    vapid,
};
use crate::api::SettingsExt as _;
use crate::{
    api::{self, ApiError, Message, access, blocks, pings},
    db::{self, Db},
    outbound::Value,
    state::AppState,
};
use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rchat_crypto::{hpke, kem::EncapsulationKey};
use rchat_notify::{Arrival, GroupKind, Thread};
use serde::Serialize;
use sqlx::Row;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Wake,
    Message,
    Reaction,
    Friend,
    Call,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Message => "message",
            Self::Reaction => "reaction",
            Self::Friend => "friend",
            Self::Call => "call",
        }
    }
    fn read(raw: &str) -> Option<Self> {
        Some(match raw {
            "wake" => Self::Wake,
            "message" => Self::Message,
            "reaction" => Self::Reaction,
            "friend" => Self::Friend,
            "call" => Self::Call,
            _ => return None,
        })
    }
}

/// Save a reference for every registered recipient. No message text enters the delivery queue.
/// The worker resolves the recipient's current access and read state immediately before sending.
async fn enqueue(
    state: &AppState,
    kind: Kind,
    reference: i64,
    where_sql: &'static str,
    owner: &str,
    place: i64,
) -> Result<(), ApiError> {
    let any: Option<i64> = sqlx::query_scalar("SELECT id FROM push_subscriptions LIMIT 1")
        .fetch_optional(&state.db)
        .await?;
    if any.is_none() || !api::Settings::cached(&state.db).await.push {
        return Ok(());
    }
    let now = state.clock.unix();
    let key = format!("{}:{reference}", kind.name());
    // The configured relay TTL is applied at dispatch. The call window is also bounded locally.
    let expires = now + if kind == Kind::Call { 30 } else { 604800 };
    let sql = format!(
        "INSERT INTO push_jobs(subscription, event_key, kind, reference, created_at, expires_at, available_at)
         SELECT s.id, $1, $2, $3, $4, $5, $4
         FROM push_subscriptions s
         WHERE (s.expires_at IS NULL OR s.expires_at>$4)
         AND ({where_sql})
         AND (SELECT COUNT(*)
         FROM (SELECT 1
         FROM push_jobs j
         WHERE j.subscription=s.id AND j.expires_at>$4
         LIMIT 128) waiting)<128
         ON CONFLICT(subscription, event_key) DO NOTHING"
    );
    let queued = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(key)
        .bind(kind.name())
        .bind(reference.to_string())
        .bind(now)
        .bind(expires)
        .bind(owner)
        .bind(place)
        .execute(&state.db)
        .await?;
    if queued.rows_affected() > 0 {
        state.push.wake.notify_one();
    }
    Ok(())
}

pub(crate) async fn message(state: &AppState, m: &Message) {
    if !matches!(m.kind.as_str(), "user" | "poll") {
        return;
    }
    let (predicate, place) = match (m.channel_id, m.dm_id) {
        (Some(c), None) => (
            "s.username<>$6 AND s.username IN (SELECT m.username FROM channels c JOIN members m ON m.server=c.server WHERE c.id=$7)",
            c,
        ),
        (None, Some(d)) => (
            "s.username<>$6 AND s.username IN (SELECT user_a FROM dms WHERE id=$7 UNION ALL SELECT user_b FROM dms WHERE id=$7)",
            d,
        ),
        _ => return,
    };
    if enqueue(
        state,
        Kind::Message,
        m.id,
        predicate,
        &m.author.username,
        place,
    )
    .await
    .is_err()
    {
        tracing::warn!("Could not queue a message notification");
    }
}
async fn personal(state: &AppState, owner: &str, id: i64, kind: Kind) {
    if enqueue(
        state,
        kind,
        id,
        "s.username=$6 AND CAST($7 AS BIGINT)>0",
        owner,
        id,
    )
    .await
    .is_err()
    {
        tracing::warn!("Could not queue an account notification");
    }
}
pub(crate) async fn friend(state: &AppState, owner: &str, id: i64) {
    personal(state, owner, id, Kind::Friend).await
}
pub(crate) async fn call(state: &AppState, owner: &str, id: i64) {
    personal(state, owner, id, Kind::Call).await
}
pub(crate) async fn reaction(state: &AppState, owner: &str, id: i64) {
    personal(state, owner, id, Kind::Reaction).await
}

/// What a preview is sealed under. Its associated data is the notification's tag on the device:
/// the device handle, a slash and `tag`.
const PREVIEW_INFO: &[u8] = b"rchat-push-preview1";

/// A message's preview text. It has no serialized form: a device gets it only sealed to its key.
struct Preview(String);

#[derive(Serialize)]
struct Sealed<'a> {
    body: &'a str,
}

impl Preview {
    /// Sealed to `key` for the notification `aad`, as base64url of at most `room` characters.
    /// The text is shortened at a character boundary to fit; nothing when none of it fits.
    fn seal(&self, key: &EncapsulationKey, aad: &str, room: usize) -> Option<String> {
        let mut text = self.0.as_str();
        let inner = loop {
            if text.is_empty() {
                return None;
            }
            let inner = serde_json::to_vec(&Sealed { body: text }).ok()?;
            if (4 * hpke::sealed_len(key.suite(), inner.len())).div_ceil(3) <= room {
                break inner;
            }
            let mut chars = text.chars();
            chars.next_back();
            text = chars.as_str();
        };
        let sealed = hpke::seal(key, PREVIEW_INFO, aad.as_bytes(), &inner).ok()?;
        Some(B64.encode(sealed))
    }
}

#[derive(Serialize)]
struct Payload {
    #[serde(skip)]
    class: DeliveryKind,
    #[serde(skip)]
    preview: Option<Preview>,
    v: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    read_through: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sealed: Option<String>,
    title: &'static str,
    body: String,
    tag: String,
    path: String,
    silent: bool,
}
fn notice(class: DeliveryKind, body: impl Into<String>, tag: String, path: String) -> Payload {
    Payload {
        class,
        preview: None,
        v: 1,
        read_through: None,
        sealed: None,
        title: "RChat",
        body: body.into(),
        tag,
        path,
        silent: false,
    }
}

impl Payload {
    /// The JSON a browser `device` gets, within `limit` bytes. Its preview goes only sealed to
    /// `key`, and only when the sealed text fits; otherwise the notice goes without it.
    fn web(
        mut self,
        device: &str,
        key: Option<&EncapsulationKey>,
        limit: usize,
    ) -> Option<Vec<u8>> {
        let preview = self.preview.take();
        let plain = serde_json::to_vec(&self).ok()?;
        if let (Some(preview), Some(key)) = (preview, key) {
            let room = limit.saturating_sub(plain.len() + r#","sealed":"""#.len());
            let aad = format!("{device}/{}", self.tag);
            self.sealed = preview.seal(key, &aad, room);
            if let Some(out) = serde_json::to_vec(&self)
                .ok()
                .filter(|out| self.sealed.is_some() && out.len() <= limit)
            {
                return Some(out);
            }
        }
        (plain.len() <= limit).then_some(plain)
    }
}

struct Job {
    id: i64,
    sub: i64,
    kind: Kind,
    reference: i64,
    born: i64,
    expires: i64,
    attempts: i64,
}
async fn claim(db: &Db, now: i64) -> Result<Option<Job>, ApiError> {
    let row = sqlx::query(
        "UPDATE push_jobs SET available_at=$1, attempts=attempts+1
         WHERE id=(SELECT id
         FROM push_jobs
         WHERE available_at<=$2 AND expires_at>$2
         ORDER BY available_at, id
         LIMIT 1) AND available_at<=$2
         RETURNING id, subscription, kind, reference, created_at, expires_at, attempts",
    )
    .bind(now + 120)
    .bind(now)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let bad = || ApiError::unavailable("The push queue contains an invalid event", None);
    Ok(Some(Job {
        id: row.try_get("id")?,
        sub: row.try_get("subscription")?,
        kind: Kind::read(&row.try_get::<String, _>("kind")?).ok_or_else(bad)?,
        reference: row
            .try_get::<String, _>("reference")?
            .parse()
            .map_err(|_| bad())?,
        born: row.try_get("created_at")?,
        expires: row.try_get("expires_at")?,
        attempts: row.try_get("attempts")?,
    }))
}

async fn for_message(
    state: &AppState,
    user: &db::User,
    id: i64,
    personal: Option<Kind>,
    document: &PushDocument,
    previews: bool,
) -> Result<Option<Payload>, ApiError> {
    let db = &state.db;
    let access = match access::resolve_message(db, id, Some(user), &access::Proof::none()).await {
        Ok(access) => access,
        Err(e) if e.status().is_client_error() => return Ok(None),
        Err(e) => return Err(e),
    };
    let m = access.scope();
    let dm = m.dm_id();
    if (personal != Some(Kind::Reaction) && m.author() == user.username)
        || blocks::is_blocked(db, &user.username, m.author()).await?
    {
        return Ok(None);
    }
    // A previous member may still see a public channel. Push continues only for a current member.
    if let Some(server) = m.server() {
        let member: Option<i64> =
            sqlx::query_scalar("SELECT joined_at FROM members WHERE server=$1 AND username=$2")
                .bind(server)
                .bind(&user.username)
                .fetch_optional(db)
                .await?;
        if member.is_none() {
            return Ok(None);
        }
    }
    let (scope, base) = match (dm, access.channel()) {
        (Some(dm), _) => (format!("d{dm}"), format!("/dm/{dm}/")),
        (_, Some(channel)) => {
            let name = percent_encoding::utf8_percent_encode(
                channel.server().name(),
                percent_encoding::NON_ALPHANUMERIC,
            );
            (
                format!("c{}", channel.id()),
                format!("/s/{name}/{}/", channel.id()),
            )
        }
        _ => return Ok(None),
    };
    let rule = document.place(&scope, m.server(), state.clock.unix());
    if personal == Some(Kind::Call) {
        if !document.kinds.calls || !rule.alerts(Arrival::Ping, false, Thread::Main) {
            return Ok(None);
        }
        let ringing:Option<i64>=sqlx::query_scalar("SELECT id FROM messages WHERE id=$1 AND kind='call' AND call_answered_at IS NULL AND call_ended_at IS NULL").bind(id).fetch_optional(db).await?;
        return Ok(ringing.map(|_| {
            notice(
                DeliveryKind::Call,
                "Incoming call",
                format!("call-{id}"),
                base,
            )
        }));
    }
    if !matches!(m.kind(), "user" | "poll") {
        return Ok(None);
    }
    let root = m.thread_root_id();
    let thread_scope = root.map(|n| format!("t{n}"));
    let mut read_through = None;
    if personal != Some(Kind::Reaction) {
        let last_read: Option<i64> =
            sqlx::query_scalar("SELECT last_read FROM read_state WHERE username=$1 AND scope=$2")
                .bind(&user.username)
                .bind(thread_scope.as_deref().unwrap_or(&scope))
                .fetch_optional(db)
                .await?;
        read_through = last_read.filter(|last| *last > 0);
        if last_read.is_some_and(|last| last >= id) {
            return Ok(None);
        }
    }
    let thread = match &thread_scope {
        None => Thread::Main,
        Some(key) if document.threads.get(key).copied().unwrap_or(dm.is_some()) => Thread::Followed,
        Some(_) => Thread::Unfollowed,
    };
    let ping:Option<(String,i64)>=sqlx::query_as("SELECT kind,seen FROM pings WHERE username=$1 AND message_id=$2 AND kind IN ('mention','reply') ORDER BY id LIMIT 1").bind(&user.username).bind(id).fetch_optional(db).await?;
    let mut class = if dm.is_some() {
        DeliveryKind::Dm
    } else {
        DeliveryKind::Channel
    };
    let addressed = if personal == Some(Kind::Reaction) {
        class = DeliveryKind::Reaction;
        true
    } else if let Some((kind, seen)) = ping {
        class = if kind == "reply" {
            DeliveryKind::Reply
        } else {
            DeliveryKind::Mention
        };
        if seen != 0
            || !(if kind == "reply" {
                document.kinds.replies
            } else {
                document.kinds.mentions
            })
        {
            return Ok(None);
        }
        true
    } else if let Some(server) = m.server() {
        let sql = format!(
            "SELECT kind FROM ({}) addressed WHERE message_id=$2",
            pings::group_unseen_sql(&[])
        );
        let kinds: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(&user.username)
            .bind(id)
            .fetch_all(db)
            .await?;
        let group = document.servers.get(server).copied().unwrap_or_default();
        let allowed = kinds
            .iter()
            .filter_map(|k| GroupKind::parse(k))
            .any(|k| group.allows_group(k));
        if allowed {
            class = DeliveryKind::Mention;
        }
        if allowed && !document.kinds.mentions {
            return Ok(None);
        }
        allowed
    } else {
        false
    };
    if dm.is_some() && !addressed && !document.kinds.dms {
        return Ok(None);
    }
    if !rule.alerts(
        if addressed {
            Arrival::Ping
        } else {
            Arrival::Message
        },
        false,
        thread,
    ) {
        return Ok(None);
    }
    let path = thread_scope.map_or_else(
        || format!("{base}{id}/"),
        |_| format!("{base}t/{}/{id}/", root.unwrap_or_default()),
    );
    let generic = if personal == Some(Kind::Reaction) {
        "New reaction".to_owned()
    } else if let Some(channel) = access.channel() {
        format!(
            "New message in #{}, {}",
            channel.name(),
            channel.server().name()
        )
    } else {
        "New direct message".to_owned()
    };
    let mut preview = None;
    if previews
        && personal != Some(Kind::Reaction)
        && !access.channel().is_some_and(|c| c.sensitive())
    {
        // The destination and the forwarded source must both be visible and eligible for
        // previews. Read the snapshot delivered here so a later source edit cannot change it.
        if let Some((raw, origin)) = plain_preview(db, id).await? {
            let source_allowed = match origin {
                None => true,
                Some(source) => {
                    match access::resolve_message(db, source, Some(user), &access::Proof::none())
                        .await
                    {
                        Ok(source_access)
                            if !source_access.channel().is_some_and(|c| c.sensitive()) =>
                        {
                            plain_preview(db, source).await?.is_some()
                        }
                        Ok(_) => false,
                        Err(e) if e.status().is_client_error() => false,
                        Err(e) => return Err(e),
                    }
                }
            };
            if source_allowed {
                preview = Some(Preview(raw.chars().take(180).collect()));
            }
        }
    }
    let mut alert = notice(class, generic, format!("message-{id}"), path);
    alert.read_through = read_through;
    alert.preview = preview;
    Ok(Some(alert))
}

async fn plain_preview(db: &Db, id: i64) -> Result<Option<(String, Option<i64>)>, ApiError> {
    let sql = format!(
        "SELECT m.content, m.fwd_source_id
         FROM messages m
         LEFT
         JOIN channels c ON c.id=m.channel_id
         LEFT
         JOIN servers s ON s.name=c.server
         LEFT
         JOIN dms d ON d.id=m.dm_id
         WHERE m.id=$1 AND m.expires_at IS NULL AND m.body IS NULL AND m.media_spoiler=0
         AND (m.fwd_origin IS NULL OR m.fwd_source_id IS NOT NULL) AND COALESCE(s.seal,0)=0 AND
         COALESCE(s.seal_forced,0)=0 AND COALESCE(d.seal,0)=0 AND {}=0",
        api::seal::SITE_SQL
    );
    let row: Option<(String, Option<i64>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(row.filter(|(text, _)| {
        !text.trim().is_empty() && crate::spoilers::spans(text, true).is_empty()
    }))
}

async fn payload(
    state: &AppState,
    user: &db::User,
    job: &Job,
    document: &PushDocument,
    previews: bool,
) -> Result<Option<Payload>, ApiError> {
    if document
        .quiet_hours
        .as_ref()
        .is_some_and(|q| q.active(state.clock.unix()))
    {
        return Ok(None);
    }
    match job.kind {
        Kind::Wake => {
            let site = api::Settings::cached(&state.db).await;
            if !site.p2p || !site.push_peer_wakes || !document.kinds.p2p_wakes {
                return Ok(None);
            }
            let active: Option<i64> = sqlx::query_scalar("SELECT id FROM push_jobs WHERE id=$1 AND EXISTS (SELECT 1 FROM push_wake_routes r WHERE r.subscription=push_jobs.subscription AND r.expires_at>$2)")
                .bind(job.id).bind(state.clock.unix()).fetch_optional(&state.db).await?;
            Ok(active.map(|_| {
                notice(
                    DeliveryKind::P2pWake,
                    "New messages",
                    "peer-messages".into(),
                    "/".into(),
                )
            }))
        }
        Kind::Message => for_message(state, user, job.reference, None, document, previews).await,
        Kind::Call => {
            for_message(
                state,
                user,
                job.reference,
                Some(Kind::Call),
                document,
                false,
            )
            .await
        }
        Kind::Reaction => {
            let row:Option<(i64,String)>=sqlx::query_as("SELECT message_id,actor FROM pings WHERE id=$1 AND username=$2 AND kind='reaction' AND seen=0").bind(job.reference).bind(&user.username).fetch_optional(&state.db).await?;
            let Some((id, actor)) = row else {
                return Ok(None);
            };
            if !document.kinds.mentions
                || blocks::is_blocked(&state.db, &user.username, &actor).await?
            {
                return Ok(None);
            }
            for_message(state, user, id, Some(Kind::Reaction), document, false).await
        }
        Kind::Friend => {
            if !document.kinds.friend_requests {
                return Ok(None);
            }
            let actor: Option<String> = sqlx::query_scalar(
                "SELECT p.actor
         FROM friend_pings p
         JOIN friend_requests f ON f.sender=p.actor AND f.recipient=p.username
         WHERE p.id=$1 AND p.username=$2 AND p.seen=0 AND p.kind='friend_request'",
            )
            .bind(job.reference)
            .bind(&user.username)
            .fetch_optional(&state.db)
            .await?;
            let Some(actor) = actor else { return Ok(None) };
            if blocks::is_blocked(&state.db, &user.username, &actor).await? {
                return Ok(None);
            }
            Ok(Some(notice(
                DeliveryKind::Friend,
                "New friend request",
                format!("friend-{}", job.reference),
                "/".to_owned(),
            )))
        }
    }
}

enum Outcome {
    Done,
    Retry(i64),
    Deferred(i64),
}
async fn reserve(db: &Db, owner: &str, now: i64, per_minute: u32) -> Result<Option<i64>, ApiError> {
    let minute = now.div_euclid(60);
    let spent = sqlx::query(
        "INSERT INTO push_pace(username, minute, used) VALUES($1, $2,1)
         ON CONFLICT(username) DO UPDATE SET minute=excluded.minute, used=CASE WHEN
         push_pace.minute=excluded.minute THEN push_pace.used+1 ELSE 1 END
         WHERE push_pace.minute<>excluded.minute OR push_pace.used<$3",
    )
    .bind(owner)
    .bind(minute)
    .bind(i64::from(per_minute))
    .execute(db)
    .await?;
    if spent.rows_affected() == 0 {
        return Ok(Some((minute + 1) * 60));
    }
    Ok(None)
}

async fn send(state: &AppState, job: &Job, options: &Options) -> Result<Outcome, ApiError> {
    let now = state.clock.unix();
    let (born, used) = state.limits.session_cutoffs(now);
    let sub = sqlx::query(
        "SELECT s.username, device, endpoint_hash, attachment, previews, sound, transport
         FROM push_subscriptions s
         JOIN tokens t ON t.token=s.session_key AND t.username=s.username
         WHERE s.id=$1
         AND (expires_at IS NULL OR expires_at>$2) AND t.created_at>=$3
         AND (t.created_at>=$4 OR t.last_used_at>=$4)",
    )
    .bind(job.sub)
    .bind(now)
    .bind(born)
    .bind(used)
    .fetch_optional(&state.db)
    .await?;
    let Some(sub) = sub else {
        return Ok(Outcome::Done);
    };
    if !options.enabled {
        return Ok(Outcome::Done);
    }
    let owner: String = sub.try_get("username")?;
    let device: String = sub.try_get("device")?;
    let hash: String = sub.try_get("endpoint_hash")?;
    let Some(user) = db::get_user(&state.db, &owner).await? else {
        return Ok(Outcome::Done);
    };
    let key = device_key(&state.db).await?;
    let attachment: Vec<u8> = sub.try_get("attachment")?;
    let transport: String = sub.try_get("transport")?;
    let details = if transport == "web" {
        let Some(details) = Attachment::open(&key, &owner, &device, &attachment) else {
            return Ok(Outcome::Done);
        };
        Some(details)
    } else {
        None
    };
    // Only a browser that gave a key gets previews, sealed to it.
    let preview_key = details.as_ref().and_then(Attachment::preview_key);
    let prefs = policy::rules(&state.db, &owner).await?;
    let previews =
        options.previews && sub.try_get::<i64, _>("previews")? != 0 && preview_key.is_some();
    let Some(mut alert) = payload(state, &user, job, &prefs.rules, previews).await? else {
        return Ok(Outcome::Done);
    };
    let policy = options.delivery(alert.class);
    let ttl = policy.ttl;
    if job.kind != Kind::Call && now > job.born + ttl {
        return Ok(Outcome::Done);
    }
    let ttl = if job.kind == Kind::Call {
        ttl
    } else {
        (job.born + ttl - now).max(0)
    };
    alert.silent = sub.try_get::<i64, _>("sound")? == 0;
    let Some(details) = details else {
        use super::mobile::{
            Credential,
            provider::{Notice, SendOptions, Sent},
        };
        if !options.mobile {
            return Ok(Outcome::Done);
        }
        let Some(token) = Credential::open(&key, &owner, &device, &attachment) else {
            return Ok(Outcome::Done);
        };
        if let Some(next) = reserve(&state.db, &owner, now, options.per_minute).await? {
            return Ok(Outcome::Deferred(next));
        }
        let notice = Notice {
            device: &device,
            tag: &alert.tag,
            path: &alert.path,
            title: alert.title,
            body: &alert.body,
            silent: alert.silent,
            read_through: alert.read_through,
        };
        let result = token
            .deliver(
                &state.push.mobile,
                &transport,
                notice,
                SendOptions {
                    now,
                    attempts: job.attempts,
                    ttl,
                    high: matches!(policy.urgency, policy::Urgency::High),
                    bytes: options.bytes,
                },
            )
            .await;
        return match result {
            Sent::Accepted => update_registration(&state.db, job.sub, &hash, Some(now)).await,
            Sent::Obsolete => update_registration(&state.db, job.sub, &hash, None).await,
            Sent::Retry(at) => Ok(Outcome::Retry(at)),
            Sent::Drop => Ok(Outcome::Done),
        };
    };
    let Some(keys) = Keys::parse(&details.p256dh, &details.auth) else {
        return Ok(Outcome::Done);
    };
    let (endpoint, address) = match subscriptions::checked(state, options, &details.endpoint).await
    {
        Ok(valid) => valid,
        Err(e) if e.status().is_server_error() => {
            return Ok(Outcome::Retry(now + 10 * job.attempts));
        }
        Err(_) => return Ok(Outcome::Done),
    };
    let limit = crypto::payload_limit(options.bytes);
    let generic = Payload {
        silent: alert.silent,
        ..notice(
            alert.class,
            "New notification",
            alert.tag.clone(),
            "/".to_owned(),
        )
    };
    let record = alert
        .web(&device, preview_key.as_ref(), limit)
        .or_else(|| generic.web(&device, None, limit))
        .and_then(|raw| crypto::encrypt(&keys, &raw, options.bytes));
    let Some(record) = record else {
        return Ok(Outcome::Done);
    };
    if let Some(next) = reserve(&state.db, &owner, now, options.per_minute).await? {
        return Ok(Outcome::Deferred(next));
    }
    let key = vapid(state).await?;
    let subject = options
        .subject
        .as_deref()
        .or_else(|| state.instance.public_url.as_ref().map(url::Url::as_str));
    let auth = key
        .authorization(&endpoint, subject, now)
        .ok_or_else(|| ApiError::unavailable("The push signing key could not sign", None))?;
    let client = address
        .client(Duration::from_secs(8), Duration::from_secs(3))
        .map_err(|_| ApiError::unavailable("The push relay is unavailable", None))?;
    let sent = client
        .post(endpoint)
        .header("Authorization", Value::Secret(&auth))
        .header("Content-Type", Value::Fixed("application/octet-stream"))
        .header("Content-Encoding", Value::Fixed("aes128gcm"))
        .header("TTL", Value::Number(ttl))
        .header("Urgency", Value::Fixed(policy.urgency.header()))
        .body(record)
        .send()
        .await;
    let response = match sent {
        Ok(res) => res,
        Err(_) => return Ok(Outcome::Retry(now + 10 * job.attempts)),
    };
    let status = response.status();
    if status.is_success() {
        return update_registration(&state.db, job.sub, &hash, Some(now)).await;
    }
    if status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
        return update_registration(&state.db, job.sub, &hash, None).await;
    }
    if status.is_server_error() {
        return Ok(Outcome::Retry(super::retry::retry_at(
            response.headers(),
            now,
            10 * job.attempts,
        )));
    }
    Ok(Outcome::Done)
}

async fn update_registration(
    db: &Db,
    id: i64,
    hash: &str,
    accepted: Option<i64>,
) -> Result<Outcome, ApiError> {
    if let Some(now) = accepted {
        sqlx::query("UPDATE push_subscriptions SET last_ok=$1 WHERE id=$2 AND endpoint_hash=$3")
            .bind(now)
            .bind(id)
            .bind(hash)
            .execute(db)
            .await?;
    } else {
        sqlx::query("DELETE FROM push_subscriptions WHERE id=$1 AND endpoint_hash=$2")
            .bind(id)
            .bind(hash)
            .execute(db)
            .await?;
    }
    Ok(Outcome::Done)
}
pub(super) async fn drain(state: &AppState) -> Result<(), ApiError> {
    let now = state.clock.unix();
    let due: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM push_jobs WHERE available_at<=$1 AND expires_at>$1 LIMIT 1",
    )
    .bind(now)
    .fetch_optional(&state.db)
    .await?;
    if due.is_none() {
        return Ok(());
    }
    let Some(mut job) = claim(&state.db, now).await? else {
        return Ok(());
    };
    let options = Options::load(&state.db).await?;
    loop {
        let (retry, attempts) = match send(state, &job, &options).await {
            Ok(Outcome::Done) => (None, job.attempts),
            Ok(Outcome::Retry(at)) => (Some(at), job.attempts),
            Ok(Outcome::Deferred(at)) => (Some(at), job.attempts - 1),
            Err(_) => (Some(state.clock.unix() + 15), job.attempts),
        };
        if let Some(at) = retry.filter(|at| *at < job.expires && attempts < 4) {
            sqlx::query(
                "UPDATE push_jobs SET available_at=$1,attempts=$2 WHERE id=$3 AND attempts=$4",
            )
            .bind(at)
            .bind(attempts)
            .bind(job.id)
            .bind(job.attempts)
            .execute(&state.db)
            .await?;
        } else {
            sqlx::query("DELETE FROM push_jobs WHERE id=$1 AND attempts=$2")
                .bind(job.id)
                .bind(job.attempts)
                .execute(&state.db)
                .await?;
        }
        let Some(next) = claim(&state.db, state.clock.unix()).await? else {
            break;
        };
        job = next;
    }
    Ok(())
}
pub(crate) async fn work(state: AppState) {
    let mut poll = tokio::time::interval(Duration::from_secs(10));
    let mut cleanup = tokio::time::interval(Duration::from_secs(300));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    cleanup.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _=state.push.wake.notified()=>{},
            _=poll.tick()=>{},
            _=cleanup.tick()=>{
                if expire(&state.db,state.clock.unix()).await.is_err(){tracing::warn!("Background notifications could not remove expired entries");}
                continue;
            },
        }
        if drain(&state).await.is_err() {
            tracing::warn!("Background notifications could not read the delivery queue");
        }
    }
}

async fn expire(db: &Db, now: i64) -> Result<(), ApiError> {
    super::peer_wake::expire(db, now).await?;
    sqlx::query("DELETE FROM push_jobs WHERE expires_at<=$1")
        .bind(now)
        .execute(db)
        .await?;
    sqlx::query("DELETE FROM push_subscriptions WHERE expires_at<=$1")
        .bind(now)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_crypto::{Suite, kem::DecapsulationKey};
    use serde_json::Value;

    fn alert(text: &str) -> Payload {
        let mut alert = notice(
            DeliveryKind::Dm,
            "New direct message",
            "message-9".into(),
            "/dm/3/9/".into(),
        );
        alert.preview = Some(Preview(text.into()));
        alert
    }
    fn read(raw: &[u8], key: &DecapsulationKey) -> (Value, Option<String>) {
        let shown: Value = serde_json::from_slice(raw).unwrap();
        let text = shown["sealed"].as_str().map(|s| {
            let inner =
                hpke::open(key, PREVIEW_INFO, b"dev/message-9", &B64.decode(s).unwrap()).unwrap();
            let inner: Value = serde_json::from_slice(&inner).unwrap();
            inner["body"].as_str().unwrap().to_owned()
        });
        (shown, text)
    }

    #[test]
    fn a_preview_goes_sealed_shortened_at_a_character_to_fit_or_not_at_all() {
        let key = DecapsulationKey::from_seed(Suite::H1, &[3; 32]);
        let public = key.encapsulation_key();
        let text = "é".repeat(100);
        let bare = serde_json::to_vec(&alert("")).unwrap().len();
        let whole = alert(&text).web("dev", Some(public), 4000).unwrap();
        let (shown, opened) = read(&whole, &key);
        assert_eq!(opened.as_deref(), Some(text.as_str()));
        assert_eq!(shown["body"], "New direct message");
        assert!(!String::from_utf8_lossy(&whole).contains('é'));
        // Room for 41 bytes of text: twenty two-byte characters, never half of one.
        let room = (4 * hpke::sealed_len(Suite::H1, r#"{"body":""}"#.len() + 41)).div_ceil(3);
        let limit = bare + r#","sealed":"""#.len() + room;
        let fitted = alert(&text).web("dev", Some(public), limit).unwrap();
        assert!(fitted.len() <= limit);
        assert_eq!(read(&fitted, &key).1, Some("é".repeat(20)));
        // No room for one character: the notice goes without it.
        let tight = alert(&text).web("dev", Some(public), bare + 200).unwrap();
        assert!(read(&tight, &key).1.is_none());
        assert_eq!(tight.len(), bare);
        // Without a key there is no preview, and a notice that can't fit is not made.
        let keyless = alert(&text).web("dev", None, 4000).unwrap();
        assert_eq!(keyless.len(), bare);
        assert!(alert(&text).web("dev", Some(public), bare - 1).is_none());
        // Sealed for another device or notice, it does not open.
        let (shown, _) = read(&whole, &key);
        let sealed = B64.decode(shown["sealed"].as_str().unwrap()).unwrap();
        assert!(hpke::open(&key, PREVIEW_INFO, b"other/message-9", &sealed).is_err());
    }
}
