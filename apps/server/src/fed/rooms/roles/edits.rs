//! Capture a hosted edit under the server lock, then sign its exact diff
//! before the caller commits. No database role id goes on the wire.
use super::*;
use crate::api::access::keys::ServerKey;
use crate::db::roles::{self as hosted, LockedRole};
use snapshot::View;

struct Shared {
    room: Room,
    before: View,
    positions: BTreeMap<i64, i64>,
}

#[must_use = "finish the role edit before committing the transaction"]
pub(crate) struct Edit {
    server: String,
    shared: Option<Shared>,
}

/// The server row serializes a first offer, the last departure and every
/// signer. A site administrator can act here only as an actual member.
pub(in crate::fed::rooms) async fn acting(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    user: &User,
) -> Result<Option<(Room, String)>, ApiError> {
    db::lock_server(tx, server).await?;
    if !frozen(tx, server).await? {
        return Ok(None);
    }
    if user.principal.grant().is_some() {
        return Err(fixed());
    }
    let row = sqlx::query(links!(
        "SELECT r.room,r.home,r.original,l.host,r.owner_ik,i.ik
         FROM links l JOIN fed_rooms r ON r.room=l.room
         JOIN fed_room_identities i ON i.room=r.room AND i.door=r.home
         JOIN users u ON u.uid=i.uid AND u.username=i.member
         WHERE r.server=$1 AND i.member=$2 AND i.uid=$3 AND i.joined=1
         AND i.secrets IS NOT NULL AND r.home=$4 AND r.home<>r.host
         AND l.state IN ('offered','joining','live') LIMIT 1"
    ))
    .bind(server)
    .bind(&user.username)
    .bind(user.uid)
    .bind(here(state).map_err(|_| fixed())?)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(fixed)?;
    let room = Room {
        id: row.try_get(0)?,
        server: server.to_owned(),
        home: row.try_get(1)?,
        original: row.try_get(2)?,
        peer: row.try_get(3)?,
        owner: row.try_get(4)?,
    };
    member(tx, server, &user.username, state.clock.unix()).await?;
    local_account(tx, &room, &user.username).await?;
    sharing::supported(tx, server).await?;
    Ok(Some((room, row.try_get(5)?)))
}

async fn positions(tx: &mut AnyConnection, server: &str) -> Result<BTreeMap<i64, i64>, ApiError> {
    let rows: Vec<(i64, i64)> =
        sqlx::query_as("SELECT id,position FROM roles WHERE server=$1 LIMIT $2")
            .bind(server)
            .bind(MAX_ROLES as i64 + 1)
            .fetch_all(tx)
            .await?;
    if rows.len() > MAX_ROLES {
        return Err(unsupported());
    }
    Ok(rows.into_iter().collect())
}

pub(crate) async fn begin(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    user: &User,
) -> Result<Edit, ApiError> {
    let shared = if let Some((room, ik)) = acting(state, tx, server, user).await? {
        if ik != room.owner
            || access::ranks::rank_in(tx, server, &user.username)
                .await?
                .tier
                != hier::Tier::Owner
        {
            return Err(fixed());
        }
        let before = View::load(tx, &room).await?;
        if before.snapshot != Snapshot::hosted(tx, &room).await? {
            return Err(unsupported());
        }
        overwrites::check(tx, &room).await?;
        before.snapshot.independent(state, tx, &room).await?;
        Some(Shared {
            room,
            before,
            positions: positions(tx, server).await?,
        })
    } else {
        None
    };
    Ok(Edit {
        server: server.to_owned(),
        shared,
    })
}

impl Edit {
    pub(crate) async fn lock_version(
        &self,
        tx: &mut AnyConnection,
        server: ServerKey<'_>,
        id: i64,
        authorized: i64,
        mentionable: Option<bool>,
    ) -> Result<(LockedRole, String, String, bool), ApiError> {
        if server.name() != self.server {
            return Err(invalid());
        }
        if self.shared.is_none() {
            return api::servers::lock_role_version(tx, server, id, authorized, mentionable).await;
        }
        hosted::lock_version(tx, server, id, authorized, mentionable)
            .await?
            .ok_or_else(|| unavailable("Role permissions changed. Refresh and try again."))
    }

    pub(crate) async fn unassign(
        &self,
        tx: &mut AnyConnection,
        server: &str,
        actor: &audit::Actor,
        id: i64,
        target: &str,
        by: Option<&str>,
    ) -> Result<u64, ApiError> {
        if server != self.server {
            return Err(invalid());
        }
        if self.shared.is_none() {
            return api::servers::unassign_in(tx, server, actor, id, target, by).await;
        }
        // Managed and timed grants were excluded under the server lock.
        // They have separate writers that are never given an Edit.
        let n =
            sqlx::query("DELETE FROM user_roles WHERE server=$1 AND username=$2 AND role_id=$3")
                .bind(server)
                .bind(target)
                .bind(id)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        if n != 0 {
            crate::automations::members::role(tx, server, target, id, false, by).await?;
            api::servers::record_role_member(tx, server, actor, Action::RoleUnassign, id, target)
                .await?;
        }
        Ok(n)
    }

    pub(crate) async fn finish(
        self,
        state: &AppState,
        tx: &mut AnyConnection,
    ) -> Result<(), ApiError> {
        let Some(shared) = self.shared else {
            return Ok(());
        };
        let after = Snapshot::hosted(tx, &shared.room).await?;
        after.independent(state, tx, &shared.room).await?;
        let ids = positions(tx, &self.server).await?;
        let at = state.clock.unix() * 1000;
        for (kind, mut body) in shared.diff(&after, &ids)? {
            if kind == "revoke" {
                let ik = body["to"].as_str().ok_or_else(invalid)?;
                let watermark = seen(tx, &shared.room, ik).await?;
                body["seen"] = watermark;
            }
            sign(
                state,
                tx,
                &shared.room,
                &shared.room.owner,
                kind,
                body,
                None,
                at,
            )
            .await?;
        }
        after.matches(tx, &shared.room).await?;
        overwrites::check(tx, &shared.room).await
    }
}

type Changes = Vec<(&'static str, Value)>;

impl Shared {
    fn diff(&self, after: &Snapshot, ids: &BTreeMap<i64, i64>) -> Result<Changes, ApiError> {
        let mut changes = Vec::new();
        let mut moves = BTreeMap::new();
        let before = &self.before.snapshot;
        for (&id, &pos) in &self.positions {
            let wire = self.before.ids.get(&pos).ok_or_else(invalid)?;
            let Some(&next) = ids.get(&id) else {
                changes.push(("role_del", json!({"role":wire})));
                continue;
            };
            moves.insert(wire.as_str(), (pos, next));
            let old = before.roles.get(&pos).ok_or_else(invalid)?;
            let role = after.roles.get(&next).ok_or_else(invalid)?;
            if old.name != role.name || old.color != role.color {
                changes.push((
                    "role_meta",
                    json!({"role":wire,"name":role.name,"color":role.color}),
                ));
            }
            // Emit losses first, so a partial delivery cannot grant the
            // union of the old and the new permissions.
            for (on, mut bits) in [
                (false, old.bits & !role.bits),
                (true, role.bits & !old.bits),
            ] {
                while bits != 0 {
                    let bit = 1u32 << bits.trailing_zeros();
                    changes.push(("role_bits", json!({"role":wire,"bit":bit,"on":on})));
                    bits &= !bit;
                }
            }
            for (kind, from, p, to, q) in [
                ("revoke", before, pos, after, next),
                ("assign", after, next, before, pos),
            ] {
                for (_, ik) in from.held.iter().filter(|(at, _)| *at == p) {
                    if !to.held.contains(&(q, ik.clone())) {
                        changes.push((kind, json!({"to":ik,"role":wire})));
                    }
                }
            }
        }
        move_roles(&mut changes, moves)?;
        for (id, pos) in ids {
            if !self.positions.contains_key(id) {
                let role = after.roles.get(pos).ok_or_else(invalid)?;
                changes.push(("role_create", json!(role)));
            }
        }
        Ok(changes)
    }
}

/// Each intermediate position is itself projected and must be unique.
/// For a cycle, move one role to an unused position, then fill the gap.
fn move_roles(
    changes: &mut Changes,
    mut moves: BTreeMap<&str, (i64, i64)>,
) -> Result<(), ApiError> {
    let mut occupied: BTreeSet<i64> = moves.values().map(|&(p, _)| p).collect();
    let spare = (1..=(2 * MAX_ROLES + 1) as i64)
        .find(|p| !occupied.contains(p) && !moves.values().any(|(_, q)| q == p))
        .ok_or_else(invalid)?;
    moves.retain(|_, (p, q)| p != q);
    while let Some((&first, _)) = moves.first_key_value() {
        let (id, pos) = moves
            .iter()
            .find_map(|(&id, &(_, q))| (!occupied.contains(&q)).then_some((id, q)))
            .unwrap_or((first, spare));
        let (prev, end) = moves.remove(id).ok_or_else(invalid)?;
        if !occupied.remove(&prev) || !occupied.insert(pos) {
            return Err(invalid());
        }
        changes.push(("role_move", json!({"role":id,"pos":pos})));
        if end != pos {
            moves.insert(id, (pos, end));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_preserve_unique_positions_at_each_intermediate_holder() {
        let mut changes = Vec::new();
        move_roles(
            &mut changes,
            BTreeMap::from([("a", (1, 3)), ("b", (2, 1)), ("c", (3, 2)), ("d", (4, 4))]),
        )
        .unwrap();
        let mut current = BTreeMap::from([("a", 1), ("b", 2), ("c", 3), ("d", 4)]);
        assert_eq!(changes.len(), 4);
        for (kind, body) in &changes {
            assert_eq!(*kind, "role_move");
            let next = body["pos"].as_i64().unwrap();
            assert!(!current.values().any(|pos| *pos == next));
            current.insert(body["role"].as_str().unwrap(), next);
        }
        assert_eq!(
            current,
            BTreeMap::from([("a", 3), ("b", 1), ("c", 2), ("d", 4)])
        );
    }
}
