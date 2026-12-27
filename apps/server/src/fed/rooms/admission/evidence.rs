//! A hosted name can be reused. Tie every operation to the account id or
//! remote directory entry and to the original signed invitation for this key.
use super::*;

#[derive(Clone)]
pub(in crate::fed::rooms) struct Seat {
    pub name: String,
    pub ik: String,
    pub dk: String,
    pub door: String,
    pub joined: bool,
    pub local: bool,
}

impl Seat {
    pub async fn named(tx: &mut AnyConnection, room: &Room, name: &str) -> Result<Self, ApiError> {
        let ik: String =
            sqlx::query_scalar("SELECT ik FROM fed_room_identities WHERE room=$1 AND member=$2")
                .bind(&room.id)
                .bind(name)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(not_found)?;
        Self::key(tx, room, &ik).await
    }

    pub async fn key(tx: &mut AnyConnection, room: &Room, ik: &str) -> Result<Self, ApiError> {
        let row = sqlx::query(
            "SELECT i.member,i.dk,i.door,i.joined,i.uid FROM fed_room_identities i
             WHERE i.room=$1 AND i.ik=$2 AND (
              (i.uid IS NOT NULL AND EXISTS(SELECT 1 FROM users u WHERE u.uid=i.uid AND u.username=i.member))
              OR (i.uid IS NULL AND i.secrets IS NULL AND NOT EXISTS(SELECT 1 FROM users WHERE username=i.member)
                  AND EXISTS(SELECT 1 FROM fed_people p WHERE p.name=i.member AND p.host=i.door
                    AND p.name=p.username || '@' || p.host AND p.gone_at IS NULL)))",
        )
        .bind(&room.id).bind(ik).fetch_optional(tx).await?.ok_or_else(not_found)?;
        let seat = Self {
            name: row.try_get(0)?,
            ik: ik.into(),
            dk: row.try_get(1)?,
            door: row.try_get(2)?,
            joined: row.try_get::<i64, _>(3)? == 1,
            local: row.try_get::<Option<i64>, _>(4)?.is_some(),
        };
        if !account(seat.account()?) || (seat.door == room.home && seat.local != room.local_home())
        {
            return Err(invalid());
        }
        Ok(seat)
    }

    pub fn account(&self) -> Result<&str, ApiError> {
        if self.local {
            Ok(&self.name)
        } else {
            self.name
                .strip_suffix(&format!("@{}", self.door))
                .ok_or_else(invalid)
        }
    }

    pub async fn present(&self, tx: &mut AnyConnection, room: &Room) -> Result<bool, ApiError> {
        let row: Option<(i64, i64, i64)> = sqlx::query_as(
            "SELECT gate,is_admin,perms FROM members WHERE server=$1 AND username=$2",
        )
        .bind(&room.server)
        .bind(&self.name)
        .fetch_optional(tx)
        .await?;
        match row {
            None => Ok(false),
            Some((0, admin, 0))
                if admin == i64::from(room.local_home() && self.ik == room.owner) =>
            {
                Ok(true)
            }
            _ => Err(invalid()),
        }
    }

    pub async fn live(
        &self,
        tx: &mut AnyConnection,
        room: &Room,
        now: i64,
    ) -> Result<(), ApiError> {
        if !self.joined || !self.present(tx, room).await? {
            return Err(not_found());
        }
        member(tx, &room.server, &self.name, now).await?;
        let row = entry(tx, room, self, None).await?;
        if row["m"] != "join" || row["devs"] != json!([self.dk]) {
            return Err(invalid());
        }
        Ok(())
    }
}

/// Resolve from the same admitted ACL as role evaluation. Checking the
/// invitation prevents a changed projection from substituting another
/// account for a signed destination. For a denial we also need the *exact*
/// effective removal, even when another event would yield the same status.
pub(in crate::fed::rooms) async fn entry(
    tx: &mut AnyConnection,
    room: &Room,
    seat: &Seat,
    change: Option<&Event>,
) -> Result<Value, ApiError> {
    let replica = replica(tx, &room.id, None).await?;
    let owner = room.owner.clone();
    let local_home = room.local_home();
    let check_custody = seat.door != room.home && (local_home || seat.local);
    // Only the account's own door and the home know the relay admission
    // tag. A lost projection of a signed tag must not become a legacy seat.
    let custody: Option<String> = if check_custody {
        sqlx::query_scalar("SELECT binding FROM fed_room_custody WHERE room=$1 AND ik=$2")
            .bind(&room.id)
            .bind(&seat.ik)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        None
    };
    let name = seat.account()?.to_owned();
    let seat = seat.clone();
    let change = change.map(|event| event.id.clone());
    work(move || {
        let mut acl = replica.restore()?;
        let mut summary = acl.fresh_summary();
        let ix = &acl.r.acl.ix;
        let evaluated = acl.r.acl.evaluation(&acl.r.store);
        let verdict = evaluated.borrow();
        if summary["rules"] != engine::RULES || summary["owners"] != json!([owner]) {
            return Err(invalid());
        }
        if let Some(id) = change {
            let i = *ix.at.get(id.as_str()).ok_or_else(invalid)?;
            if !verdict.in_s(i) || verdict.is_void_i(i) {
                return Err(invalid());
            }
        }
        if owner == seat.ik {
            let genesis = &ix.ev[ix.genesis.ok_or_else(invalid)?];
            let descriptor = genesis.c.get("shared").ok_or_else(invalid)?;
            if *genesis.dev != seat.dk
                || descriptor["owner"] != name
                || descriptor["home"] != seat.door
            {
                return Err(invalid());
            }
        } else {
            let [add] = ix
                .add_ev
                .get(seat.ik.as_str())
                .ok_or_else(invalid)?
                .as_slice()
            else {
                return Err(invalid());
            };
            let grant = &ix.ev[*add];
            let body = &grant.c;
            if *grant.a != owner
                || (check_custody && body.get("seat").and_then(Value::as_str) != custody.as_deref())
                || body.get("account").and_then(Value::as_str) != Some(name.as_str())
                || body.get("host").and_then(Value::as_str) != Some(seat.door.as_str())
                || body.get("dk").and_then(Value::as_str) != Some(seat.dk.as_str())
            {
                return Err(invalid());
            }
        }
        let mut row = summary["members"]
            .get_mut(&seat.ik)
            .ok_or_else(invalid)?
            .take();
        if row["m"] == "join"
            && (row["devs"] != json!([seat.dk]) || (owner != seat.ik && row["via"] != owner))
        {
            return Err(invalid());
        }
        if row["m"] == "ban" {
            // The historic moderator may since have left and joined under
            // a new identity. Resolve the original signed name for the ban,
            // independently of the current rank used for lifting it.
            let by = row["by"].as_str().ok_or_else(invalid)?;
            let genesis = &ix.ev[ix.genesis.ok_or_else(invalid)?];
            let shared = genesis.c.get("shared").ok_or_else(invalid)?;
            let home = shared["home"].as_str().ok_or_else(invalid)?;
            let user = if by == owner {
                shared["owner"].as_str().ok_or_else(invalid)?
            } else {
                let [grant] = ix.add_ev.get(by).ok_or_else(invalid)?.as_slice() else {
                    return Err(invalid());
                };
                let invitation = &ix.ev[*grant];
                if *invitation.a != owner
                    || invitation.c.get("host").and_then(Value::as_str) != Some(home)
                {
                    return Err(invalid());
                }
                invitation
                    .c
                    .get("account")
                    .and_then(Value::as_str)
                    .filter(|user| account(user))
                    .ok_or_else(invalid)?
            };
            row["banner"] = if local_home {
                json!(user)
            } else {
                json!(format!("{user}@{home}"))
            };
        }
        Ok(row)
    })
    .await
}
