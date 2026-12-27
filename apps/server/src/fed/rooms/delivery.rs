//! A lease prevents concurrent workers from flooding a link. The cursor is
//! advanced independently and only on acknowledgement, so crashing after a
//! successful RPC replays exactly the same canonical bytes.
use super::holders::Link;
use super::protocol::{CUSTODY, HEADS, LEAVE, OFFER, PUSH};
use super::*;
use futures_util::{StreamExt, stream};

pub(super) async fn call<R: Message + Default + Ranged>(
    state: &AppState,
    peer: &Origin,
    method: &str,
    request: impl Message,
) -> Result<R, ApiError> {
    if request.encoded_len() > BODY || !allowed(&state.db, peer, Dir::Out).await? {
        return Err(not_found());
    }
    let raw = outgoing::call(state, peer, method, request.encode_to_vec(), BODY)
        .await
        .map_err(|_| unavailable("The partner is unavailable."))?;
    pb::decode_ranged(&raw, BODY).map_err(|_| invalid())
}

pub(super) async fn offer_for(db: &Db, link: &Link) -> Result<pb::OfferRequest, ApiError> {
    let row = sqlx::query(links!(
        "SELECT r.checkpoint,(SELECT wire FROM fed_room_log WHERE room=$1 AND event=$1),
        (SELECT COUNT(*) FROM fed_room_log WHERE room=$1 AND position<=r.checkpoint_end AND layer='a'),
        (SELECT COUNT(*) FROM members WHERE server=r.server),
        (SELECT SUM(LENGTH(wire)) FROM fed_room_log WHERE room=$1),p.invitation
        FROM fed_rooms r JOIN links l ON l.room=r.room
        LEFT JOIN fed_room_peers p ON p.room=l.room AND p.host=l.host
        WHERE r.room=$1 AND l.host=$2 AND l.state='offered'"
    ))
    .bind(&link.id).bind(&link.host)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    let checkpoint: Vec<u8> = row.try_get(0)?;
    let invitation: Option<Vec<u8>> = row.try_get(5)?;
    let genesis: Vec<u8> = row.try_get(1)?;
    let server = history::offer(holders::transfer(checkpoint, invitation)?, genesis.len())?;
    Ok(pb::OfferRequest {
        room: id_bytes(&link.id)?,
        genesis,
        server,
        acl_events: row.try_get::<i64, _>(2)? as u32,
        members: row.try_get::<i64, _>(3)? as u32,
        bytes_estimate: row.try_get::<i64, _>(4)? as u64,
    })
}

pub(super) async fn offered(
    db: &Db,
    link: &Link,
    accepted: bool,
    now: i64,
) -> Result<(), ApiError> {
    let mut tx = db::begin_write(db).await?;
    holders::lock_server(&mut tx, &link.id).await?;
    if accepted {
        sqlx::query(link.sql("UPDATE {link} SET state='joining',reason=NULL,attempts=0,last_ok=$3,next_at=0 WHERE room=$1 AND host=$2 AND state='offered'"))
            .bind(&link.id).bind(&link.host).bind(now).execute(&mut *tx).await?;
    } else {
        sqlx::query(link.sql("UPDATE {link} SET state='refused',reason='The other instance declined this server.' WHERE room=$1 AND host=$2 AND state='offered'"))
            .bind(&link.id).bind(&link.host).execute(&mut *tx).await?;
        holders::erase_if_idle(&mut tx, &link.id, now).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn proposal(
    state: &AppState,
    id: &str,
    peer: &Origin,
) -> Result<Option<pb::CustodyRequest>, ApiError> {
    let data:Option<(String,String,String)>=sqlx::query_as("SELECT i.member,i.ik,i.dk FROM fed_room_identities i
        JOIN fed_rooms r ON r.room=i.room JOIN fed_joined j ON j.host=r.home AND j.server=r.original AND j.username=i.member
        JOIN users u ON u.username=i.member AND u.uid=i.uid WHERE i.room=$1 AND i.secrets IS NOT NULL AND i.joined=0
        AND j.state='active' AND u.suspended_at IS NULL AND r.home=$2 AND r.host=$2 AND r.state IN ('joining','live')
        ORDER BY i.member LIMIT 1")
        .bind(id).bind(peer.authority()).fetch_optional(&state.db).await?;
    let Some((name, ik, dk)) = data else {
        return Ok(None);
    };
    super::super::servers::permitted(&state.db, peer, rchat_fed::servers::JOIN, Dir::Out).await?;
    if !api::access_profiles::policy_for(&state.db, &name)
        .await?
        .enabled(rchat_access_policy::Switch::JoinRemoteServers)
    {
        return Err(not_found());
    }
    let mut tx = db::begin_write(&state.db).await?;
    let room = lock(&mut tx, id, peer.authority()).await?;
    local_account(&mut tx, &room, &name).await?;
    let door = here(state)?;
    let binding = bindings::enrollment(&mut tx, &room, &name, &door, &ik, &dk).await?;
    let keys = keys(state, &mut tx, &room, &ik).await?;
    if keys.dk.id() != dk {
        return Err(invalid());
    }
    let sig = work(move || bindings::proof(&keys, &binding)).await?;
    tx.commit().await?;
    Ok(Some(pb::CustodyRequest {
        room: id_bytes(id)?,
        step: pb::CustodyStep::Propose as i32,
        ik: id_bytes(&ik)?,
        sig,
        keys: serde_json::to_vec(&json!({"account":name,"dk":dk})).map_err(ApiError::internal)?,
        ..Default::default()
    }))
}

pub(super) struct Batch {
    pub request: pb::RoomsServicePushRequest,
    pub ids: Vec<Vec<u8>>,
    pub through: i64,
}
// Fan out original admitted wires at the home. A copy pushes only events
// it signed, and a sender never receives its own events back.
macro_rules! outbound {
    ($tail:literal) => {
        concat!(
            " FROM fed_room_log e JOIN fed_room_identities i ON i.room=e.room AND i.ik=e.author
          JOIN fed_rooms r ON r.room=e.room WHERE e.room=$1 AND
          (e.local_event=1 OR (r.home<>$2 AND i.door<>$2)) ",
            $tail
        )
    };
}

pub(super) async fn batch_for(db: &Db, link: &Link, sent: i64) -> Result<Batch, ApiError> {
    let id = &link.id;
    let rows:Vec<(i64,String,Vec<u8>)>=sqlx::query_as(link.sql(concat!(
        "SELECT e.position,e.event,e.wire",
        outbound!("AND e.position>$3 AND EXISTS(
            SELECT 1 FROM {link} WHERE room=$1 AND host=$2 AND sent=$3 AND state IN ('joining','live'))
            ORDER BY e.position LIMIT 64")
    ))).bind(id).bind(&link.host).bind(sent).fetch_all(db).await?;
    let mut batch = Batch {
        request: pb::RoomsServicePushRequest {
            room: id_bytes(id)?,
            events: Vec::new(),
        },
        ids: Vec::new(),
        through: sent,
    };
    let mut bytes = 64;
    for (position, event, wire) in rows {
        bytes += wire.len() + 8;
        if bytes > BODY {
            break;
        }
        batch.request.events.push(wire);
        batch.ids.push(id_bytes(&event)?);
        batch.through = position;
    }
    Ok(batch)
}

pub(super) async fn ack_for(
    db: &Db,
    link: &Link,
    sent: i64,
    through: i64,
    ids: &[Vec<u8>],
    reply: pb::RoomsServicePushResponse,
    now: i64,
) -> Result<(), ApiError> {
    if ids.is_empty()
        || through <= sent
        || !reply.found
        || !reply.refused.is_empty()
        || !reply.later.is_empty()
        || reply.stored != ids
    {
        return Err(unavailable(
            "The partner has not accepted every pending event.",
        ));
    }
    advance(db, link, sent, through, now).await
}

async fn advance(db: &Db, link: &Link, sent: i64, through: i64, now: i64) -> Result<(), ApiError> {
    let status: String = sqlx::query_scalar(link.sql(concat!(
        "UPDATE {link} SET sent=$4,reason=NULL,attempts=0,next_at=0,last_ok=$5,
        state=CASE WHEN EXISTS(SELECT 1",
        outbound!("AND e.position>$4"),
        ") THEN state ELSE 'live' END
        WHERE room=$1 AND host=$2 AND sent=$3 AND state IN ('joining','live') RETURNING state"
    )))
    .bind(&link.id)
    .bind(&link.host)
    .bind(sent)
    .bind(through)
    .bind(now)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    if status == "joining" {
        let (delivered, total): (i64, i64) = sqlx::query_as(concat!(
            "SELECT COUNT(CASE WHEN e.position<=$3 THEN 1 END),COUNT(*)",
            outbound!("AND e.position>r.checkpoint_end")
        ))
        .bind(&link.id)
        .bind(&link.host)
        .bind(through)
        .fetch_one(db)
        .await?;
        // Never overwrite a later lease's error or the next acknowledgement.
        sqlx::query(link.sql("UPDATE {link} SET reason=$4 WHERE room=$1 AND host=$2 AND sent=$3 AND state='joining' AND attempts=0 AND reason IS NULL"))
            .bind(&link.id).bind(&link.host).bind(through)
            .bind(format!("{delivered} of {total} signed changes delivered.")).execute(db).await?;
    }
    Ok(())
}

async fn outgoing_heads(db: &Db, link: &Link, sent: i64) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as(concat!(
        "SELECT layer,event FROM fed_room_log WHERE room=$1 AND position IN
        (SELECT MAX(e.position)",
        outbound!("AND e.position <= $3 GROUP BY e.dev,e.layer)"),
    ))
    .bind(&link.id)
    .bind(&link.host)
    .bind(sent)
    .fetch_all(db)
    .await
}

async fn compare_heads(
    state: &AppState,
    link: &Link,
    peer: &Origin,
    sent: i64,
) -> Result<pb::HeadsResponse, ApiError> {
    let heads = outgoing_heads(&state.db, link, sent).await?;
    let mut answer = pb::HeadsResponse::default();
    let mut offset = 0;
    loop {
        let mut request = pb::HeadsRequest {
            room: id_bytes(&link.id)?,
            ..Default::default()
        };
        let end = (offset + EVENTS).min(heads.len());
        for (layer, event) in &heads[offset..end] {
            if layer == "a" {
                request.acl.push(id_bytes(event)?);
            } else {
                request.content.push(id_bytes(event)?);
            }
        }
        let page: pb::HeadsResponse = call(state, peer, HEADS, request).await?;
        if !page.found {
            return Err(unavailable("Waiting for the partner to finish joining."));
        }
        answer.found = true;
        answer.acl.extend(page.acl);
        answer.content.extend(page.content);
        if end == heads.len() {
            return Ok(answer);
        }
        offset = end;
    }
}

/// An honest holder can restore a backup older than our last successful
/// push. Compare every device we deliver to this particular holder,
/// including forwarded devices. A mismatch only rewinds its cursor, never
/// advances it. The receiver will recognise any overlap byte for byte.
pub(super) async fn reconcile_for(
    db: &Db,
    link: &Link,
    sent: i64,
    reply: pb::HeadsResponse,
    now: i64,
) -> Result<(), ApiError> {
    if !reply.found {
        return Err(unavailable("Waiting for the partner to finish joining."));
    }
    let local = outgoing_heads(db, link, sent).await?;
    let acl: std::collections::HashSet<_> = reply.acl.into_iter().collect();
    let content: std::collections::HashSet<_> = reply.content.into_iter().collect();
    for (layer, event) in local {
        let remote = if layer == "a" { &acl } else { &content };
        if !remote.contains(&id_bytes(&event)?) {
            sqlx::query(link.sql("UPDATE {link} SET state='joining',sent=(SELECT checkpoint_end FROM fed_rooms WHERE room=$1),
                reason='Catching up with the other copy.',next_at=0
                WHERE room=$1 AND host=$2 AND sent=$3 AND state IN ('joining','live')"))
                .bind(&link.id).bind(&link.host).bind(sent).execute(db).await?;
            return Ok(());
        }
    }
    sqlx::query(link.sql(concat!(
        "UPDATE {link} SET state='live',last_ok=$4,attempts=0,reason=NULL,next_at=$4+2
        WHERE room=$1 AND host=$2 AND sent=$3 AND state IN ('joining','live')
        AND NOT EXISTS(SELECT 1",
        outbound!("AND e.position>$3)"),
    )))
    .bind(&link.id)
    .bind(&link.host)
    .bind(sent)
    .bind(now)
    .execute(db)
    .await?;
    Ok(())
}

async fn exchange(
    state: &AppState,
    link: &Link,
    peer: &Origin,
    status: &str,
    sent: i64,
) -> Result<(), ApiError> {
    let id = &link.id;
    let db = &state.db;
    let now = state.clock.unix();
    if status == "offered" {
        let request = offer_for(db, link).await?;
        let reply: pb::OfferResponse = call(state, peer, OFFER, request).await?;
        return offered(db, link, reply.accepted, now).await;
    }
    if status == "leaving" {
        let reply: pb::RoomsServiceLeaveResponse = call(
            state,
            peer,
            LEAVE,
            pb::RoomsServiceLeaveRequest {
                room: id_bytes(id)?,
                why: pb::LeaveReason::Stopped as i32,
            },
        )
        .await?;
        if !reply.found {
            return Err(unavailable(
                "The partner has not confirmed it stopped holding this server.",
            ));
        }
        sqlx::query(link.sql("UPDATE {link} SET state='stopped',last_ok=$3,reason=NULL WHERE room=$1 AND host=$2 AND state='leaving'"))
            .bind(id).bind(&link.host).bind(now).execute(db).await?;
        return Ok(());
    }
    let batch = batch_for(db, link, sent).await?;
    if let Some(wire) = batch.request.events.first() {
        let first = Event::parse(wire.clone())?;
        if first.field("t") == "join"
            && first.field("L") == "a"
            && first.value["door"]["sig"].is_string()
            && let Some(position) = sqlx::query_scalar::<_, i64>(
                "SELECT l.position FROM fed_room_log l JOIN fed_rooms r ON r.room=l.room
                 JOIN fed_room_identities i ON i.room=l.room AND i.ik=l.author AND i.dk=l.dev
                 WHERE l.room=$1 AND r.home=$2 AND r.host=$2 AND r.state IN ('joining','live')
                 AND l.local_event=1 AND l.event=$3 AND l.position>$4 AND r.sent=$4
                 AND i.secrets IS NOT NULL AND i.joined=1",
            )
            .bind(id)
            .bind(&link.host)
            .bind(&first.id)
            .bind(sent)
            .fetch_optional(db)
            .await?
        {
            let request = pb::CustodyRequest {
                room: id_bytes(id)?,
                ik: id_bytes(first.field("a"))?,
                step: pb::CustodyStep::Confirm as i32,
                record: first.wire.clone(),
                ..Default::default()
            };
            let receipt = call(state, peer, CUSTODY, request).await?;
            bindings::confirmed(state, id, peer, &first, receipt).await?;
            // Only this join was confirmed, not the rest of the batch.
            return advance(db, link, sent, position, now).await;
        }
        let reply: pb::RoomsServicePushResponse = call(state, peer, PUSH, batch.request).await?;
        if reply.found && (!reply.later.is_empty() || !reply.refused.is_empty()) {
            // An earlier backup may be missing the predecessor of a
            // pending write. Reconcile even while this batch is blocked.
            let heads = compare_heads(state, link, peer, sent).await?;
            reconcile_for(db, link, sent, heads, now).await?;
        }
        return ack_for(db, link, sent, batch.through, &batch.ids, reply, now).await;
    }
    if !allowed(db, peer, Dir::Out).await? {
        return Err(not_found());
    }
    bindings::introduce(state, id).await?;
    sharing::pending_member(state, id, peer).await?;
    if let Some(request) = proposal(state, id, peer).await? {
        let reply: pb::CustodyResponse = call(state, peer, CUSTODY, request).await?;
        if !reply.found {
            return Err(unavailable(
                "The home instance could not confirm this membership.",
            ));
        }
    } else if status == "joining"
        || sqlx::query(
            link.sql("SELECT 1 FROM {link} WHERE room=$1 AND host=$2 AND COALESCE(last_ok,0)<=$3"),
        )
        .bind(id)
        .bind(&link.host)
        .bind(now - 60)
        .fetch_optional(db)
        .await?
        .is_some()
    {
        let reply = compare_heads(state, link, peer, sent).await?;
        return reconcile_for(db, link, sent, reply, now).await;
    }
    sqlx::query(link.sql("UPDATE {link} SET attempts=0,reason=NULL,next_at=$3 WHERE room=$1 AND host=$2 AND state IN ('joining','live')"))
        .bind(id).bind(&link.host).bind(now+2).execute(db).await?;
    Ok(())
}

async fn run(state: &AppState, link: Link, now: i64) -> Result<(), ApiError> {
    let row: Option<(String, i64, i64)> = sqlx::query_as(link.sql(
        "UPDATE {link} SET next_at=$4 WHERE room=$1 AND host=$2 AND next_at<=$3
        AND state IN ('offered','joining','live','leaving') RETURNING state,sent,attempts",
    ))
    .bind(&link.id)
    .bind(&link.host)
    .bind(now)
    .bind(now + 90)
    .fetch_optional(&state.db)
    .await?;
    let Some((status, sent, attempts)) = row else {
        return Ok(());
    };
    let peer = peers::origin(&link.host).ok_or_else(invalid)?;
    if let Err(error) = Box::pin(exchange(state, &link, &peer, &status, sent)).await {
        let wait = (2_i64 << attempts.clamp(0, 8)).min(300);
        sqlx::query(link.sql("UPDATE {link} SET attempts=attempts+1,reason='Sync paused. Retrying.',next_at=$4 WHERE room=$1 AND host=$2 AND state=$3 AND next_at=$5"))
            .bind(&link.id).bind(&link.host).bind(&status).bind(state.clock.unix()+wait).bind(now+90).execute(&state.db).await?;
        if error.failed() {
            return Err(error);
        }
    }
    Ok(())
}

pub(crate) async fn sync(state: &AppState) -> Result<(), ApiError> {
    let now = state.clock.unix();
    history::expire(&state.db, now).await?;
    let jobs = stream::iter(Link::due(&state.db, now).await?)
        .map(|link| run(state, link, now))
        .buffer_unordered(4);
    for result in jobs.collect::<Vec<_>>().await {
        result?;
    }
    Ok(())
}

// The two-holder tests address the original link by room id.
#[cfg(test)]
async fn first(db: &Db, id: &str) -> Result<Link, ApiError> {
    let host: String = sqlx::query_scalar("SELECT host FROM fed_rooms WHERE room=$1")
        .bind(id)
        .fetch_one(db)
        .await?;
    Link::get(&mut *db.acquire().await?, id, &host).await
}
#[cfg(test)]
pub(super) async fn offer(db: &Db, id: &str) -> Result<pb::OfferRequest, ApiError> {
    offer_for(db, &first(db, id).await?).await
}
#[cfg(test)]
pub(super) async fn batch(db: &Db, id: &str, sent: i64) -> Result<Batch, ApiError> {
    batch_for(db, &first(db, id).await?, sent).await
}
#[cfg(test)]
pub(super) async fn ack(
    db: &Db,
    id: &str,
    sent: i64,
    through: i64,
    ids: &[Vec<u8>],
    reply: pb::RoomsServicePushResponse,
    now: i64,
) -> Result<(), ApiError> {
    ack_for(db, &first(db, id).await?, sent, through, ids, reply, now).await
}
#[cfg(test)]
pub(super) async fn reconcile(
    db: &Db,
    id: &str,
    sent: i64,
    reply: pb::HeadsResponse,
    now: i64,
) -> Result<(), ApiError> {
    reconcile_for(db, &first(db, id).await?, sent, reply, now).await
}
