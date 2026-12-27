use super::*;
use crate::api::access::perms::{
    Standing, channel_mask, everyone_mask, member_who, perm_columns, perm_row, read_restrict,
};
use rchat_p2p_native::core::acl::room::Received;

/// Re-evaluate the actor's ordinary hosted membership in this room's
/// exact channel. A copied owner has no local administrator flag. Only
/// the identity named by the verified genesis may use the owner mask.
async fn rights(
    tx: &mut AnyConnection,
    room: &Room,
    name: &str,
    owner: bool,
    ch: &str,
) -> Result<Mask, ApiError> {
    let channel = sqlx::query(
        "SELECT c.id,c.restrict_view,c.restrict_send,s.everyone_perms,c.perm_sync,b.cat
         FROM fed_room_channels k
         JOIN channels c ON c.id=k.channel JOIN servers s ON s.name=c.server
         LEFT JOIN channel_categories g ON g.id=c.category_id AND g.server=c.server
         LEFT JOIN fed_room_categories b ON b.room=k.room AND b.category=g.id
         WHERE k.room=$1 AND k.ch=$2 AND c.server=$3 AND c.kind='text'
          AND c.subkind='' AND s.mod_totp=0 AND s.everyone_perms IS NULL
          AND (c.perm_sync=0 OR (c.perm_sync=1 AND b.cat IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM category_perms p WHERE p.category_id=g.id)
           AND NOT EXISTS(SELECT 1 FROM channel_perms p WHERE p.channel_id=c.id)))",
    )
    .bind(&room.id)
    .bind(ch)
    .bind(&room.server)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let id: i64 = channel.try_get(0)?;
    if channel.try_get::<i64, _>(4)? == 1 {
        let category: String = channel.try_get(5)?;
        let ch = ch.to_owned();
        let image = replica(tx, &room.id, None).await?;
        work(move || {
            let summary = image.restore()?.fresh_summary();
            let placement = &summary["chcats"][&ch];
            let rules = &summary["overwrites"][&ch];
            if !summary["categories"][&category].is_object()
                || placement["cat"] != category
                || placement["sync"] != true
                || !(rules.is_null() || rules == &json!({}))
            {
                return Err(unsupported());
            }
            Ok(())
        })
        .await?;
    }
    let roles: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT r.id,r.perms,r.requires_totp FROM user_roles u JOIN roles r
         ON r.id=u.role_id AND r.server=u.server WHERE u.server=$1 AND u.username=$2",
    )
    .bind(&room.server)
    .bind(name)
    .fetch_all(&mut *tx)
    .await?;
    let mut subjects = vec![format!("u:{name}")];
    let mut held = 0;
    for (role, bits, protected) in roles {
        if protected != 0 {
            return Err(unsupported());
        }
        subjects.push(format!("r:{role}"));
        held |= bits;
    }
    let standing = Standing::of(member_who(owner, 0, held), subjects);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {} FROM channel_perms p WHERE p.channel_id=$1",
        perm_columns("p")
    )))
    .bind(id)
    .fetch_all(tx)
    .await?;
    let rules = rows
        .iter()
        .map(|row| perm_row(row, 0))
        .collect::<sqlx::Result<Vec<_>>>()?;
    Ok(channel_mask(
        &rules,
        &standing,
        Some(id),
        everyone_mask(channel.try_get(3)?),
        read_restrict(&channel, 1)?,
        false,
        false,
    ))
}

/// Both signing and receiving check the original message author. A
/// moderator must hold DeleteMessages here and outrank that author.
pub(in crate::fed::rooms) async fn allow_redaction(
    tx: &mut AnyConnection,
    room: &Room,
    actor: &str,
    creator: &str,
    ch: &str,
) -> Result<(), ApiError> {
    if actor != creator && creator == room.owner {
        return Err(not_found());
    }
    let (name, target): (String, String) = sqlx::query_as(
        "SELECT a.member,t.member FROM fed_room_identities a
         JOIN fed_room_identities t ON t.room=a.room AND t.ik=$3
         WHERE a.room=$1 AND a.ik=$2 AND a.joined=1 AND (a.door=$4 OR a.ik=t.ik)",
    )
    .bind(&room.id)
    .bind(actor)
    .bind(creator)
    .bind(&room.home)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    member(tx, &room.server, &name, db::now()).await?;
    let bits = rights(tx, room, &name, actor == room.owner, ch).await?;
    if bits & masks::VIEW == 0 {
        return Err(not_found());
    }
    if actor == creator {
        return Ok(());
    }
    if bits & access::perms::held::DELETE == 0 {
        return Err(not_found());
    }
    // The copy keeps its remote owner as an ordinary hosted member. The
    // owner identity in the signed genesis carries their room authority.
    if actor == room.owner && !room.local_home() {
        return Ok(());
    }
    let rank = access::ranks::rank_in(tx, &room.server, &name).await?;
    let tier = if actor == room.owner {
        hier::Tier::Owner
    } else {
        hier::Tier::Role
    };
    if rank.tier != tier
        || !hier::outranks(
            &rank,
            &access::ranks::rank_in(tx, &room.server, &target).await?,
        )
    {
        return Err(not_found());
    }
    Ok(())
}

/// Admission of a redact only requires View. The room decides whether
/// that specific redact hides that specific message at display time.
pub(super) fn effective(
    acl: &mut AclRoom,
    message: &Event,
    removal: &Event,
    proof: &Event,
) -> Result<(), ApiError> {
    if message.field("t") != "msg"
        || removal.field("t") != "redact"
        || removal.body("target") != message.id
        || removal.body("ch") != message.body("ch")
        || proof.field("L") != "c"
        || proof.field("t") != SEAL
        || proof.field("cprev") != removal.id
        || proof.field("dev") != removal.field("dev")
        || proof.field("a") != removal.field("a")
        || proof.seq() <= removal.seq()
    {
        return Err(invalid());
    }
    // All three wires passed the engine's time and signature checks.
    // Under rules 6 a content removal remains inert until its device's
    // identity-signed seal covers it.
    for event in [message, removal, proof] {
        if !matches!(
            acl.receive_content(&event.id, &event.value, f64::INFINITY),
            Received::C { timer: 0, .. }
        ) {
            return Err(invalid());
        }
    }
    let shown = acl.display(&[js::id(&message.id)], None);
    if shown.first().is_none_or(|view| {
        view["hidden"]["why"] != "redacted" || view["hidden"]["by"] != removal.id
    }) {
        return Err(invalid());
    }
    Ok(())
}

/// Under the room lock, after admitting a seal, load the exact previously
/// admitted redact it covers. The caller can project that redact only on
/// success. A site administrator has no special authority here.
pub(in crate::fed::rooms) async fn redaction(
    tx: &mut AnyConnection,
    room: &Room,
    proof: &Event,
) -> Result<Event, ApiError> {
    if proof.field("L") != "c" || proof.field("t") != SEAL || proof.value["c"] != json!({}) {
        return Err(invalid());
    }
    let prior: Vec<u8> = sqlx::query_scalar(
        "SELECT wire FROM fed_room_log WHERE room=$1 AND dev=$2 AND layer='c'
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(&room.id)
    .bind(proof.field("dev"))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(invalid)?;
    let event = Event::parse(prior)?;
    if proof.field("cprev") != event.id
        || event.field("L") != "c"
        || event.field("t") != "redact"
        || event.value["c"] != json!({"ch":event.body("ch"),"target":event.body("target")})
    {
        return Err(invalid());
    }
    let (wire, creator): (Vec<u8>, String) = sqlx::query_as(
        "SELECT l.wire,l.author FROM fed_room_log l
         JOIN fed_room_identities a ON a.room=l.room AND a.ik=$4 AND a.dk=$5 AND a.joined=1
         JOIN fed_room_channels k ON k.room=l.room AND k.ch=l.ch
         JOIN channels c ON c.id=k.channel AND c.server=$6
         WHERE l.room=$1 AND l.event=$2 AND l.ch=$3 AND l.layer='c' AND l.message IS NOT NULL
           AND c.kind='text' AND c.restrict_view=0 AND c.restrict_send=0",
    )
    .bind(&room.id)
    .bind(event.body("target"))
    .bind(event.body("ch"))
    .bind(event.field("a"))
    .bind(event.field("dev"))
    .bind(&room.server)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(invalid)?;

    allow_redaction(tx, room, event.field("a"), &creator, event.body("ch")).await?;
    check(tx, room).await?;
    let replica = replica(tx, &room.id, None).await?;
    let seal = proof.wire.clone();
    work(move || {
        let mut acl = replica.restore()?;
        effective(&mut acl, &Event::parse(wire)?, &event, &Event::parse(seal)?)?;
        Ok(event)
    })
    .await
}
