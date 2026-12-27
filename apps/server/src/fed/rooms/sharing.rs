//! The initial ACL fits in one signed checkpoint. Refuse a conversion before
//! contacting the other site if it would discard history or change permissions.
use super::*;

pub(super) fn acl_limit(state: &AppState) -> usize {
    state.limits.fed_shared_acl_events
}

pub(super) fn member_limit(state: &AppState) -> usize {
    let configured = state.limits.server_members_max;
    let limit = acl_limit(state).div_ceil(2);
    if configured > 0 {
        limit.min(configured as usize)
    } else {
        limit
    }
}

pub(super) fn channel_limit(state: &AppState) -> usize {
    state
        .limits
        .server_channels_max
        .clamp(0, rchat_p2p_native::core::acl::limits::AGREED.channels) as usize
}

pub(super) async fn supported(tx: &mut AnyConnection, server: &str) -> Result<(), ApiError> {
    unsecured(tx, server).await?;
    // Static roles are checked against the signed ACL by roles::seed at
    // conversion and roles::check on later writes and partner extensions.
    let ok=sqlx::query("SELECT 1 FROM servers s WHERE s.name=$1 AND s.everyone_perms IS NULL
        AND s.guest_chat_opt_in=0 AND s.guest_voice_opt_in=0
        AND NOT EXISTS(SELECT 1 FROM channels WHERE server=$1 AND (kind<>'text' OR subkind<>'' OR restrict_view<>0 OR restrict_send<>0
            OR member_posts<>1 OR disappear_seconds<>0 OR slowmode_seconds<>0 OR announce<>0 OR sensitive<>0))
        AND NOT EXISTS(SELECT 1 FROM server_features WHERE server=$1)
        AND NOT EXISTS(SELECT 1 FROM channel_features WHERE server=$1)
        AND NOT EXISTS(SELECT 1 FROM category_perms WHERE server=$1)
        AND NOT EXISTS(SELECT 1 FROM automations WHERE server=$1)
        AND NOT EXISTS(SELECT 1 FROM webhooks WHERE server=$1)
        AND NOT EXISTS(SELECT 1 FROM outgoing_webhooks WHERE server=$1)
        AND NOT EXISTS(SELECT 1 FROM scheduled_messages WHERE server=$1 AND status='waiting')")
        .bind(server).fetch_optional(tx).await?;
    if ok.is_none() {
        return Err(unsupported());
    }
    Ok(())
}

async fn capacity(state: &AppState, tx: &mut AnyConnection) -> Result<(), ApiError> {
    // Serialize the admission count across Postgres workers as well.
    if tx.backend_name() == "PostgreSQL" {
        sqlx::query("LOCK TABLE fed_rooms IN SHARE ROW EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await?;
    }
    let held: i64 = sqlx::query_scalar(links!(
        "SELECT COUNT(DISTINCT room) FROM links WHERE state IN ('offered','joining','live')"
    ))
    .fetch_one(tx)
    .await?;
    if held >= state.limits.fed_shared_servers_held {
        return Err(unavailable(
            "This instance is holding too many shared servers.",
        ));
    }
    Ok(())
}

async fn create(
    tx: &mut AnyConnection,
    room: &Room,
    status: &str,
    checkpoint: &[u8],
    now: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO fed_rooms(room,server,home,original,host,owner_ik,state,checkpoint,created_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(&room.id)
    .bind(&room.server)
    .bind(&room.home)
    .bind(&room.original)
    .bind(&room.peer)
    .bind(&room.owner)
    .bind(status)
    .bind(checkpoint)
    .bind(now)
    .execute(tx)
    .await?;
    Ok(())
}

pub(super) async fn bind_channel(
    tx: &mut AnyConnection,
    room: &Room,
    ch: &str,
    id: i64,
) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO fed_room_channels(room,ch,channel) VALUES($1,$2,$3)")
        .bind(&room.id)
        .bind(ch)
        .bind(id)
        .execute(tx)
        .await?;
    Ok(())
}

pub(super) async fn start(
    state: &AppState,
    tx: &mut AnyConnection,
    sealer: &secrets::Sealer,
    server: &str,
    owner: &str,
    host: &str,
) -> Result<(), ApiError> {
    supported(tx, server).await?;
    if sqlx::query(
        "SELECT 1 FROM members WHERE server=$1 AND gate<>0
        UNION ALL SELECT 1 FROM server_bans WHERE server=$1
        UNION ALL SELECT 1 FROM member_timeouts WHERE server=$1",
    )
    .bind(server)
    .fetch_optional(&mut *tx)
    .await?
    .is_some()
    {
        return Err(unsupported());
    }
    if Box::pin(holders::extend(state, tx, server, owner, host)).await? {
        return Ok(());
    }
    capacity(state, tx).await?;
    let (display, created): (String, i64) =
        sqlx::query_as("SELECT display_name,created_at FROM servers WHERE name=$1")
            .bind(server)
            .fetch_one(&mut *tx)
            .await?;
    let channels: Vec<(i64, String, i64, Option<String>)> = sqlx::query_as(
        "SELECT id,name,text_only,topic FROM channels WHERE server=$1 ORDER BY position,id LIMIT $2",
    )
    .bind(server)
    .bind(channel_limit(state) as i64 + 1)
    .fetch_all(&mut *tx)
    .await?;
    let members:Vec<(String,i64,Option<String>,i64)>=sqlx::query_as("SELECT m.username,m.is_admin,p.host,m.joined_at FROM members m
        LEFT JOIN fed_people p ON p.name=m.username AND p.gone_at IS NULL WHERE m.server=$1 AND m.gate=0 ORDER BY m.joined_at,m.username LIMIT $2")
        .bind(server).bind(member_limit(state) as i64+1).fetch_all(&mut *tx).await?;
    if channels.is_empty()
        || channels.len() > channel_limit(state)
        || members.len() > member_limit(state)
        || 1 + channels.len() + 2 * members.len().saturating_sub(1) > acl_limit(state)
    {
        return Err(unavailable(
            "This server exceeds the configured member, channel or shared access history limit.",
        ));
    }
    let now = state.clock.unix();
    let at = created.max(1).min(now) * 1000;
    let home = here(state)?;
    let mut descriptor =
        json!({"home":home,"host":host,"server":server,"name":display,"owner":owner});
    // A new sharing has distinct custody keys, sequence numbers and room
    // id. Preserve only a reference to the previous adopted room.
    let prior: Option<String> =
        sqlx::query_scalar("SELECT room FROM fed_room_lineage WHERE server=$1")
            .bind(server)
            .fetch_optional(&mut *tx)
            .await?;
    let prior = if prior.is_some() {
        prior
    } else {
        sqlx::query_scalar(links!(
        "SELECT room FROM links WHERE server=$1 AND home=$2 AND host<>home AND last_ok IS NOT NULL
         AND state IN ('leaving','stopped') ORDER BY created_at DESC,room LIMIT 1"
    ))
        .bind(server)
        .bind(&home)
        .fetch_optional(&mut *tx)
        .await?
    };
    if let Some(previous) = prior {
        descriptor["from"] = json!(previous);
    }
    let (custody, genesis) = work(move || {
        let keys = Keys::new()?;
        let genesis = Event::genesis(&keys, descriptor, at)?;
        Ok((keys, genesis))
    })
    .await?;
    let room = Room {
        id: genesis.id.clone(),
        server: server.into(),
        home,
        original: server.into(),
        owner: custody.ik.id(),
        peer: host.into(),
    };
    create(tx, &room, "offered", &[], now).await?;
    identity(
        tx,
        &room,
        owner,
        &room.home,
        &room.owner,
        &custody.dk.id(),
        Some(custody.seal(&room.id, sealer)?),
        true,
    )
    .await?;
    append(tx, &room, &genesis, true, None).await?;
    let mut mapped = std::collections::HashMap::new();
    let mut channel_events = Vec::new();
    let mut enrollments = Vec::new();
    for (position, (id, name, plain, topic)) in channels.into_iter().enumerate() {
        let ch = b64u(&random::array::<8>().map_err(ApiError::internal)?);
        channel_events.push(channels::body(
            ch.clone(),
            name,
            position as i64,
            plain != 0,
            topic,
        )?);
        bind_channel(tx, &room, &ch, id).await?;
        mapped.insert(id, ch);
    }
    for (name, admin, remote, joined_at) in members {
        if name == owner {
            continue;
        }
        if admin != 0 {
            return Err(unsupported());
        }
        if let Some(door) = remote {
            if door != host {
                return Err(unavailable(
                    "A member belongs to an instance that will not hold this server.",
                ));
            }
            // The partner will propose a key for its own active membership.
            continue;
        }
        local_account(tx, &room, &name).await?;
        let keys = Keys::new()?;
        let ik = keys.ik.id();
        let dk = keys.dk.id();
        identity(
            tx,
            &room,
            &name,
            &room.home,
            &ik,
            &dk,
            Some(keys.seal(&room.id, sealer)?),
            true,
        )
        .await?;
        enrollments.push((name, keys, joined_at.clamp(1, now) * 1000));
    }
    let home = room.home.clone();
    let initial = replica(tx, &room.id, Some(&custody.dk.id())).await?;
    let (custody, events) = work(move || {
        let events = initial.seed(&custody, &home, channel_events, enrollments, at)?;
        Ok((custody, events))
    })
    .await?;
    for event in events {
        append(tx, &room, &event, true, None).await?;
    }
    // Sign only representable roles after resolving all home identities.
    // Check the effective grants before releasing a checkpoint.
    Box::pin(roles::seed(state, tx, &room, at)).await?;
    Box::pin(settings::seed(state, tx, &room, at)).await?;
    Box::pin(overwrites::seed(state, tx, &room, at)).await?;
    Box::pin(profiles::seed(state, tx, &room, at)).await?;
    Box::pin(categories::sync(state, tx, &room)).await?;
    let replica = replica(tx, &room.id, None).await?;
    if replica.acl.len() > acl_limit(state) {
        return Err(unavailable(
            "This server has too many access changes to share.",
        ));
    }
    let checkpoint = work(move || replica.checkpoint(custody)).await?;
    if checkpoint.len() > history::MAX_TRANSFER {
        return Err(unavailable(
            "The checkpoint exceeds the verified transfer limit.",
        ));
    }
    // The checkpoint covers this exact prefix. History and all later edits
    // remain pending until the other holder acknowledges their event ids.
    sqlx::query(
        "UPDATE fed_rooms SET checkpoint=$2,
            checkpoint_end=(SELECT MAX(position) FROM fed_room_log WHERE room=$1),
            sent=(SELECT MAX(position) FROM fed_room_log WHERE room=$1) WHERE room=$1",
    )
    .bind(&room.id)
    .bind(checkpoint)
    .execute(&mut *tx)
    .await?;
    Box::pin(history::migrate(state, tx, &room, &mapped, now)).await?;
    Box::pin(interactions::seed(state, tx, &room)).await?;
    // A long migration can produce additional signed ACL marks. Apply
    // admission policy to the final count, never truncate its log.
    let total: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM fed_room_log WHERE room=$1 AND layer='a'")
            .bind(&room.id)
            .fetch_one(tx)
            .await?;
    if total as usize > acl_limit(state) {
        return Err(unavailable(
            "This server has too many access changes to share.",
        ));
    }
    Ok(())
}

pub(super) async fn remote_person(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
    now: i64,
) -> Result<String, ApiError> {
    let peer = peers::origin(&room.peer).ok_or_else(invalid)?;
    remote_at(tx, &peer, name, now).await
}

pub(super) async fn remote_at(
    tx: &mut AnyConnection,
    peer: &Origin,
    name: &str,
    now: i64,
) -> Result<String, ApiError> {
    if !account(name) {
        return Err(invalid());
    }
    let qualified = format!("{name}@{}", peer.authority());
    if sqlx::query("SELECT 1 FROM users WHERE username=$1")
        .bind(&qualified)
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        return Err(invalid());
    }
    sqlx::query(
        "INSERT INTO fed_people(name,host,username,display_name,profile_at,first_seen,last_seen)
        VALUES($1,$2,$3,$3,$4,$4,$4) ON CONFLICT(name) DO NOTHING",
    )
    .bind(&qualified)
    .bind(peer.authority())
    .bind(name)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "SELECT 1 FROM fed_people WHERE name=$1 AND host=$2 AND username=$3 AND gone_at IS NULL",
    )
    .bind(&qualified)
    .bind(peer.authority())
    .bind(name)
    .fetch_optional(tx)
    .await?
    .ok_or_else(invalid)?;
    Ok(qualified)
}

pub(super) async fn project_member(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
    now: i64,
) -> Result<(), ApiError> {
    let n = sqlx::query(
        "INSERT INTO members(server,username,joined_at) VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
    )
    .bind(&room.server)
    .bind(name)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    db::shift_member_count(tx, &room.server, n as i64).await?;
    Ok(())
}

pub(super) fn text(s: &str) -> bool {
    !s.trim().is_empty()
        && s.chars().count() <= api::NAME_MAX
        && !s.chars().any(api::names::hidden_char)
}

/// The local key may differ from the signed server name. Preserve the
/// display name and every existing server, including a previous read-only
/// copy. Reserve the candidate atomically to handle concurrent creation.
async fn local_copy(
    tx: &mut AnyConnection,
    original: &str,
    home: &str,
    display: &str,
    now: i64,
) -> Result<String, ApiError> {
    if original == "." || original == ".." || original.to_lowercase() != original {
        return Err(invalid());
    }
    for index in 0..=10_000 {
        let suffix = match index {
            0 => String::new(),
            1 => format!(" ({home})"),
            n => format!(" ({n})"),
        };
        let available = api::NAME_MAX.saturating_sub(suffix.chars().count());
        if available == 0 {
            continue;
        }
        let key = original.chars().take(available).collect::<String>() + &suffix;
        let inserted=sqlx::query(
            "INSERT INTO servers(name,display_name,password_hash,join_mode,listed,public_read,guest_voice,join_messages,leave_messages,created_at)
             VALUES($1,$2,$3,'closed',0,0,0,0,0,$4) ON CONFLICT(name) DO NOTHING")
            .bind(&key).bind(display).bind(db::NO_PERMANENT_HASH).bind(now).execute(&mut *tx).await?;
        if inserted.rows_affected() == 1 {
            return Ok(key);
        }
    }
    Err(unavailable("No local name is available for this copy."))
}

pub(super) async fn accept(
    state: &AppState,
    peer: &Origin,
    mut request: pb::OfferRequest,
) -> Result<(), ApiError> {
    let id = b64u(&request.room);
    let home = peer.authority();
    let local = here(state)?;
    if local == home
        || request.members == 0
        || request.acl_events < 2
        || request.members as usize > member_limit(state)
        || request.acl_events as usize > acl_limit(state)
    {
        return Err(invalid());
    }
    let now = state.clock.unix();
    Box::pin(history::fetch(state, peer, &mut request)).await?;
    let checked = id.clone();
    let expected = request.acl_events as usize;
    let (checkpoint, events) = work(move || {
        let events = engine::verify_bounded(&checked, &request.server, now * 1000, expected)?;
        Ok((request.server, events))
    })
    .await?;
    let genesis = &events[0];
    let descriptor = &genesis.value["c"]["shared"];
    let original = descriptor["server"]
        .as_str()
        .filter(|s| text(s))
        .ok_or_else(invalid)?;
    let display = descriptor["name"]
        .as_str()
        .filter(|s| text(s))
        .ok_or_else(invalid)?;
    let owner = descriptor["owner"]
        .as_str()
        .filter(|s| account(s))
        .ok_or_else(invalid)?;
    if genesis.id != id
        || genesis.wire != request.genesis
        || genesis.value["c"]["rules"] != engine::RULES
        || genesis.value["c"]["owners"]
            .as_array()
            .is_none_or(|v| v.len() != 1)
        || descriptor["home"] != home
        || events.len() != request.acl_events as usize
    {
        return Err(invalid());
    }
    holders::authorized(&checkpoint, genesis, &local, now * 1000)?;
    let sealer = secrets::Sealer::of(&state.db)
        .await
        .map_err(ApiError::internal)?;
    if !sealer.seals() {
        return Err(unavailable(
            "This instance needs an encryption key before it can hold a server.",
        ));
    }
    let settings = Settings::cached(&state.db).await;
    let mut tx = db::begin_write(&state.db).await?;
    if let Some((host, status, prior)) = sqlx::query_as::<_, (String, String, Vec<u8>)>(
        "SELECT host,state,checkpoint FROM fed_rooms WHERE room=$1",
    )
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    {
        return if host == home
            && prior == checkpoint
            && matches!(status.as_str(), "joining" | "live")
        {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    capacity(state, &mut tx).await?;
    if sqlx::query("SELECT 1 FROM fed_rooms WHERE home=$1 AND host=$1 AND original=$2 AND state IN ('joining','live')")
        .bind(home).bind(original).fetch_optional(&mut *tx).await?.is_some() {
        return Err(unavailable("This instance already holds the server."));
    }
    let server = local_copy(&mut tx, original, home, display, now).await?;
    unsecured(&mut tx, &server).await?;
    let room = Room {
        id,
        server,
        original: original.into(),
        home: home.into(),
        peer: home.into(),
        owner: genesis.field("a").into(),
    };
    create(&mut tx, &room, "joining", &checkpoint, now).await?;
    holders::source(
        &mut tx,
        &room,
        descriptor["host"].as_str().ok_or_else(invalid)?,
        true,
    )
    .await?;
    let name = remote_person(&mut tx, &room, owner, now).await?;
    identity(
        &mut tx,
        &room,
        &name,
        home,
        &room.owner,
        genesis.field("dev"),
        None,
        true,
    )
    .await?;
    project_member(&mut tx, &room, &name, now).await?;
    append(&mut tx, &room, genesis, false, None).await?;
    let mut channels = 0;
    let mut projected = 1usize;
    for event in &events[1..] {
        let is_owner = event.field("a") == room.owner;
        match event.field("t") {
            "settings" | "about" | "colors" | "member_list" | "profile_mode"
                if is_owner && event.field("dev") == genesis.field("dev") =>
            {
                settings::validate(event)?
            }
            "profile" | "profile_reset" => profiles::validate(event)?,
            // Project only after the full verified prefix is in the log.
            "category" | "chcat" | "chsep"
                if is_owner && event.field("dev") == genesis.field("dev") =>
            {
                categories::validate(event)?
            }
            "role_create" | "assign" | "chperm"
                if is_owner && event.field("dev") == genesis.field("dev") => {}
            "channel" if is_owner && channels < channel_limit(state) => {
                channels::install(&mut tx, &room, event, &settings, channels as i64, now).await?;
                channels += 1;
            }
            "add" if is_owner && event.body("host") == home => {
                projected += 1;
                if projected > member_limit(state) {
                    return Err(invalid());
                }
                let name = remote_person(&mut tx, &room, event.body("account"), now).await?;
                identity(
                    &mut tx,
                    &room,
                    &name,
                    home,
                    event.body("to"),
                    event.body("dk"),
                    None,
                    false,
                )
                .await?;
            }
            "join" => {
                let name:String=sqlx::query_scalar("UPDATE fed_room_identities SET joined=1 WHERE room=$1 AND ik=$2 AND dk=$3 AND joined=0 RETURNING member")
                    .bind(&room.id).bind(event.field("a")).bind(event.field("dev")).fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
                project_member(&mut tx, &room, &name, now).await?;
            }
            _ => return Err(invalid()),
        }
        append(&mut tx, &room, event, false, None).await?;
    }
    if channels == 0
        || sqlx::query("SELECT 1 FROM fed_room_identities WHERE room=$1 AND joined=0")
            .bind(&room.id)
            .fetch_optional(&mut *tx)
            .await?
            .is_some()
    {
        return Err(invalid());
    }
    Box::pin(roles::install(state, &mut tx, &room)).await?;
    Box::pin(settings::install(&mut tx, &room, &settings)).await?;
    Box::pin(overwrites::install(&mut tx, &room)).await?;
    Box::pin(profiles::install(state, &mut tx, &room, &settings)).await?;
    Box::pin(categories::install(state, &mut tx, &room, &settings)).await?;
    // Only an account that already joined this server through this instance
    // may get a local copy. The offering instance cannot choose local users.
    let names:Vec<String>=sqlx::query_scalar("SELECT j.username FROM fed_joined j JOIN users u ON u.username=j.username
        WHERE j.host=$1 AND j.server=$2 AND j.state='active' AND u.suspended_at IS NULL AND u.password_hash<>'!purging' LIMIT $3")
        .bind(home).bind(original).bind(member_limit(state) as i64+1).fetch_all(&mut *tx).await?;
    if names.len() + projected > member_limit(state) {
        return Err(unsupported());
    }
    for name in names {
        if !account(&name) {
            return Err(invalid());
        }
        let keys = Keys::new()?;
        identity(
            &mut tx,
            &room,
            &name,
            &local,
            &keys.ik.id(),
            &keys.dk.id(),
            Some(keys.seal(&room.id, &sealer)?),
            false,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// A holder may have accepted a copy before any account here joined.
/// Discover later joins from verified membership rows, never from a list
/// of purported local usernames posted by the partner.
pub(super) async fn pending_member(
    state: &AppState,
    id: &str,
    peer: &Origin,
) -> Result<(), ApiError> {
    let candidate:Option<String> = sqlx::query_scalar(
        "SELECT j.username FROM fed_rooms r JOIN fed_joined j ON j.host=r.home AND j.server=r.original
         JOIN users u ON u.username=j.username WHERE r.room=$1 AND r.host=$2 AND r.host=r.home
         AND r.state IN ('joining','live') AND j.state='active' AND u.suspended_at IS NULL AND u.password_hash<>'!purging'
         AND NOT EXISTS(SELECT 1 FROM fed_room_identities i WHERE i.room=r.room AND i.member=j.username AND (i.joined=1 OR i.secrets IS NOT NULL))
         ORDER BY j.username LIMIT 1")
        .bind(id).bind(peer.authority()).fetch_optional(&state.db).await?;
    let Some(name) = candidate else {
        return Ok(());
    };
    let sealer = secrets::Sealer::of(&state.db).await?;
    let mut tx = db::begin_write(&state.db).await?;
    let room = lock(&mut tx, id, peer.authority()).await?;
    local_account(&mut tx, &room, &name).await?;
    admission::retire(&mut tx, &room, &name).await?;
    let size: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM fed_room_identities WHERE room=$1 AND member NOT LIKE '%@'",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if size >= member_limit(state) as i64 {
        return Err(unsupported());
    }
    let keys = Keys::new()?;
    identity(
        &mut tx,
        &room,
        &name,
        &here(state)?,
        &keys.ik.id(),
        &keys.dk.id(),
        Some(keys.seal(id, &sealer)?),
        false,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
