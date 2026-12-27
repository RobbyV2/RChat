//! One room, one immutable checkpoint prefix and an independent delivery
//! cursor for each recipient. The first recipient stays in the original row.
use super::*;

pub(crate) async fn kind(tx: &mut AnyConnection, server: &str) -> sqlx::Result<String> {
    sqlx::query_scalar(links!(
        "SELECT CASE WHEN state='live' THEN 'shared' ELSE 'sharing' END FROM links
        WHERE server=$1 AND state IN ('offered','joining','live')
        ORDER BY CASE WHEN state='live' THEN 0 ELSE 1 END LIMIT 1"
    ))
    .bind(server)
    .fetch_optional(tx)
    .await
    .map(|s| s.unwrap_or_else(|| "home".into()))
}

pub(super) struct Link {
    pub id: String,
    pub host: String,
    first: bool,
}

impl Link {
    // Only the two fixed table names ever enter a statement. Both keys
    // must match even for the original link and for a lease completion.
    pub fn sql(&self, statement: &'static str) -> sqlx::AssertSqlSafe<String> {
        sqlx::AssertSqlSafe(statement.replace(
            "{link}",
            if self.first {
                "fed_rooms"
            } else {
                "fed_room_peers"
            },
        ))
    }

    pub async fn get(tx: &mut AnyConnection, id: &str, host: &str) -> Result<Self, ApiError> {
        let first: String = sqlx::query_scalar(
            "SELECT host FROM fed_rooms r WHERE room=$1 AND (host=$2 OR EXISTS(
                SELECT 1 FROM fed_room_peers p WHERE p.room=r.room AND p.host=$2))",
        )
        .bind(id)
        .bind(host)
        .fetch_optional(tx)
        .await?
        .ok_or_else(not_found)?;
        Ok(Self {
            id: id.into(),
            host: host.into(),
            first: first == host,
        })
    }

    pub async fn due(db: &Db, now: i64) -> sqlx::Result<Vec<Self>> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(links!(
            "SELECT l.room,l.host,r.host FROM links l JOIN fed_rooms r ON r.room=l.room
            WHERE l.next_at<=$1 AND l.state IN ('offered','joining','live','leaving')
            ORDER BY l.next_at,l.room,l.host LIMIT 32"
        ))
        .bind(now)
        .fetch_all(db)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, host, first)| Self {
                id,
                first: first == host,
                host,
            })
            .collect())
    }

    pub async fn close(
        &self,
        tx: &mut AnyConnection,
        state: &str,
        now: i64,
    ) -> Result<(), ApiError> {
        // All callers hold the server lock. Erase only on the last departure.
        // This also serializes simultaneous refusals on different workers.
        let result = sqlx::query(self.sql(
            "UPDATE {link} SET state=$3,reason=NULL,next_at=0
            WHERE room=$1 AND host=$2",
        ))
        .bind(&self.id)
        .bind(&self.host)
        .bind(state)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(not_found());
        }
        erase_if_idle(tx, &self.id, now).await
    }
}

pub(super) async fn erase_if_idle(
    tx: &mut AnyConnection,
    id: &str,
    now: i64,
) -> Result<(), ApiError> {
    if sqlx::query(links!(
        "SELECT 1 FROM links WHERE room=$1 AND state IN ('offered','joining','live')"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .is_none()
    {
        erase(tx, id).await?;
        history::archive(tx, id, now).await?;
    }
    Ok(())
}

pub(super) async fn lock_server(tx: &mut AnyConnection, id: &str) -> Result<(), ApiError> {
    let server: String = sqlx::query_scalar("SELECT server FROM fed_rooms WHERE room=$1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
    db::lock_server(tx, &server).await?;
    Ok(())
}

/// A signed register on a replica authorizes forwarding from the given
/// door through the home. It never grants a direct connection to the room.
pub(super) async fn source(
    tx: &mut AnyConnection,
    room: &Room,
    host: &str,
    active: bool,
) -> Result<(), ApiError> {
    if room.local_home()
        || host == room.home
        || peers::origin(host).is_none_or(|p| p.authority() != host)
    {
        return Err(invalid());
    }
    // Tombstones are final in this room, even if another grant arrives.
    sqlx::query(
        "INSERT INTO fed_room_sources(room,host,active) VALUES($1,$2,$3)
        ON CONFLICT(room,host) DO UPDATE SET active=0 WHERE excluded.active=0",
    )
    .bind(&room.id)
    .bind(host)
    .bind(i64::from(active))
    .execute(tx)
    .await?;
    Ok(())
}

pub(super) async fn require_source(
    tx: &mut AnyConnection,
    id: &str,
    door: &str,
) -> Result<(), ApiError> {
    sqlx::query("SELECT 1 FROM fed_room_sources WHERE room=$1 AND host=$2 AND active=1")
        .bind(id)
        .bind(door)
        .fetch_optional(tx)
        .await?
        .ok_or_else(not_found)?;
    Ok(())
}

// A room at its ACL limit or with a missing signing key must still revoke
// transport access. Report any missing register update in the owner's audit.
async fn revoke(
    state: &AppState,
    tx: &mut AnyConnection,
    link: &Link,
    actor: &str,
) -> Result<bool, ApiError> {
    use sqlx::Connection;
    let row: Option<(String, String, String, String)> = sqlx::query_as(
        "SELECT r.server,r.home,r.original,r.owner_ik FROM fed_rooms r
         JOIN fed_room_identities i ON i.room=r.room AND i.ik=r.owner_ik
         WHERE r.room=$1 AND i.member=$2 AND i.secrets IS NOT NULL AND i.joined=1",
    )
    .bind(&link.id)
    .bind(actor)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((server, home, original, owner)) = row else {
        return Ok(false);
    };
    let room = Room {
        id: link.id.clone(),
        server,
        home,
        original,
        owner,
        peer: link.host.clone(),
    };
    let mut savepoint = tx.begin().await?;
    match sign(
        state,
        &mut savepoint,
        &room,
        &room.owner,
        "partner",
        json!({"host":link.host,"on":false}),
        None,
        state.clock.unix() * 1000,
    )
    .await
    {
        Ok(()) => {
            savepoint.commit().await?;
            Ok(true)
        }
        Err(e) => {
            savepoint.rollback().await?;
            tracing::warn!(%e,"Revoked the room link without a signed partner update");
            Ok(false)
        }
    }
}

pub(super) async fn remove(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    host: &str,
    actor: &str,
) -> Result<bool, ApiError> {
    let id: String = sqlx::query_scalar(links!(
        "SELECT room FROM links WHERE server=$1 AND host=$2
        AND home<>host AND state IN ('offered','joining','live','refused')"
    ))
    .bind(server)
    .bind(host)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let link = Link::get(tx, &id, host).await?;
    // Only an unleased offer with no previous attempt is known not to have
    // crossed the network. Otherwise keep retrying Leave until confirmed.
    let result=sqlx::query(link.sql("UPDATE {link} SET state=CASE WHEN state='refused'
        OR (state='offered' AND attempts=0 AND next_at=0) THEN 'stopped' ELSE 'leaving' END,
        next_at=0,reason=NULL WHERE room=$1 AND host=$2 AND state IN ('offered','joining','live','refused')"))
        .bind(&id).bind(host).execute(&mut *tx).await?;
    if result.rows_affected() != 1 {
        return Err(not_found());
    }
    let signed = Box::pin(revoke(state, tx, &link, actor)).await?;
    erase_if_idle(tx, &id, state.clock.unix()).await?;
    Ok(signed)
}

/// The original genesis explicitly names the first holder. An additional
/// recipient needs its own authorization from that very same owner. It is
/// delivered alongside the checkpoint, never substituted for its signature.
pub(super) async fn extend(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    owner: &str,
    host: &str,
) -> Result<bool, ApiError> {
    let active: Vec<(String, String, String)> = sqlx::query_as(links!(
        "SELECT room,home,host FROM links WHERE server=$1 AND state IN ('offered','joining','live')"
    ))
    .bind(server)
    .fetch_all(&mut *tx)
    .await?;
    if sqlx::query(links!(
        "SELECT 1 FROM links WHERE server=$1 AND
        (home=host OR (host=$2 AND state<>'stopped'))"
    ))
    .bind(server)
    .bind(host)
    .fetch_optional(&mut *tx)
    .await?
    .is_some()
    {
        return Err(unavailable(
            "This instance already has a partnership or pending offer.",
        ));
    }
    let Some((id, home, _)) = active.first() else {
        return Ok(false);
    };
    if active.len() + 1 >= state.limits.fed_shared_partners {
        return Err(unavailable(
            "This server has reached the site's shared holder limit.",
        ));
    }
    let acl: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM fed_room_log WHERE room=$1 AND layer='a'")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if acl as usize >= sharing::acl_limit(state) {
        return Err(unavailable(
            "This server is too big to take another partner.",
        ));
    }
    if *home != here(state)? || active.iter().any(|(other, _, _)| other != id) {
        return Err(not_found());
    }
    // An existing log has a fixed checkpoint and signed device chains.
    // Skipping an old message would break its successors. Do not disclose
    // old or no-longer-datable content when the new copy has a time limit.
    let floor = history::since(state, state.clock.unix());
    if floor > 0
        && sqlx::query(
            "SELECT 1 FROM fed_room_log l LEFT JOIN messages m ON m.id=l.message
             WHERE l.room=$1 AND l.message IS NOT NULL AND (m.id IS NULL OR m.created_at<$2) LIMIT 1",
        )
        .bind(id)
        .bind(floor)
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        return Err(unavailable(
            "The signed log includes messages outside the current history window.",
        ));
    }
    // Leave and Push identify a room and host, not a generation. Never
    // revive a revoked pair and make an old request valid again.
    if sqlx::query(links!("SELECT 1 FROM links WHERE room=$1 AND host=$2"))
        .bind(id)
        .bind(host)
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        return Err(unavailable(
            "A removed holder cannot rejoin this room until sharing starts over.",
        ));
    }
    let (ik, checkpoint, end, origin): (String, Vec<u8>, i64, String) = sqlx::query_as(
        "SELECT r.owner_ik,r.checkpoint,r.checkpoint_end,r.original FROM fed_rooms r
         JOIN fed_room_identities i ON i.room=r.room AND i.ik=r.owner_ik
         WHERE r.room=$1 AND i.member=$2 AND i.secrets IS NOT NULL AND i.joined=1",
    )
    .bind(id)
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let room = Room {
        id: id.clone(),
        server: server.into(),
        home: home.clone(),
        original: origin,
        peer: host.into(),
        owner: ik,
    };
    // Adding a holder replays the original log. Do not offer a copy if
    // the hosted channel set changed behind the signer, or if a legacy
    // door never supplied a verifiable join for the next recipient. The
    // role snapshot below validates the full set of administrators.
    if sqlx::query(
        "SELECT 1 FROM channels c WHERE c.server=$1 AND NOT EXISTS(
            SELECT 1 FROM fed_room_channels k WHERE k.room=$2 AND k.channel=c.id)",
    )
    .bind(server)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .is_some()
    {
        return Err(unsupported());
    }
    let joins:Vec<Vec<u8>>=sqlx::query_scalar(
        "SELECT l.wire FROM fed_room_log l JOIN fed_room_identities i ON i.room=l.room AND i.ik=l.author
        WHERE l.room=$1 AND i.door<>$2 AND l.layer='a' AND l.seq=0"
    ).bind(id).bind(home).fetch_all(&mut *tx).await?;
    for wire in joins {
        let join = Event::parse(wire)?;
        if join.field("t") != "join" || !join.value["door"]["sig"].is_string() {
            return Err(unavailable(
                "A member's instance has not signed its room identity.",
            ));
        }
    }
    roles::check(tx, &room).await?;
    let now = state.clock.unix();
    let cp: Value = serde_json::from_slice(&checkpoint).map_err(ApiError::internal)?;
    sign(
        state,
        tx,
        &room,
        &room.owner,
        "partner",
        json!({"host":host,"on":true,"checkpoint":cp["cp"]["sig"]}),
        None,
        now * 1000,
    )
    .await?;
    let invitation: Vec<u8> = sqlx::query_scalar(
        "SELECT wire FROM fed_room_log WHERE room=$1 ORDER BY position DESC LIMIT 1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if invited(&checkpoint, &invitation)?.len() > history::MAX_TRANSFER {
        return Err(unavailable(
            "The checkpoint exceeds the verified transfer limit.",
        ));
    }
    sqlx::query(
        "INSERT INTO fed_room_peers(room,host,state,invitation,sent,created_at)
        VALUES($1,$2,'offered',$3,$4,$5)",
    )
    .bind(id)
    .bind(host)
    .bind(invitation)
    .bind(end)
    .bind(now)
    .execute(tx)
    .await?;
    Ok(true)
}

pub(super) fn transfer(
    checkpoint: Vec<u8>,
    invitation: Option<Vec<u8>>,
) -> Result<Vec<u8>, ApiError> {
    match invitation {
        Some(proof) => invited(&checkpoint, &proof),
        None => Ok(checkpoint),
    }
}

fn invited(checkpoint: &[u8], invitation: &[u8]) -> Result<Vec<u8>, ApiError> {
    let mut transfer: Value = serde_json::from_slice(checkpoint).map_err(ApiError::internal)?;
    transfer["invitation"] = serde_json::from_slice(invitation).map_err(ApiError::internal)?;
    serde_json::to_vec(&transfer).map_err(ApiError::internal)
}

pub(super) fn authorized(
    checkpoint: &[u8],
    genesis: &Event,
    local: &str,
    now: i64,
) -> Result<(), ApiError> {
    if genesis.value["c"]["shared"]["host"] == local {
        return Ok(());
    }
    let transfer: Value = serde_json::from_slice(checkpoint).map_err(|_| invalid())?;
    let proof = &transfer["invitation"];
    rchat_p2p_proto::event2::wire_checks(
        proof,
        Some(&genesis.id),
        Some(&json!(engine::RULES)),
        true,
    )
    .map_err(|_| invalid())?;
    let ev = &proof["ev"];
    let c = &proof["c"];
    if ev["L"] != "a"
        || ev["t"] != "partner"
        || ev["a"] != genesis.field("a")
        || ev["dev"] != genesis.field("dev")
        || ev["ikd"] != genesis.value["c"]["owners"][0]["ikd"]
        || ev["ts"]
            .as_i64()
            .is_none_or(|t| t > now.saturating_add(300_000))
        || c["host"] != local
        || c["on"] != true
        || c["checkpoint"] != transfer["cp"]["sig"]
    {
        return Err(invalid());
    }
    Ok(())
}
