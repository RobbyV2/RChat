//! Project one already admitted change. Roll back the log entry together
//! with the hosted rows if the evaluator disagrees with the requested effect.
use super::*;
use crate::ws::WsEvent;
use snapshot::{Role, View};

#[derive(Deserialize)]
#[serde(
    tag = "t",
    content = "c",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Change {
    RoleCreate(Role),
    RoleMeta {
        role: String,
        name: String,
        color: u32,
    },
    RoleBits {
        role: String,
        bit: u32,
        on: bool,
    },
    RoleMove {
        role: String,
        pos: i64,
    },
    RoleDel {
        role: String,
    },
    Assign {
        role: String,
        to: String,
    },
    Revoke {
        role: String,
        to: String,
        seen: Value,
    },
}

pub(in crate::fed::rooms) fn handles(kind: &str) -> bool {
    matches!(
        kind,
        "role_create"
            | "role_meta"
            | "role_bits"
            | "role_move"
            | "role_del"
            | "assign"
            | "revoke"
            | "timeout"
    )
}

pub(in crate::fed::rooms) enum Applied {
    Superseded,
    Roles(String),
    Member(String, String),
    Timeout(String, String, Option<api::timeouts::MemberTimeout>),
}

impl Applied {
    pub(in crate::fed::rooms) async fn notify(self, state: &AppState) {
        match self {
            Self::Superseded => {}
            Self::Roles(server) => state.hub.broadcast(WsEvent::RolesChanged { server }),
            Self::Member(server, name) => {
                api::servers::announce_member_roles(state, &server, &name).await
            }
            Self::Timeout(server, name, terms) => {
                state
                    .hub
                    .broadcast(api::timeouts::timeout_event(&server, &name, terms));
            }
        }
    }
}

/// A grant signed concurrently with a leave can reach this holder last.
/// Keep the owner's device chain continuous, but never grant to a retired
/// seat or resolve a new identity from the old account name.
async fn departed(
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    change: &Change,
    before: &View,
) -> Result<bool, ApiError> {
    let (to, role) = match change {
        Change::Assign { to, role } | Change::Revoke { to, role, .. } => (to, role),
        _ => return Ok(false),
    };
    let member = before.members.get(to).ok_or_else(invalid)?;
    if member["m"] == "join" {
        return Ok(false);
    }
    if member["m"] != "leave"
        || member["remT"] != "leave"
        || member["by"] != *to
        || !before.ids.values().any(|id| id == role)
    {
        return Err(invalid());
    }
    let removal = member["rem"].as_str().ok_or_else(invalid)?.to_owned();
    let (dk, seq): (String, i64) = sqlx::query_as(
        "SELECT i.dk,l.seq FROM fed_room_identities i JOIN fed_room_log l
         ON l.room=i.room AND l.author=i.ik AND l.dev=i.dk AND l.layer='a' AND l.event=$3
         WHERE i.room=$1 AND i.ik=$2 AND i.door=$4 AND i.joined=0 AND i.uid IS NULL AND i.secrets IS NULL
           AND NOT EXISTS(SELECT 1 FROM members m WHERE m.server=$5 AND m.username=i.member)",
    )
    .bind(&room.id).bind(to).bind(&removal).bind(&room.home).bind(&room.server)
    .fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
    if let Change::Revoke { seen, .. } = change
        && (seq <= 0 || *seen != json!({(dk):seq-1}))
    {
        return Err(invalid());
    }
    // Verify the causal relation in the admitted graph, then check that
    // the effective member and all hosted role rows really are unchanged.
    append(tx, room, event, false, None).await?;
    let image = replica(tx, &room.id, None).await?;
    let id = event.id.clone();
    let target = to.clone();
    work(move || {
        let mut acl = image.restore()?;
        let ix = &acl.r.acl.ix;
        let grant = *ix.at.get(id.as_str()).ok_or_else(invalid)?;
        let left = *ix.at.get(removal.as_str()).ok_or_else(invalid)?;
        if ix.before(left, grant) || ix.before(grant, left) {
            return Err(invalid());
        }
        let summary = acl.fresh_summary();
        let row = &summary["members"][&target];
        if row["m"] != "leave" || row["rem"] != removal || row["roles"] != json!([]) {
            return Err(invalid());
        }
        Ok(())
    })
    .await?;
    before.snapshot.matches(tx, room).await?;
    overwrites::check(tx, room).await?;
    Ok(true)
}

/// Resolve the signed creation id against the effective pre-change ACL.
/// Positions are unique, and the caller verified every hosted row.
async fn resolve(
    tx: &mut AnyConnection,
    room: &Room,
    before: &View,
    role: &str,
) -> Result<(i64, Role), ApiError> {
    let pos = before
        .ids
        .iter()
        .find_map(|(&pos, id)| (id == role).then_some(pos))
        .ok_or_else(invalid)?;
    let local = sqlx::query_scalar("SELECT id FROM roles WHERE server=$1 AND position=$2")
        .bind(&room.server)
        .bind(pos)
        .fetch_optional(tx)
        .await?
        .ok_or_else(invalid)?;
    Ok((
        local,
        before.snapshot.roles.get(&pos).ok_or_else(invalid)?.clone(),
    ))
}

async fn apply(
    tx: &mut AnyConnection,
    room: &Room,
    before: &View,
    change: Change,
    actor: &audit::Actor,
    settings: &Settings,
) -> Result<Applied, ApiError> {
    let server = &room.server;
    let assigning = matches!(&change, Change::Assign { .. });
    let (id, name, action) = match change {
        Change::RoleCreate(role) => {
            role.validate()?;
            settings.check_profanity(api::ProfanityTarget::RoleNames, &role.name)?;
            if before.snapshot.roles.len() >= MAX_ROLES
                || before.snapshot.roles.contains_key(&role.pos)
            {
                return Err(unsupported());
            }
            let id:i64=sqlx::query_scalar(
                "INSERT INTO roles(server,name,color,perms,position) VALUES($1,$2,$3,$4,$5) RETURNING id"
            ).bind(server).bind(&role.name).bind(format!("#{:06x}",role.color))
                .bind(role.hosted_bits()? as i64).bind(role.pos).fetch_one(&mut *tx).await?;
            (id, role.name, Action::RoleCreate)
        }
        Change::RoleDel { role } => {
            let (id, old) = resolve(tx, room, before, &role).await?;
            sqlx::query(
                "DELETE FROM channel_perms WHERE subject=$1 AND channel_id IN
                 (SELECT channel FROM fed_room_channels WHERE room=$2)",
            )
            .bind(format!("r:{id}"))
            .bind(&room.id)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM roles WHERE server=$1 AND id=$2")
                .bind(server)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            (id, old.name, Action::RoleDelete)
        }
        Change::Assign { role, to } | Change::Revoke { role, to, .. } => {
            let (id, _) = resolve(tx, room, before, &role).await?;
            let name: String = sqlx::query_scalar(
                "SELECT i.member FROM fed_room_identities i JOIN members m
                 ON m.server=$1 AND m.username=i.member AND m.is_admin=0 AND m.gate=0
                 WHERE i.room=$2 AND i.ik=$3 AND i.door=$4 AND i.uid IS NULL AND i.joined=1",
            )
            .bind(server)
            .bind(&room.id)
            .bind(&to)
            .bind(&room.home)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(invalid)?;
            let (sql, action) = if assigning {
                (
                    "INSERT INTO user_roles(server,username,role_id) VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
                    Action::RoleAssign,
                )
            } else {
                (
                    "DELETE FROM user_roles WHERE server=$1 AND username=$2 AND role_id=$3",
                    Action::RoleUnassign,
                )
            };
            if sqlx::query(sql)
                .bind(server)
                .bind(&name)
                .bind(id)
                .execute(&mut *tx)
                .await?
                .rows_affected()
                != 1
            {
                return Err(invalid());
            }
            api::servers::record_role_member(tx, server, actor, action, id, &name).await?;
            return Ok(Applied::Member(server.clone(), name));
        }
        update => {
            let wire = match &update {
                Change::RoleMove { role, .. }
                | Change::RoleMeta { role, .. }
                | Change::RoleBits { role, .. } => role,
                _ => return Err(invalid()),
            };
            let (id, old) = resolve(tx, room, before, wire).await?;
            let mut next = old.clone();
            let mut action = Action::RoleUpdate;
            match update {
                Change::RoleMove { pos, .. } => {
                    next.pos = pos;
                    action = Action::RoleReorder;
                }
                Change::RoleMeta { name, color, .. } => {
                    next.name = name;
                    next.color = color;
                    settings.check_profanity(api::ProfanityTarget::RoleNames, &next.name)?;
                }
                Change::RoleBits { bit, on, .. } if bit.is_power_of_two() => {
                    if on {
                        next.bits |= bit;
                    } else {
                        next.bits &= !bit;
                    }
                }
                _ => return Err(invalid()),
            }
            next.validate()?;
            if next == old {
                return Err(invalid());
            }
            sqlx::query(
                "UPDATE roles SET name=$3,color=$4,position=$5,perms=$6 WHERE server=$1 AND id=$2",
            )
            .bind(server)
            .bind(id)
            .bind(&next.name)
            .bind(format!("#{:06x}", next.color))
            .bind(next.pos)
            .bind(next.hosted_bits()? as i64)
            .execute(&mut *tx)
            .await?;
            (id, next.name, action)
        }
    };
    sqlx::query(
        "UPDATE servers SET roles_version=roles_version+1,roles_order_confirmed=1 WHERE name=$1",
    )
    .bind(server)
    .execute(&mut *tx)
    .await?;
    audit::record(
        tx,
        Entry::new(server, actor, action).target(audit::Target::with_id(
            audit::TargetKind::Role,
            id,
            Some(&name),
        )),
    )
    .await?;
    Ok(Applied::Roles(server.clone()))
}

/// project::receive authenticated the door, bound the device, checked its
/// next sequence and admitted the signed wire before reaching this hook.
pub(in crate::fed::rooms) async fn receive(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    settings: &Settings,
) -> Result<Applied, ApiError> {
    if room.local_home() || event.field("L") != "a" || event.record.is_none() {
        return Err(invalid());
    }
    let actor: String = sqlx::query_scalar(
        "SELECT i.member FROM fed_room_identities i JOIN fed_people p ON p.name=i.member
         AND p.host=i.door AND p.gone_at IS NULL WHERE i.room=$1 AND i.ik=$2 AND i.dk=$3
         AND i.door=$4 AND i.uid IS NULL AND i.joined=1
         AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username=i.member)",
    )
    .bind(&room.id)
    .bind(event.field("a"))
    .bind(event.field("dev"))
    .bind(&room.home)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    member(tx, &room.server, &actor, state.clock.unix()).await?;
    if event.field("t") == "timeout" {
        let (name, terms) = timed::project(tx, room, event, state.clock.unix()).await?;
        return Ok(Applied::Timeout(room.server.clone(), name, terms));
    }
    if event.field("a") != room.owner {
        return Err(not_found());
    }
    let change: Change = serde_json::from_value(json!({"t":event.field("t"),"c":event.value["c"]}))
        .map_err(|_| invalid())?;
    let before = View::load(tx, room).await?;
    if before.snapshot != Snapshot::hosted(tx, room).await? {
        return Err(unsupported());
    }
    if departed(tx, room, event, &change, &before).await? {
        return Ok(Applied::Superseded);
    }
    if let Change::Revoke {
        to,
        seen: watermark,
        ..
    } = &change
    {
        let mut expected = event.value["c"].clone();
        let current = seen(tx, room, to).await?;
        expected["seen"] = current.clone();
        if *watermark != current && !reconcile::matches_removal(tx, room, event, expected).await? {
            return Err(invalid());
        }
    }
    append(tx, room, event, false, None).await?;
    let changed = apply(
        tx,
        room,
        &before,
        change,
        &audit::Actor::recorded(&actor, false),
        settings,
    )
    .await?;
    let projected = Snapshot::hosted(tx, room).await?;
    projected.independent(state, tx, room).await?;
    projected.matches(tx, room).await?;
    overwrites::check(tx, room).await?;
    Ok(changed)
}
