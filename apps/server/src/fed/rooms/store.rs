//! The hosted row and its signed event commit together. The room row is the
//! common lock for all signers, including separate processes on Postgres.
use super::*;
use rchat_p2p_native::core::history::dag::Chain;

pub(super) struct Room {
    pub id: String,
    pub server: String,
    pub home: String,
    pub original: String,
    pub peer: String,
    pub owner: String,
}
impl Room {
    pub fn local_home(&self) -> bool {
        self.home != self.peer
    }
}

/// Lock and re-read the association. A stale job or an event for an earlier
/// sharing of the same server must never act on the replacement.
pub(super) async fn lock(tx: &mut AnyConnection, room: &str, host: &str) -> Result<Room, ApiError> {
    holders::lock_server(tx, room).await?;
    let row = sqlx::query(links!(
        "SELECT r.server,r.home,r.original,r.owner_ik FROM fed_rooms r
        JOIN links l ON l.room=r.room WHERE r.room=$1 AND l.host=$2 AND l.state IN ('joining','live')"
    ))
    .bind(room)
    .bind(host)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    Ok(Room {
        id: room.into(),
        server: row.try_get(0)?,
        home: row.try_get(1)?,
        original: row.try_get(2)?,
        peer: host.into(),
        owner: row.try_get(3)?,
    })
}

pub(super) async fn lock_owner(
    tx: &mut AnyConnection,
    server: &str,
    owner: &str,
) -> Result<(), ApiError> {
    db::lock_server(tx, server).await?;
    sqlx::query("SELECT 1 FROM members m JOIN users u ON u.username=m.username
        WHERE m.server=$1 AND m.username=$2 AND m.gate=0 AND m.is_admin=1 AND m.perms=0 AND u.suspended_at IS NULL AND u.password_hash<>'!purging'")
        .bind(server).bind(owner).fetch_optional(tx).await?.ok_or_else(not_found)?;
    Ok(())
}

pub(super) async fn erase(tx: &mut AnyConnection, id: &str) -> Result<(), ApiError> {
    sqlx::query("UPDATE fed_room_identities SET secrets=NULL WHERE room=$1")
        .bind(id)
        .execute(tx)
        .await?;
    Ok(())
}

pub(super) async fn unsecured(tx: &mut AnyConnection, server: &str) -> Result<(), ApiError> {
    if sqlx::query(
        "SELECT 1 FROM servers WHERE name=$1 AND seal=0 AND seal_forced=0
         AND NOT EXISTS(SELECT 1 FROM settings WHERE key='seal_site_from')
         AND NOT EXISTS(SELECT 1 FROM e2ee_spaces WHERE server=$1 AND state='on')",
    )
    .bind(server)
    .fetch_optional(tx)
    .await?
    .is_none()
    {
        return Err(ApiError::federation(
            ReasonKind::Encrypted,
            "Encrypted servers cannot be shared.",
            None,
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn identity(
    tx: &mut AnyConnection,
    room: &Room,
    member: &str,
    door: &str,
    ik: &str,
    dk: &str,
    sealed: Option<Vec<u8>>,
    joined: bool,
) -> Result<(), ApiError> {
    if rchat_p2p_proto::keys::key_bytes(ik).is_none()
        || rchat_p2p_proto::keys::key_bytes(dk).is_none()
        || ik == dk
    {
        return Err(invalid());
    }
    let uid: Option<i64> = if sealed.is_some() {
        Some(sqlx::query_scalar("SELECT uid FROM users WHERE username=$1 AND suspended_at IS NULL AND password_hash<>'!purging'")
            .bind(member).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?)
    } else {
        None
    };
    let n = sqlx::query(
        "INSERT INTO fed_room_identities(room,ik,dk,member,door,secrets,joined,uid)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING",
    )
    .bind(&room.id)
    .bind(ik)
    .bind(dk)
    .bind(member)
    .bind(door)
    .bind(sealed)
    .bind(i64::from(joined))
    .bind(uid)
    .execute(tx)
    .await?
    .rows_affected();
    if n != 1 {
        return Err(invalid());
    }
    Ok(())
}

pub(super) async fn append(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    local: bool,
    message: Option<i64>,
) -> Result<(), ApiError> {
    let row=sqlx::query("INSERT INTO fed_room_log(room,event,layer,wire,record,author,dev,seq,ch,message,local_event)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT DO NOTHING")
        .bind(&room.id).bind(&event.id).bind(event.field("L")).bind(&event.wire).bind(event.record.as_deref())
        .bind(event.field("a")).bind(event.field("dev")).bind(event.seq())
        .bind(event.value["c"]["ch"].as_str()).bind(message).bind(i64::from(local)).execute(tx).await?;
    if row.rows_affected() != 1 {
        return Err(invalid());
    }
    Ok(())
}

/// Validate and bind a message's files inside the same transaction as
/// its signed wire. This path serves migration and live writes alike.
pub(super) async fn append_content(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    local: bool,
    message: Option<i64>,
) -> Result<(), ApiError> {
    if event.field("L") == "c" && !matches!(event.field("t"), "redact" | "seal") {
        crate::fed::servers::capacity::room_store(
            state,
            tx,
            event.wire.len() + event.record.as_ref().map_or(0, Vec::len),
        )
        .await?;
    }
    append(tx, room, event, local, message).await?;
    if let Some(id) = message {
        Box::pin(files::record(state, tx, room, event, local, id)).await?;
    }
    Ok(())
}

pub(super) async fn replica(
    tx: &mut AnyConnection,
    id: &str,
    dk: Option<&str>,
) -> Result<engine::Replica, ApiError> {
    let acl = sqlx::query_as(
        "SELECT event,wire,record FROM fed_room_log WHERE room=$1 AND layer='a' ORDER BY position",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let mut replica = engine::Replica {
        room: id.into(),
        acl,
        chain: None,
        heads: Vec::new(),
    };
    if let Some(dev) = dk {
        replica.chain = chain_for(tx, id, dev).await?;
        replica.heads = sqlx::query_scalar(
            "SELECT event FROM fed_room_log WHERE room=$1 AND layer='c'
            ORDER BY position DESC LIMIT 1",
        )
        .bind(id)
        .fetch_all(tx)
        .await?;
    }
    Ok(replica)
}

pub(super) async fn chain_for(
    tx: &mut AnyConnection,
    id: &str,
    dev: &str,
) -> Result<Option<Chain>, ApiError> {
    let mut latest = None;
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT layer,event,seq FROM fed_room_log WHERE room=$1 AND dev=$2
          AND seq IN (SELECT MAX(seq) FROM fed_room_log WHERE room=$1 AND dev=$2 GROUP BY layer)",
    )
    .bind(id)
    .bind(dev)
    .fetch_all(&mut *tx)
    .await?;
    for (layer, event, seq) in rows {
        let chain = latest.get_or_insert(Chain {
            seq,
            aprev: None,
            cprev: None,
        });
        chain.seq = chain.seq.max(seq);
        if layer == "a" {
            chain.aprev = Some(event);
        } else {
            chain.cprev = Some(event);
        }
    }
    Ok(latest)
}

pub(super) async fn keys(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    ik: &str,
) -> Result<Keys, ApiError> {
    let door = here(state)?;
    let (sealed,name,dk,joined):(Vec<u8>,String,String,i64)=sqlx::query_as(
        "SELECT i.secrets,i.member,i.dk,i.joined FROM fed_room_identities i JOIN users u ON u.username=i.member AND u.uid=i.uid
         WHERE i.room=$1 AND i.ik=$2 AND i.door=$3 AND i.secrets IS NOT NULL
         AND u.suspended_at IS NULL AND u.password_hash<>'!purging'
         AND (i.ik<>$4 OR EXISTS(SELECT 1 FROM members m WHERE m.server=$5 AND m.username=i.member
             AND m.gate=0 AND m.is_admin=1 AND m.perms=0))")
        .bind(&room.id).bind(ik).bind(&door).bind(&room.owner).bind(&room.server)
        .fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    if joined != 0 && !room.local_home() {
        bindings::current(tx, room, &name, &door, ik, &dk).await?;
    }
    let opened = Keys::open(state, tx, &room.id, ik, sealed).await?;
    if opened.dk.id() != dk {
        return Err(invalid());
    }
    Ok(opened)
}

/// Remove the local projection and invalidate custody in the very same
/// transaction that ends the account's remote membership. An old account
/// name by itself must never recover keys or access.
pub(crate) async fn detach(
    tx: &mut AnyConnection,
    home: &str,
    original: &str,
    username: &str,
) -> sqlx::Result<()> {
    let rooms: Vec<(String, String)> = sqlx::query_as(
        "SELECT r.room,r.server FROM fed_rooms r JOIN fed_room_identities i ON i.room=r.room
         WHERE r.home=$1 AND r.host=$1 AND r.original=$2 AND i.member=$3 AND i.uid IS NOT NULL",
    )
    .bind(home)
    .bind(original)
    .bind(username)
    .fetch_all(&mut *tx)
    .await?;
    for (room, server) in rooms {
        db::lock_server(tx, &server).await?;
        sqlx::query(
            "UPDATE fed_room_identities SET secrets=NULL, joined=0 WHERE room=$1 AND member=$2",
        )
        .bind(&room)
        .bind(username)
        .execute(&mut *tx)
        .await?;
        // A future admission using the same local name must not inherit
        // the departed identity's exceptions, including on a stopped copy.
        sqlx::query(
            "DELETE FROM channel_perms WHERE subject=$2 AND channel_id IN
             (SELECT channel FROM fed_room_channels WHERE room=$1)",
        )
        .bind(&room)
        .bind(format!("u:{username}"))
        .execute(&mut *tx)
        .await?;
        let removed = sqlx::query("DELETE FROM members WHERE server=$1 AND username=$2")
            .bind(&server)
            .bind(username)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        db::shift_member_count(tx, &server, -(removed as i64)).await?;
        db::members::profiles::forget_departed(tx, &server, username).await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn sign(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    ik: &str,
    kind: &'static str,
    body: Value,
    message: Option<i64>,
    at: i64,
) -> Result<(), ApiError> {
    let body = match (kind, message) {
        ("msg", Some(id)) => Box::pin(files::outbound(state, tx, room, id, body)).await?,
        _ => body,
    };
    let keys = keys(state, tx, room, ik).await?;
    let replica = replica(tx, &room.id, Some(&keys.dk.id())).await?;
    let events = work(move || replica.sign(keys, kind, body, at)).await?;
    for mut event in events {
        if event.field("t") == "join" && !room.local_home() {
            bindings::attach(state, tx, room, &mut event).await?;
        }
        append_content(
            state,
            tx,
            room,
            &event,
            true,
            if event.field("t") == "msg" {
                message
            } else {
                None
            },
        )
        .await?;
    }
    Ok(())
}

// Check the live hosted membership independently of the historical ACL. A
// local legacy address containing @ is never a remote principal.
pub(super) async fn member(
    tx: &mut AnyConnection,
    server: &str,
    name: &str,
    at: i64,
) -> Result<(), ApiError> {
    sqlx::query(links!("SELECT 1 FROM members m WHERE m.server=$1 AND m.username=$2 AND m.gate=0
        AND NOT EXISTS(SELECT 1 FROM server_bans WHERE server=$1 AND username=$2 AND (expires_at IS NULL OR expires_at>$3))
        AND NOT EXISTS(SELECT 1 FROM member_timeouts WHERE server=$1 AND username=$2 AND until>$3)
        AND NOT EXISTS(SELECT 1 FROM links r JOIN fed_room_identities i ON i.room=r.room
            JOIN server_fed_hosts b ON b.server=r.server AND b.host=i.door AND b.list='ban'
            WHERE r.server=$1 AND r.state IN ('offered','joining','live') AND i.member=$2 AND i.joined=1)"))
        .bind(server).bind(name).bind(at).fetch_optional(tx).await?.ok_or_else(not_found)?;
    Ok(())
}

pub(super) async fn local_account(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
) -> Result<(), ApiError> {
    if !account(name) {
        return Err(not_found());
    }
    sqlx::query("SELECT 1 FROM users WHERE username=$1 AND suspended_at IS NULL AND password_hash<>'!purging'")
        .bind(name).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    if !room.local_home() {
        if !api::access_profiles::enabled_in(
            tx,
            name,
            rchat_access_policy::Switch::JoinRemoteServers,
            true,
        )
        .await?
        {
            return Err(not_found());
        }
        sqlx::query("SELECT 1 FROM fed_joined WHERE username=$1 AND host=$2 AND server=$3 AND state='active'")
            .bind(name).bind(&room.home).bind(&room.original).fetch_optional(tx).await?.ok_or_else(not_found)?;
    }
    Ok(())
}

pub(super) async fn plain_message(
    tx: &mut AnyConnection,
    channel: i64,
    id: i64,
    author: &str,
) -> Result<String, ApiError> {
    sqlx::query_scalar("SELECT content FROM messages WHERE id=$1 AND channel_id=$2 AND author=$3
        AND kind='user' AND (media_id IS NULL OR media_kind='server') AND webhook_id IS NULL AND webhook_embeds IS NULL
        AND fwd_author IS NULL AND expires_at IS NULL
        AND e2ee=0 AND body IS NULL")
        .bind(id).bind(channel).bind(author).fetch_optional(tx).await?.ok_or_else(unsupported)
}

/// Message references never cross instances as hosted integer ids.
pub(super) async fn message_body(
    tx: &mut AnyConnection,
    room: &Room,
    channel: i64,
    ch: &str,
    id: i64,
    actor: &str,
) -> Result<Value, ApiError> {
    let mut value = json!({"ch":ch,"body":plain_message(tx,channel,id,actor).await?});
    let (reply, root, mention): (Option<i64>, Option<i64>, i64) = sqlx::query_as(
        "SELECT reply_to,thread_root_id,reply_mention FROM messages WHERE id=$1 AND channel_id=$2",
    )
    .bind(id)
    .bind(channel)
    .fetch_one(&mut *tx)
    .await?;
    for (field, target) in [("thread", root), ("reply", reply)] {
        if let Some(target) = target {
            let (event,parent,author):(String,Option<i64>,String)=sqlx::query_as(
                "SELECT l.event,m.thread_root_id,m.author FROM fed_room_log l JOIN messages m ON m.id=l.message
                 WHERE l.room=$1 AND l.ch=$2 AND l.message=$3 AND m.channel_id=$4 AND m.kind='user'"
            ).bind(&room.id).bind(ch).bind(target).bind(channel).fetch_optional(&mut *tx).await?.ok_or_else(unsupported)?;
            if (field == "thread" && parent.is_some())
                || (field == "reply" && Some(target) != root && parent != root)
            {
                return Err(unsupported());
            }
            value[field] = json!(event);
            if field == "reply" && (mention == 0 || author == actor) {
                value["noping"] = json!(true);
            }
        }
    }
    Ok(value)
}

pub(super) fn unsupported() -> ApiError {
    unavailable(
        "The copies cannot apply the same settings, permissions or history. Check the sharing requirements for text channels, roles and posts.",
    )
}

enum Change<'a> {
    Post(bool),
    Edit(&'a str, bool),
    Redact,
}
async fn change(
    state: &AppState,
    tx: &mut AnyConnection,
    channel: i64,
    id: i64,
    actor: &str,
    change: Change<'_>,
) -> Result<(), ApiError> {
    let Some(server) = sqlx::query_scalar::<_, String>(
        "SELECT c.server FROM channels c WHERE c.id=$1 AND EXISTS(SELECT 1 FROM fed_rooms r WHERE r.server=c.server)"
    )
        .bind(channel)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(());
    };
    db::lock_server(tx, &server).await?;
    let Some((room_id,peer,status,home,original,owner,ch))=sqlx::query_as::<_,(String,String,String,String,String,String,Option<String>)>(
        links!("SELECT r.room,l.host,l.state,r.home,r.original,r.owner_ik,k.ch FROM links l
         JOIN fed_rooms r ON l.room=r.room LEFT JOIN fed_room_channels k ON k.room=r.room AND k.channel=$1
         WHERE l.server=$2 AND (l.state IN ('offered','joining','live') OR (l.home=l.host AND l.state IN ('stopped','leaving')))
         LIMIT 1"))
        .bind(channel).bind(&server).fetch_optional(&mut *tx).await? else {return Ok(());};
    if matches!(status.as_str(), "stopped" | "leaving") {
        return Err(unavailable("This copy is read-only."));
    }
    let ch = ch.ok_or_else(unsupported)?;
    let room = Room {
        id: room_id,
        server,
        home,
        original,
        peer,
        owner,
    };
    sharing::supported(tx, &room.server).await?;
    roles::check(tx, &room).await?;
    member(tx, &room.server, actor, state.clock.unix()).await?;
    local_account(tx, &room, actor).await?;
    let ik:String=sqlx::query_scalar("SELECT ik FROM fed_room_identities WHERE room=$1 AND member=$2 AND joined=1 AND secrets IS NOT NULL")
        .bind(&room.id).bind(actor).fetch_optional(&mut *tx).await?
        .ok_or_else(||unavailable("This account has no confirmed identity on this copy."))?;
    let (kind, body) = match change {
        Change::Post(true) => (
            "msg",
            message_body(tx, &room, channel, &ch, id, actor).await?,
        ),
        Change::Post(false) | Change::Edit(_, false) => return Err(unsupported()),
        Change::Edit(_, true) | Change::Redact => {
            let (target, author): (String, String) = sqlx::query_as(
                "SELECT event,author FROM fed_room_log WHERE room=$1 AND message=$2 AND ch=$3",
            )
            .bind(&room.id)
            .bind(id)
            .bind(&ch)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(unsupported)?;
            match change {
                Change::Edit(text, _) if ik == author => {
                    ("edit", json!({"ch":ch,"target":target,"body":text}))
                }
                Change::Redact => {
                    roles::allow_redaction(tx, &room, &ik, &author, &ch).await?;
                    ("redact", json!({"ch":ch,"target":target}))
                }
                _ => return Err(not_found()),
            }
        }
    };
    let at = state.clock.unix() * 1000;
    sign(state, tx, &room, &ik, kind, body, Some(id), at).await?;
    if kind == "redact" {
        Box::pin(roles::seal(state, tx, &room, &ik, at)).await?;
    }
    Ok(())
}

pub(crate) async fn post(
    state: &AppState,
    tx: &mut AnyConnection,
    channel: i64,
    id: i64,
    actor: &str,
    plain: bool,
) -> Result<(), ApiError> {
    change(state, tx, channel, id, actor, Change::Post(plain)).await
}
pub(crate) async fn edit(
    state: &AppState,
    tx: &mut AnyConnection,
    channel: i64,
    id: i64,
    actor: &str,
    text: &str,
    plain: bool,
) -> Result<(), ApiError> {
    change(state, tx, channel, id, actor, Change::Edit(text, plain)).await
}
pub(crate) async fn redact(
    state: &AppState,
    tx: &mut AnyConnection,
    channel: i64,
    id: i64,
    actor: &str,
) -> Result<(), ApiError> {
    change(state, tx, channel, id, actor, Change::Redact).await
}
