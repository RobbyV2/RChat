//! Transport strikes are for malformed protobuf only. Refusing a signed room
//! event is a room-level decision and never a complaint against its courier.
use super::files::file;
use super::*;
use crate::fed::servers::capacity;

fn answer<T: Message>(value: T) -> Response {
    if value.encoded_len() > BODY {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    (
        [(header::CONTENT_TYPE, "application/proto")],
        value.encode_to_vec(),
    )
        .into_response()
}

macro_rules! methods {
    ($(($method:ident, $name:literal, $handler:ident, $request:ident, $response:ident)),* $(,)?) => {
        $(pub(super) const $method: &str = concat!("/rchat.fed.v1.RoomsService/", $name);)*

        pub(crate) fn protocol_routes() -> Router<AppState> {
            Router::new()$(.route(&format!("/fed{}", $method), rpc(
                |State(state): State<AppState>, headers: HeaderMap, body: Bytes| async move {
                    let peer = match incoming::authorize(&state, &headers, &body, $method).await {
                        Ok(peer) => peer,
                        Err(response) => return response,
                    };
                    let req = match pb::decode_ranged::<pb::$request>(&body, BODY) {
                        Ok(req) => req,
                        Err(_) => return incoming::invalid(&state, &peer, &headers, $method).await,
                    };
                    match allowed(&state.db, &peer, Dir::In).await {
                        Ok(true) => {}
                        Ok(false) => return answer(pb::$response::default()),
                        Err(e) => return e.into_response(),
                    }
                    match Box::pin($handler(&state, &peer, req)).await {
                        Ok(reply) => answer(reply),
                        Err(e) if e.status() == StatusCode::NOT_FOUND => answer(pb::$response::default()),
                        Err(e) => e.into_response(),
                    }
                }
            )))*
        }
    };
}

methods!(
    (OFFER, "Offer", offer, OfferRequest, OfferResponse),
    (
        PUSH,
        "Push",
        push,
        RoomsServicePushRequest,
        RoomsServicePushResponse
    ),
    (HEADS, "Heads", heads, HeadsRequest, HeadsResponse),
    (WANT, "Want", want, WantRequest, WantResponse),
    (CONTENT, "Content", content, ContentRequest, ContentResponse),
    (FILE, "File", file, FileRequest, FileResponse),
    (
        CHECKPOINT,
        "Checkpoint",
        checkpoint,
        CheckpointRequest,
        CheckpointResponse
    ),
    (CUSTODY, "Custody", custody, CustodyRequest, CustodyResponse),
    (
        LEAVE,
        "Leave",
        leave,
        RoomsServiceLeaveRequest,
        RoomsServiceLeaveResponse
    ),
);

pub(super) async fn offer(
    state: &AppState,
    peer: &Origin,
    req: pb::OfferRequest,
) -> Result<pb::OfferResponse, ApiError> {
    let weight = req
        .acl_events
        .min(state.limits.fed_room_events_per_minute)
        .min(EVENTS as u32);
    capacity::room_events(state, peer, &req.room, weight as usize).await?;
    match sharing::accept(state, peer, req).await {
        Ok(()) => Ok(pb::OfferResponse {
            accepted: true,
            reason: String::new(),
        }),
        Err(e) if e.failed() => Err(e),
        Err(_) => Ok(pb::OfferResponse {
            accepted: false,
            reason: "cannot_hold".into(),
        }),
    }
}

pub(super) async fn enrolled(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    peer: &Origin,
    username: &str,
) -> Result<String, ApiError> {
    if !room.local_home() || !account(username) {
        return Err(not_found());
    }
    let name = format!("{username}@{}", peer.authority());
    sqlx::query(
        "SELECT 1 FROM fed_people WHERE name=$1 AND host=$2 AND username=$3 AND gone_at IS NULL
        AND NOT EXISTS(SELECT 1 FROM users WHERE username=$1)",
    )
    .bind(&name)
    .bind(peer.authority())
    .bind(username)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    member(tx, &room.server, &name, state.clock.unix()).await?;
    super::super::servers::membership(tx, &room.server, peer)
        .await?
        .check(
            peer,
            state.limits.fed_remote_members_per_server,
            0,
            rchat_fed::servers::Status::Member,
        )
        .map_err(|_| not_found())?;
    Ok(name)
}

/// A local account with an existing relay membership asks to use its own
/// door. No seed, account flag or role crosses either direction. The add is
/// delivered through the same persistent log as every other ACL change.
pub(super) async fn custody(
    state: &AppState,
    peer: &Origin,
    req: pb::CustodyRequest,
) -> Result<pb::CustodyResponse, ApiError> {
    super::super::servers::permitted(&state.db, peer, rchat_fed::servers::JOIN, Dir::In).await?;
    if req.step() == pb::CustodyStep::Confirm {
        let id = b64u(&req.room);
        if !req.keys.is_empty() || !req.sig.is_empty() || !connected(&state.db, &id, peer).await? {
            return Err(not_found());
        }
        capacity::room_events(state, peer, &req.room, 1).await?;
        let event = Event::parse(req.record)?;
        if event.field("L") != "a"
            || event.field("t") != "join"
            || event.field("a") != b64u(&req.ik)
            || !event.value["door"]["sig"].is_string()
        {
            return Err(not_found());
        }
        let settings = Settings::cached(&state.db).await;
        let proof = Event::parse(event.wire.clone())?;
        Box::pin(project::receive(state, peer, &id, event, &settings)).await?;
        // A duplicate receipt must never re-authorize a departed identity.
        let mut tx = db::begin_write(&state.db).await?;
        let room = lock(&mut tx, &id, peer.authority()).await?;
        let name: String = sqlx::query_scalar(
            "SELECT member FROM fed_room_identities WHERE room=$1 AND ik=$2 AND dk=$3
             AND door=$4 AND joined=1 AND uid IS NULL AND secrets IS NULL",
        )
        .bind(&id)
        .bind(proof.field("a"))
        .bind(proof.field("dev"))
        .bind(peer.authority())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
        let account = name
            .strip_suffix(&format!("@{}", peer.authority()))
            .ok_or_else(not_found)?;
        if enrolled(state, &mut tx, &room, peer, account).await? != name {
            return Err(not_found());
        }
        bindings::current(
            &mut tx,
            &room,
            account,
            &room.peer,
            proof.field("a"),
            proof.field("dev"),
        )
        .await?;
        let response = bindings::confirm(state, &id, peer.authority(), &proof)?;
        tx.commit().await?;
        return Ok(response);
    }
    if req.step() != pb::CustodyStep::Propose || req.sig.is_empty() || !req.record.is_empty() {
        return Err(not_found());
    }
    let data: Value = serde_json::from_slice(&req.keys).map_err(|_| not_found())?;
    let account = data["account"].as_str().ok_or_else(not_found)?;
    let dk = data["dk"].as_str().ok_or_else(not_found)?;
    let ik = b64u(&req.ik);
    let mut tx = db::begin_write(&state.db).await?;
    let room = lock(&mut tx, &b64u(&req.room), peer.authority()).await?;
    sharing::supported(&mut tx, &room.server).await?;
    roles::check(&mut tx, &room).await?;
    let name = enrolled(state, &mut tx, &room, peer, account).await?;
    let binding = bindings::enrollment(&mut tx, &room, account, &room.peer, &ik, dk).await?;
    bindings::verify_proof(&ik, dk, &binding, &req.sig)?;
    let existing: Option<(String, String, i64)> =
        sqlx::query_as("SELECT ik,dk,joined FROM fed_room_identities WHERE room=$1 AND member=$2")
            .bind(&room.id)
            .bind(&name)
            .fetch_optional(&mut *tx)
            .await?;
    if existing
        .as_ref()
        .is_some_and(|(prior, dev, _)| *prior == ik && dev == dk)
    {
        bindings::current(&mut tx, &room, account, &room.peer, &ik, dk).await?;
    } else {
        if existing.is_some() {
            admission::retire(&mut tx, &room, &name).await?;
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM fed_room_identities WHERE room=$1 AND member NOT LIKE '%@'",
        )
        .bind(&room.id)
        .fetch_one(&mut *tx)
        .await?;
        if count >= sharing::member_limit(state) as i64 {
            return Err(not_found());
        }
        identity(&mut tx, &room, &name, &room.peer, &ik, dk, None, false).await?;
        bindings::register(&mut tx, &room, &ik, &binding).await?;
        sign(
            state,
            &mut tx,
            &room,
            &room.owner,
            "add",
            json!({"to":ik,"dk":dk,"account":account,"host":room.peer,"seat":binding}),
            None,
            state.clock.unix() * 1000,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(pb::CustodyResponse {
        found: true,
        ..Default::default()
    })
}

pub(super) async fn push(
    state: &AppState,
    peer: &Origin,
    req: pb::RoomsServicePushRequest,
) -> Result<pb::RoomsServicePushResponse, ApiError> {
    capacity::room_events(state, peer, &req.room, req.events.len()).await?;
    let id = b64u(&req.room);
    if connected(&state.db, &id, peer).await? {
        super::super::servers::permitted(&state.db, peer, rchat_fed::servers::JOIN, Dir::In)
            .await?;
    }
    let settings = Settings::cached(&state.db).await;
    let mut out = pb::RoomsServicePushResponse {
        found: true,
        ..Default::default()
    };
    for wire in req.events {
        let Ok(event) = Event::parse(wire) else {
            // No usable id exists. In particular, do not acknowledge a
            // whole batch just because all *parseable* entries succeeded.
            return Err(invalid());
        };
        let key = id_bytes(&event.id)?;
        match Box::pin(super::project::receive(state, peer, &id, event, &settings)).await {
            Ok(()) => out.stored.push(key),
            Err(e) if e.failed() => return Err(e),
            Err(e) if e.status() == StatusCode::CONFLICT => out.later.push(key),
            Err(_) => out.refused.push(key),
        }
    }
    Ok(out)
}

/// Returns whether we are the home and the caller is the member's door.
async fn connected(db: &Db, id: &str, peer: &Origin) -> Result<bool, ApiError> {
    let home: String = sqlx::query_scalar(links!(
        "SELECT home FROM links WHERE room=$1 AND host=$2 AND state IN ('joining','live')"
    ))
    .bind(id)
    .bind(peer.authority())
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    Ok(home != peer.authority())
}

pub(super) async fn heads(
    state: &AppState,
    peer: &Origin,
    req: pb::HeadsRequest,
) -> Result<pb::HeadsResponse, ApiError> {
    let id = b64u(&req.room);
    connected(&state.db, &id, peer).await?;
    let mut result = pb::HeadsResponse {
        found: true,
        acl_count: sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM fed_room_log WHERE room=$1 AND layer='a'",
        )
        .bind(&id)
        .fetch_one(&state.db)
        .await? as u64,
        ..Default::default()
    };
    if !req.acl.is_empty() || !req.content.is_empty() {
        // A large roster can have more device heads than one RPC holds.
        // Reply to each bounded page with precisely the matching heads.
        for (layer, ids) in [("a", req.acl), ("c", req.content)] {
            if ids.is_empty() {
                continue;
            }
            let sql=sqlx::AssertSqlSafe(format!(links!(
                "SELECT l.event FROM fed_room_log l JOIN links r ON r.room=l.room
                 WHERE l.room=$1 AND r.host=$2 AND r.state IN ('joining','live')
                   AND l.layer=$3 AND l.event IN ({})
                   AND NOT EXISTS(SELECT 1 FROM fed_room_log n WHERE n.room=l.room AND n.layer=l.layer
                     AND n.dev=l.dev AND n.seq>l.seq)"
            ),api::placeholders(4,ids.len())));
            let mut query = sqlx::query_scalar::<_, String>(sql)
                .bind(&id)
                .bind(peer.authority())
                .bind(layer);
            for event in ids {
                query = query.bind(b64u(&event));
            }
            let target = if layer == "a" {
                &mut result.acl
            } else {
                &mut result.content
            };
            for event in query.fetch_all(&state.db).await? {
                target.push(id_bytes(&event)?);
            }
        }
    } else {
        for layer in ["a", "c"] {
            let heads:Vec<String>=sqlx::query_scalar(links!("SELECT l.event FROM fed_room_log l
                JOIN links r ON r.room=l.room WHERE l.room=$1 AND r.host=$2 AND r.state IN ('joining','live')
                AND l.layer=$3 AND l.position IN (SELECT MAX(position) FROM fed_room_log WHERE room=$1 AND layer=$3 GROUP BY dev)
                ORDER BY l.position DESC LIMIT $4"
            )).bind(&id).bind(peer.authority()).bind(layer).bind(EVENTS as i64).fetch_all(&state.db).await?;
            let target = if layer == "a" {
                &mut result.acl
            } else {
                &mut result.content
            };
            for event in heads {
                target.push(id_bytes(&event)?);
            }
        }
    }
    Ok(result)
}

pub(super) async fn want(
    state: &AppState,
    peer: &Origin,
    req: pb::WantRequest,
) -> Result<pb::WantResponse, ApiError> {
    capacity::room_events(state, peer, &req.room, req.ids.len()).await?;
    let id = b64u(&req.room);
    connected(&state.db, &id, peer).await?;
    let mut out = pb::WantResponse {
        found: true,
        ..Default::default()
    };
    let mut bytes = 64;
    for event in req.ids {
        let item: Option<Vec<u8>> = sqlx::query_scalar(links!(
            "SELECT l.wire FROM fed_room_log l JOIN links r ON r.room=l.room
            WHERE l.room=$1 AND l.event=$2 AND r.host=$3 AND r.state IN ('joining','live')"
        ))
        .bind(&id)
        .bind(b64u(&event))
        .bind(peer.authority())
        .fetch_optional(&state.db)
        .await?;
        if let Some(wire) = item {
            bytes += wire.len() + 8;
            if bytes > BODY {
                break;
            }
            out.events.push(wire);
        }
    }
    Ok(out)
}

pub(super) async fn content(
    state: &AppState,
    peer: &Origin,
    req: pb::ContentRequest,
) -> Result<pb::ContentResponse, ApiError> {
    capacity::room_page(state, peer, &req.room).await?;
    let id = b64u(&req.room);
    connected(&state.db, &id, peer).await?;
    let rows:Vec<(String,Vec<u8>)>=sqlx::query_as(links!("SELECT l.event,l.wire FROM fed_room_log l JOIN links r ON r.room=l.room
        WHERE l.room=$1 AND l.ch=$2 AND r.host=$3 AND r.state IN ('joining','live') AND l.layer='c'
        AND ($4='' OR l.position < (SELECT position FROM fed_room_log WHERE room=$1 AND event=$4 AND ch=$2))
        ORDER BY l.position DESC LIMIT $5"))
        .bind(&id).bind(&req.channel).bind(peer.authority()).bind(b64u(&req.before))
        .bind(i64::from(req.limit.clamp(1,EVENTS as u32))).fetch_all(&state.db).await?;
    let mut out = pb::ContentResponse {
        found: true,
        ..Default::default()
    };
    let mut bytes = 64;
    for (event, wire) in rows {
        bytes += wire.len() + 8;
        if bytes > BODY {
            break;
        }
        out.before = id_bytes(&event)?;
        out.events.push(wire);
    }
    Ok(out)
}

pub(super) async fn checkpoint(
    state: &AppState,
    peer: &Origin,
    req: pb::CheckpointRequest,
) -> Result<pb::CheckpointResponse, ApiError> {
    capacity::room_events(state, peer, &req.room, 1).await?;
    let (checkpoint, invitation, status): (Vec<u8>, Option<Vec<u8>>, String) =
        sqlx::query_as(links!(
        "SELECT r.checkpoint,p.invitation,l.state FROM fed_rooms r JOIN links l ON r.room=l.room
         LEFT JOIN fed_room_peers p ON p.room=l.room AND p.host=l.host
         WHERE l.room=$1 AND l.host=$2 AND l.state IN ('offered','joining','live')"
    ))
        .bind(b64u(&req.room))
        .bind(peer.authority())
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?;
    work(move || {
        history::page(
            holders::transfer(checkpoint, invitation)?,
            &req,
            status == "offered",
        )
    })
    .await
}

pub(super) async fn leave(
    state: &AppState,
    peer: &Origin,
    req: pb::RoomsServiceLeaveRequest,
) -> Result<pb::RoomsServiceLeaveResponse, ApiError> {
    let id = b64u(&req.room);
    let mut tx = db::begin_write(&state.db).await?;
    holders::lock_server(&mut tx, &id).await?;
    let link = holders::Link::get(&mut tx, &id, peer.authority()).await?;
    if sqlx::query(links!("SELECT 1 FROM links WHERE room=$1 AND host=$2 AND state IN ('joining','live','leaving','stopped')"))
        .bind(&id).bind(peer.authority()).fetch_optional(&mut *tx).await?.is_none() {
        return Err(not_found());
    }
    link.close(&mut tx, "stopped", state.clock.unix()).await?;
    tx.commit().await?;
    Ok(pb::RoomsServiceLeaveResponse { found: true })
}
