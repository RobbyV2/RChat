//! Channel heads and read positions stay on the reader's own instance. A
//! notice carries the message and channel ids, never a text excerpt.
use super::*;
use pb::{NoticeKind, NoticeRequest};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Unread activity for one visible channel on a joined server.
#[derive(Serialize, ToSchema)]
pub struct RemoteChannelActivity {
    /// Channel id on the holder.
    pub channel: i64,
    /// Greatest activity or read position known locally.
    pub head: i64,
    /// Highest message the account marked read.
    pub read: i64,
    /// Number of delivered posts above the read position.
    pub unread: i64,
    /// Number of those posts that mention this account.
    pub mentions: i64,
    /// Unread threads. Counts above include replies, while head and read
    /// refer only to the channel's top-level timeline.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub threads: Vec<RemoteThreadActivity>,
}

/// Activity in one thread. Reading the channel leaves these counts intact.
#[derive(Serialize, ToSchema)]
pub struct RemoteThreadActivity {
    /// The thread's root message on the hosting instance.
    pub root: i64,
    /// Newest delivered reply in this thread.
    pub head: i64,
    /// Most recent reply marked read in this thread, zero before the first.
    pub read: i64,
    /// Number of delivered replies above that position.
    pub unread: i64,
    /// How many of those replies mention this account.
    pub mentions: i64,
}

/// Reader's position within one channel on the hosting instance.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteRead {
    /// A message previously loaded by this account in this channel.
    through: i64,
    /// Root message when reading a thread. Omit for the channel timeline.
    #[serde(default)]
    thread: Option<i64>,
}

pub(super) async fn list(
    db: &Db,
    user: &User,
    host: &str,
    server: &str,
) -> sqlx::Result<Vec<RemoteChannelActivity>> {
    let rows=sqlx::query(
        "SELECT c.channel,COALESCE(r.through,0),COALESCE(MAX(a.message),0),COUNT(a.message),COUNT(CASE WHEN a.mention<>0 THEN 1 END),
           a.thread_root_id,COALESCE(t.through,0)
         FROM fed_joined j JOIN fed_joined_channels c ON c.username=j.username AND c.host=j.host AND c.server=j.server
         LEFT JOIN fed_channel_reads r ON r.username=c.username AND r.host=c.host AND r.channel=c.channel AND r.generation=j.generation
         LEFT JOIN fed_channel_activity a ON a.username=c.username AND a.host=c.host AND a.channel=c.channel AND a.generation=j.generation
           AND (a.thread_root_id IS NOT NULL OR a.message>COALESCE(r.through,0))
         LEFT JOIN fed_thread_reads t ON t.username=c.username AND t.host=c.host AND t.channel=c.channel AND t.generation=j.generation AND t.root=a.thread_root_id
         WHERE j.username=(SELECT username FROM users WHERE username=$1 AND uid=$2)
           AND j.host=$3 AND j.server=$4 AND j.state='active'
           AND (a.thread_root_id IS NULL OR a.message>COALESCE(t.through,0))
         GROUP BY c.channel,r.through,a.thread_root_id,t.through HAVING r.through IS NOT NULL OR COUNT(a.message)>0
         ORDER BY c.channel,MAX(a.message) DESC"
    ).bind(&user.username).bind(user.uid).bind(host).bind(server).fetch_all(db).await?;
    let mut items = std::collections::BTreeMap::new();
    for r in rows {
        let channel: i64 = r.try_get(0)?;
        let read: i64 = r.try_get(1)?;
        let head: i64 = r.try_get(2)?;
        let unread: i64 = r.try_get(3)?;
        let mentions: i64 = r.try_get(4)?;
        let item = items
            .entry(channel)
            .or_insert_with(|| RemoteChannelActivity {
                channel,
                head: read,
                read,
                unread: 0,
                mentions: 0,
                threads: Vec::new(),
            });
        item.unread += unread;
        item.mentions += mentions;
        if let Some(root) = r.try_get::<Option<i64>, _>(5)? {
            item.threads.push(RemoteThreadActivity {
                root,
                head,
                read: r.try_get(6)?,
                unread,
                mentions,
            });
        } else {
            item.head = read.max(head);
        }
    }
    Ok(items.into_values().collect())
}

/// Mark remote channel messages read
///
/// Advances the account's read position locally, only as far as an authorized
/// message from its current membership. No read receipt is sent to the host.
#[utoipa::path(post,path="/api/v1/remote/{host}/channels/{id}/read",tag="Servers",
    params(("host"=String,Path,description="Holder host and optional port"),("id"=i64,Path,description="Channel id")),
    request_body=RemoteRead,
    responses((status=200,description="Read position saved",body=api::OkResp),
    (status=404,description="No such visible message or membership",body=api::ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn remote_read(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((host, channel)): Path<(String, i64)>,
    Json(input): Json<RemoteRead>,
) -> Result<Json<api::OkResp>, ApiError> {
    member::account(&state, &user).await?;
    if input.through <= 0
        || input
            .thread
            .is_some_and(|id| id <= 0 || id == input.through)
    {
        return Err(not_found());
    }
    let mut tx = db::begin_write(&state.db).await?;
    hosted::lock_account(&mut tx, &user.username).await?;
    let generation: i64 = sqlx::query_scalar(
        "SELECT j.generation FROM fed_seen_messages m JOIN fed_joined_channels c
         ON m.username=c.username AND m.host=c.host AND m.channel=c.channel
         JOIN fed_joined j ON j.username=c.username AND j.host=c.host AND j.server=c.server
         JOIN users u ON u.username=j.username
         WHERE m.username=$1 AND u.uid=$2 AND c.host=$3 AND c.channel=$4 AND m.message=$5
           AND j.state='active' AND u.suspended_at IS NULL AND m.thread_root_id IS NOT DISTINCT FROM $6",
    )
    .bind(&user.username)
    .bind(user.uid)
    .bind(&host)
    .bind(channel)
    .bind(input.through)
    .bind(input.thread)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let changed = if let Some(root) = input.thread {
        sqlx::query(
            "INSERT INTO fed_thread_reads(username,host,channel,generation,through,root,touched_at)
             VALUES($1,$2,$3,$4,$5,$6,$7)
             ON CONFLICT(username,host,channel,generation,root) DO UPDATE SET through=excluded.through,touched_at=excluded.touched_at
             WHERE fed_thread_reads.through<excluded.through",
        ).bind(&user.username).bind(&host).bind(channel).bind(generation).bind(input.through)
          .bind(root).bind(state.clock.unix()).execute(&mut *tx).await?.rows_affected()
    } else {
        sqlx::query(
        "INSERT INTO fed_channel_reads(username,host,channel,generation,through) VALUES($1,$2,$3,$4,$5)
         ON CONFLICT(username,host,channel,generation) DO UPDATE SET through=excluded.through
         WHERE fed_channel_reads.through<excluded.through",
    ).bind(&user.username).bind(&host).bind(channel).bind(generation).bind(input.through)
      .execute(&mut *tx).await?.rows_affected()
    };
    sqlx::query("DELETE FROM fed_channel_activity WHERE username=$1 AND host=$2 AND channel=$3 AND generation=$4 AND message<=$5 AND thread_root_id IS NOT DISTINCT FROM $6")
        .bind(&user.username).bind(&host).bind(channel).bind(generation).bind(input.through).bind(input.thread)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    if changed != 0 {
        stream::membership_changed(&state, &host, &user.username);
    }
    Ok(api::ok())
}

// The first two fields are PingDetail. Older holders ignore the additive
// fields and cannot reset a tagged membership's unread positions.
#[derive(Clone, PartialEq, prost::Message)]
struct Detail {
    #[prost(int64, tag = "1")]
    channel: i64,
    #[prost(int64, tag = "2")]
    message: i64,
    #[prost(string, tag = "3")]
    tag: String,
    #[prost(bool, tag = "4")]
    mention: bool,
    #[prost(int64, optional, tag = "5")]
    thread: Option<i64>,
}

pub(crate) async fn queue(
    conn: &mut AnyConnection,
    channel: i64,
    message: i64,
    now: i64,
) -> sqlx::Result<()> {
    // Keep message writes independent of the size of the remote roster.
    sqlx::query(
        "INSERT INTO fed_channel_posts(message,channel,server,expires_at)
        SELECT $1,c.id,c.server,$3 FROM channels c JOIN server_fed f ON f.server=c.server
        WHERE c.id=$2 AND f.members_in<>'none'
          AND EXISTS(SELECT 1 FROM fed_holder_tags t WHERE t.server=c.server)
        ON CONFLICT(message) DO NOTHING",
    )
    .bind(message)
    .bind(channel)
    .bind(now + 7 * 86400)
    .execute(conn)
    .await?;
    Ok(())
}

fn mentions(
    post: &api::Message,
    name: &str,
    replied: Option<&str>,
    online: bool,
    roles: &[i64],
) -> bool {
    if post.forward.is_some() {
        return false;
    }
    replied == Some(name)
        || rchat_content::mentions::mentions_any(&post.content, &[name.to_owned()])
        || post.group_mentions.iter().any(|m| match m.kind {
            rchat_notify::GroupKind::Everyone => true,
            rchat_notify::GroupKind::Here => online,
            rchat_notify::GroupKind::Role => m.role_id.is_some_and(|id| roles.contains(&id)),
        })
}

/// Claim a small page of recipients at a time. Message content and votes
/// never enter the outbox. A lost worker's lease expires for another worker.
pub(super) async fn distribute(state: &AppState) -> sqlx::Result<bool> {
    let db = &state.db;
    let now = state.clock.unix();
    let lease = now + 60;
    let Some((id,channel,server,after))=sqlx::query_as::<_,(i64,i64,String,String)>(
        "UPDATE fed_channel_posts SET lease_until=$2 WHERE lease_until<=$1
         AND message=(SELECT message FROM fed_channel_posts WHERE lease_until<=$1 AND expires_at>$1 ORDER BY message LIMIT 1)
         RETURNING message,channel,server,last_name"
    ).bind(now).bind(lease).fetch_optional(db).await? else{return Ok(false);};
    let Some(post) = api::messages::load_broadcast(db, id)
        .await
        .map_err(|_| sqlx::Error::Protocol("Remote activity lookup failed".into()))?
        .filter(|m| {
            m.channel_id == Some(channel)
                && m.dm_id.is_none()
                && m.expires_at.is_none_or(|at| at > now)
        })
    else {
        sqlx::query("DELETE FROM fed_channel_posts WHERE message=$1")
            .bind(id)
            .execute(db)
            .await?;
        return Ok(true);
    };
    let replied = if let Some(reply) = post.reply_to.as_ref().filter(|q| q.mention) {
        sqlx::query_scalar::<_, String>("SELECT author FROM messages WHERE id=$1 AND channel_id=$2")
            .bind(reply.id)
            .bind(channel)
            .fetch_optional(db)
            .await?
    } else {
        None
    };
    let roster: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT p.name,p.host,p.username FROM members m JOIN fed_people p ON p.name=m.username
         WHERE m.server=$1 AND p.name>$2 AND p.name<>$3 AND p.gone_at IS NULL AND m.joined_at<=$4
         AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username=p.name) ORDER BY p.name LIMIT 32",
    )
    .bind(&server)
    .bind(&after)
    .bind(&post.author.username)
    .bind(post.created_at)
    .fetch_all(db)
    .await?;
    let mut tx = db::begin_write(db).await?;
    for (name, host, user) in &roster {
        let Some(tag) = notices::for_message(&mut tx, &server, name, id).await? else {
            continue;
        };
        let roles: Vec<i64> = if post.group_mentions.iter().any(|m| m.role_id.is_some()) {
            sqlx::query_scalar("SELECT role_id FROM user_roles WHERE server=$1 AND username=$2")
                .bind(&server)
                .bind(name)
                .fetch_all(&mut *tx)
                .await?
        } else {
            vec![]
        };
        let mention = mentions(
            &post,
            name,
            replied.as_deref(),
            state.hub.is_online(&server, name),
            &roles,
        );
        let detail = Detail {
            channel,
            message: id,
            tag,
            mention,
            thread: post.thread_root_id,
        };
        let notice = NoticeRequest {
            server: server.clone(),
            username: user.clone(),
            kind: NoticeKind::Ping as i32,
            detail: detail.encode_to_vec(),
        };
        let scope = format!("{channel}/{id}");
        outbox::enqueue(
            &mut tx,
            host,
            user,
            &scope,
            "activity",
            notice.encode_to_vec(),
            now,
        )
        .await?;
    }
    if roster.len() == 32 {
        let last = &roster[31].0;
        sqlx::query("UPDATE fed_channel_posts SET last_name=$2,lease_until=0 WHERE message=$1 AND lease_until=$3 AND last_name=$4")
            .bind(id).bind(last).bind(lease).bind(after).execute(&mut *tx).await?;
    } else {
        sqlx::query(
            "DELETE FROM fed_channel_posts WHERE message=$1 AND lease_until=$2 AND last_name=$3",
        )
        .bind(id)
        .bind(lease)
        .bind(after)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

fn detail(request: &NoticeRequest) -> Option<Detail> {
    let d = Detail::decode(request.detail.as_slice()).ok()?;
    (request.kind() == NoticeKind::Ping
        && d.channel > 0
        && d.message > 0
        && !d.tag.is_empty()
        && d.thread.is_none_or(|root| root > 0 && root != d.message))
    .then_some(d)
}

/// Reauthorize the precise message with its holder before every attempt,
/// including retries after an outage, deletion, removal or permission change.
pub(super) async fn pending(state: &AppState, host: &str, body: &[u8]) -> sqlx::Result<bool> {
    let Ok(request) = pb::decode_ranged::<NoticeRequest>(body, BODY) else {
        return Ok(false);
    };
    let Some(update) = detail(&request) else {
        return Ok(false);
    };
    let Some(origin) = peers::origin(host) else {
        return Ok(false);
    };
    let peer = Peer(origin);
    let user = match peer.person(&state.db, &request.username).await {
        Ok(user) => user,
        Err(e) if e.failed() => {
            return Err(sqlx::Error::Protocol("Remote account lookup failed".into()));
        }
        Err(_) => return Ok(false),
    };
    let resolved = match access::resolve_message(
        &state.db,
        update.message,
        Some(&user),
        &access::Proof::none(),
    )
    .await
    {
        Ok(resolved) => resolved,
        Err(e) if e.failed() => {
            return Err(sqlx::Error::Protocol("Remote access lookup failed".into()));
        }
        Err(_) => return Ok(false),
    };
    if resolved.scope().channel_id() != Some(update.channel)
        || resolved.scope().thread_root_id() != update.thread
        || resolved.scope().server() != Some(request.server.as_str())
        || resolved
            .channel()
            .is_none_or(|c| c.server().member().is_err())
    {
        return Ok(false);
    }
    let mut conn = state.db.acquire().await?;
    let rules = membership(&mut conn, &request.server, &peer.0).await?;
    if rules
        .check(
            &peer.0,
            state.limits.fed_remote_members_per_server,
            0,
            Status::Member,
        )
        .is_err()
    {
        return Ok(false);
    }
    Ok(
        notices::for_message(&mut conn, &request.server, &user.username, update.message)
            .await?
            .as_deref()
            == Some(update.tag.as_str()),
    )
}

pub(super) async fn notice(
    state: &AppState,
    peer: &Peer,
    request: NoticeRequest,
) -> Result<(), ApiError> {
    let Some(update) = detail(&request) else {
        return Ok(());
    };
    let host = peer.0.authority();
    let Some(user) = db::get_user(&state.db, &request.username).await? else {
        return Ok(());
    };
    if let Err(e) = member::account(state, &user).await {
        return if e.failed() { Err(e) } else { Ok(()) };
    }
    let mut tx = db::begin_write(&state.db).await?;
    hosted::lock_account(&mut tx, &user.username).await?;
    let generation: Option<i64> = sqlx::query_scalar(
        "SELECT j.generation FROM fed_joined j JOIN fed_joined_channels c ON c.username=j.username
          AND c.host=j.host AND c.server=j.server JOIN users u ON u.username=j.username
         WHERE j.username=$1 AND j.host=$2 AND j.server=$3 AND c.channel=$4 AND j.state='active'
           AND u.uid=$5 AND u.suspended_at IS NULL",
    )
    .bind(&user.username)
    .bind(host)
    .bind(&request.server)
    .bind(update.channel)
    .bind(user.uid)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(generation) = generation else {
        // Delivery can race the Join reply. Do not acknowledge that notice
        // until the new channel map and membership tag have committed.
        if sqlx::query("SELECT 1 FROM fed_joined WHERE username=$1 AND host=$2 AND server=$3 AND state='joining'")
            .bind(&user.username).bind(host).bind(&request.server).fetch_optional(&mut *tx).await?.is_some() {
            return Err(refusal("busy",Some(1)));
        }
        return Ok(());
    };
    if !notices::matches(
        &mut tx,
        &user.username,
        host,
        &request.server,
        generation,
        &update.tag,
    )
    .await?
    {
        return Ok(());
    }
    let n=sqlx::query(
        "INSERT INTO fed_channel_activity(username,host,channel,generation,message,mention,received_at,thread_root_id)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8 WHERE NOT EXISTS(
           SELECT 1 FROM fed_channel_reads WHERE username=$1 AND host=$2 AND channel=$3 AND generation=$4 AND through>=$5 AND CAST($8 AS BIGINT) IS NULL
           UNION ALL SELECT 1 FROM fed_thread_reads WHERE username=$1 AND host=$2 AND channel=$3 AND generation=$4 AND through>=$5 AND root=$8)
         ON CONFLICT(username,host,channel,generation,message) DO NOTHING"
    ).bind(&user.username).bind(host).bind(update.channel).bind(generation).bind(update.message)
     .bind(i64::from(update.mention)).bind(state.clock.unix()).bind(update.thread).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    if n > 0 {
        stream::membership_changed(state, host, &user.username);
    }
    Ok(())
}

pub(super) async fn sweep(db: &Db, now: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM fed_channel_posts WHERE expires_at<=$1")
        .bind(now)
        .execute(db)
        .await?;
    sqlx::query("DELETE FROM fed_channel_activity WHERE mention=0 AND received_at<$1")
        .bind(now - 30 * 86400)
        .execute(db)
        .await?;
    sqlx::query("DELETE FROM fed_thread_reads WHERE touched_at<$1")
        .bind(now - 30 * 86400)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
