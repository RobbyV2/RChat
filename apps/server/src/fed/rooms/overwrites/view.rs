//! Resolve the evaluator's stable keys against this holder's own projection.
use super::*;
use crate::api::access::perms::{perm_columns, perm_row};
use rchat_p2p_native::core::acl::limits::AGREED;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct View {
    pub signed: Rows,
    channels: BTreeMap<String, i64>,
    subjects: BTreeMap<String, String>,
    by_channel: BTreeMap<i64, String>,
    by_subject: BTreeMap<String, String>,
}

impl View {
    fn subject(&mut self, wire: String, local: String) -> Result<(), ApiError> {
        if self.subjects.insert(wire.clone(), local.clone()).is_some()
            || self.by_subject.insert(local, wire).is_some()
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn wire(&self, id: i64, subject: &str) -> Result<Key, ApiError> {
        Ok((
            self.by_channel.get(&id).ok_or_else(unsupported)?.clone(),
            self.by_subject
                .get(subject)
                .ok_or_else(unsupported)?
                .clone(),
        ))
    }

    pub fn local(&self, key: &Key) -> Result<(i64, &str), ApiError> {
        Ok((
            *self.channels.get(&key.0).ok_or_else(invalid)?,
            self.subjects.get(&key.1).ok_or_else(invalid)?,
        ))
    }

    pub async fn load(tx: &mut AnyConnection, room: &Room) -> Result<Self, ApiError> {
        let replica = replica(tx, &room.id, None).await?;
        let owner = room.owner.clone();
        let (summary, invitations) = work(move || {
            let mut acl = replica.restore()?;
            let summary = acl.fresh_summary();
            let ix = &acl.r.acl.ix;
            let genesis = &ix.ev[ix.genesis.ok_or_else(invalid)?];
            if summary["rules"] != engine::RULES || summary["owners"] != json!([owner]) {
                return Err(invalid());
            }
            let mut invitations = BTreeMap::new();
            for event in &ix.ev {
                if &*event.t == "chperm" {
                    if *event.a != owner || event.dev != genesis.dev {
                        return Err(invalid());
                    }
                    Change::parse(Value::Object((*event.c).clone()))?;
                }
                if &*event.t == "add" && *event.a == owner {
                    let field = |k| {
                        event
                            .c
                            .get(k)
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .ok_or_else(invalid)
                    };
                    let grant = (field("account")?, field("host")?, field("dk")?);
                    if invitations.insert(field("to")?, grant).is_some() {
                        return Err(invalid());
                    }
                }
            }
            Ok((summary, invitations))
        })
        .await?;
        let mut view = Self::default();
        view.subject("r:everyone".into(), "everyone".into())?;
        let channels: Vec<(String, i64, String)> = sqlx::query_as(
            "SELECT f.ch,c.id,c.name FROM fed_room_channels f JOIN channels c ON c.id=f.channel
             WHERE f.room=$1 AND c.server=$2 AND c.kind='text' AND c.subkind=''
               AND c.restrict_view=0 AND c.restrict_send=0",
        )
        .bind(&room.id)
        .bind(&room.server)
        .fetch_all(&mut *tx)
        .await?;
        for (ch, id, name) in channels {
            let signed = &summary["channels"][&ch];
            if signed["gone"] == true || signed["kind"] != "text" || signed["name"] != name {
                return Err(invalid());
            }
            view.channels.insert(ch.clone(), id);
            view.by_channel.insert(id, ch);
        }
        let positions: Vec<(i64, i64)> =
            sqlx::query_as("SELECT position,id FROM roles WHERE server=$1")
                .bind(&room.server)
                .fetch_all(&mut *tx)
                .await?;
        let len = positions.len();
        let mut positions: BTreeMap<_, _> = positions.into_iter().collect();
        if positions.len() != len {
            return Err(invalid());
        }
        for (role, body) in summary["roles"].as_object().ok_or_else(invalid)? {
            let pos = body["pos"].as_i64().ok_or_else(invalid)?;
            let id = positions.remove(&pos).ok_or_else(invalid)?;
            view.subject(format!("r:{role}"), format!("r:{id}"))?;
        }
        if !positions.is_empty() {
            return Err(invalid());
        }
        // Never translate a name alone. The signed add, joined device,
        // membership, and immutable local uid or qualified peer must agree.
        let identities = sqlx::query(
            "SELECT i.ik,i.dk,i.member,i.door,i.uid,
             CASE WHEN i.joined=0 AND i.secrets IS NULL AND m.username IS NULL THEN 0
                  WHEN i.joined=1 AND m.gate=0 AND (
                    (i.uid=u.uid AND i.secrets IS NOT NULL AND u.password_hash<>'!purging') OR
                    (i.uid IS NULL AND i.secrets IS NULL AND u.uid IS NULL AND p.name=p.username || '@' || p.host))
                  THEN 1 ELSE -1 END
             FROM fed_room_identities i LEFT JOIN members m ON m.server=$2 AND m.username=i.member
             LEFT JOIN users u ON u.username=i.member
             LEFT JOIN fed_people p ON p.name=i.member AND p.host=i.door AND p.gone_at IS NULL
             WHERE i.room=$1",
        ).bind(&room.id).bind(&room.server).fetch_all(&mut *tx).await?;
        let mut retired = BTreeSet::new();
        for row in identities {
            let ik: String = row.try_get(0)?;
            let member = &summary["members"][&ik];
            let state: i64 = row.try_get(5)?;
            let local = row.try_get::<Option<i64>, _>(4)?.is_some();
            // A copy can detach its own account before the signed departure
            // arrives. At the home, only a confirmed removal retires a rule.
            let detached = !room.local_home() && local && member["m"] == "join";
            if state == 0 && (member["rem"].is_string() || detached) {
                retired.insert(format!("u:{ik}"));
                continue;
            }
            if state != 1 || member["m"] != "join" || ik == room.owner {
                continue;
            }
            let Some((name, host, dk)) = invitations.get(&ik) else {
                continue;
            };
            let account = if local {
                name.clone()
            } else {
                format!("{name}@{host}")
            };
            if row.try_get::<String, _>(1)? == *dk
                && row.try_get::<String, _>(2)? == account
                && row.try_get::<String, _>(3)? == *host
                && member["devs"] == json!([dk])
                && member["via"] == room.owner
            {
                view.subject(format!("u:{ik}"), format!("u:{account}"))?;
            }
        }
        for (ch, rules) in summary["overwrites"].as_object().ok_or_else(invalid)? {
            let rules = rules.as_object().ok_or_else(invalid)?;
            if rules.len() > AGREED.overwrites as usize {
                return Err(unsupported());
            }
            for (subject, value) in rules {
                let rule: Rule = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
                rule.masks()?;
                if retired.contains(subject) {
                    continue;
                }
                let key = (ch.clone(), subject.clone());
                view.local(&key)?;
                view.signed.insert(key, rule);
            }
        }
        Ok(view)
    }

    pub async fn hosted(&self, tx: &mut AnyConnection, server: &str) -> Result<Rows, ApiError> {
        let sql = format!(
            "SELECT c.id,{} FROM channel_perms p JOIN channels c ON c.id=p.channel_id
            WHERE c.server=$1 ORDER BY c.id,p.subject LIMIT $2",
            perm_columns("p")
        );
        // Bound the projection by the mapped channels and protocol limit.
        // Lowering a new-offer limit must never truncate a previously accepted room.
        let max = (self.channels.len() as i64).saturating_mul(AGREED.overwrites);
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(server)
            .bind(max.saturating_add(1))
            .fetch_all(tx)
            .await?;
        if rows.len() as i64 > max {
            return Err(unsupported());
        }
        let mut out = Rows::new();
        let mut counts = BTreeMap::new();
        for row in rows {
            let id = row.try_get(0)?;
            let stored = perm_row(&row, 1)?;
            let key = self.wire(id, &stored.subject)?;
            let count = counts.entry(id).or_insert(0_i64);
            *count += 1;
            if *count > AGREED.overwrites || out.insert(key, Rule::hosted(&stored)?).is_some() {
                return Err(unsupported());
            }
        }
        Ok(out)
    }

    pub async fn checked(tx: &mut AnyConnection, room: &Room) -> Result<Self, ApiError> {
        let view = Self::load(tx, room).await?;
        if view.hosted(tx, &room.server).await? != view.signed {
            return Err(unsupported());
        }
        Ok(view)
    }
}
