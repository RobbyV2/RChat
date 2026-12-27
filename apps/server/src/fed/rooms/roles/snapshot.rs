use super::*;

// Positions are unique here. Hosted tie breaks use older integer ids,
// whereas P2P compares event ids. A tie could reverse who outranks whom.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub roles: BTreeMap<i64, Role>,
    pub held: BTreeSet<(i64, String)>,
}

/// The signed ids and timeouts belong to the evaluator. Hosted integer
/// role ids are looked up under the server lock, never copied over the wire.
pub(super) struct View {
    pub snapshot: Snapshot,
    pub ids: BTreeMap<i64, String>,
    pub members: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Role {
    pub name: String,
    pub color: u32,
    pub pos: i64,
    pub bits: u32,
}

impl Role {
    pub(super) fn validate(&self) -> Result<(), ApiError> {
        self.hosted_bits()?;
        if !(0..=i32::MAX as i64).contains(&self.pos)
            || self.color > 0xff_ffff
            || self.name.is_empty()
            || self.name.trim() != self.name
            || self.name.chars().count() > api::NAME_MAX
            || self.name.chars().any(api::names::hidden_char)
        {
            return Err(unsupported());
        }
        Ok(())
    }

    // Rules 6 lack some hosted bits (including ViewMembers). A lossy
    // conversion or granting a capability with no shared write path would
    // give the two holders different authority. Check both directions.
    pub fn hosted_bits(&self) -> Result<Mask, ApiError> {
        use rchat_perms::registry::value;
        let supported = masks::BASE
            | access::perms::held::DELETE
            | value("Kick")
            | value("BanMembers")
            | value("ManageProfiles")
            | value("TimeoutMembers");
        let bits = from_wire(self.bits, engine::RULES);
        if to_wire(bits, engine::RULES, 0) != self.bits || bits & !supported != 0 {
            return Err(unsupported());
        }
        Ok(bits)
    }
}

impl Snapshot {
    pub async fn independent(
        &self,
        state: &AppState,
        tx: &mut AnyConnection,
        room: &Room,
    ) -> Result<(), ApiError> {
        if self.roles.len() as i64 > state.limits.server_roles_max {
            return Err(unsupported());
        }
        // Never pin grants that an external group, a timed automation or a
        // member's onboarding answers can withdraw independently of the owner.
        if !self.roles.is_empty()
            && (state
                .sso
                .config
                .group_map
                .0
                .values()
                .flatten()
                .any(|grant| grant.role.is_some() && grant.server.to_lowercase() == room.server)
                || sqlx::query(
                    "SELECT 1 FROM servers WHERE name=$1 AND role_memory_by IS NOT NULL
             UNION ALL SELECT 1 FROM sso_grants WHERE server=$1 AND role_id<>0
             UNION ALL SELECT 1 FROM automation_marks WHERE server=$1
             UNION ALL SELECT 1 FROM server_onboarding WHERE server=$1 AND enabled<>0
             UNION ALL SELECT 1 FROM member_onboarding WHERE server=$1 AND granted<>'[]'
             LIMIT 1",
                )
                .bind(&room.server)
                .fetch_optional(&mut *tx)
                .await?
                .is_some())
        {
            return Err(unsupported());
        }
        Ok(())
    }

    fn add(&mut self, role: Role) -> Result<(), ApiError> {
        role.validate()?;
        if self.roles.len() >= MAX_ROLES || self.roles.insert(role.pos, role).is_some() {
            return Err(unsupported());
        }
        Ok(())
    }

    fn assign(&mut self, pos: i64, ik: &str, owner: &str) -> Result<(), ApiError> {
        if self.held.len() >= MAX_ASSIGNMENTS
            || ik == owner
            || !self.roles.contains_key(&pos)
            || !self.held.insert((pos, ik.to_owned()))
        {
            return Err(unsupported());
        }
        Ok(())
    }

    pub async fn hosted(tx: &mut AnyConnection, room: &Room) -> Result<Self, ApiError> {
        let mut out = Self::default();
        // The single genesis owner is an administrator only on the home.
        // A hosted promotion must never turn into a new room moderator.
        let admins: Vec<(Option<String>, i64, i64)> = sqlx::query_as(
            "SELECT i.ik,m.perms,m.gate FROM members m LEFT JOIN fed_room_identities i
             ON i.room=$2 AND i.member=m.username AND i.joined=1
             AND EXISTS(SELECT 1 FROM users u WHERE u.uid=i.uid AND u.username=i.member)
             WHERE m.server=$1 AND m.is_admin<>0 LIMIT 2",
        )
        .bind(&room.server)
        .bind(&room.id)
        .fetch_all(&mut *tx)
        .await?;
        let valid = match admins.as_slice() {
            [] if !room.local_home() => true,
            [] => sqlx::query(
                "SELECT 1 FROM fed_room_identities i WHERE i.room=$1 AND i.ik=$2
                 AND ((i.joined=0 AND i.secrets IS NULL)
                   OR NOT EXISTS(SELECT 1 FROM users u WHERE u.uid=i.uid AND u.username=i.member))
                 AND NOT EXISTS(SELECT 1 FROM members m WHERE m.server=$3 AND m.username=i.member)",
            )
            .bind(&room.id)
            .bind(&room.owner)
            .bind(&room.server)
            .fetch_optional(&mut *tx)
            .await?
            .is_some(),
            [(Some(ik), 0, 0)] => room.local_home() && ik == &room.owner,
            _ => false,
        };
        if !valid {
            return Err(unsupported());
        }
        let roles = sqlx::query(
            "SELECT r.name,r.color,r.position,r.perms,
                CASE WHEN r.mentionable=0 AND r.display_position IS NULL AND r.hoist=0
                 AND r.icon IS NULL AND r.color_names=1 AND r.disappear_seconds=0
                 AND r.requires_totp=0 AND s.mod_totp=0 AND s.roles_order_confirmed=1
                 AND s.everyone_perms IS NULL THEN 1 ELSE 0 END
             FROM roles r JOIN servers s ON s.name=r.server WHERE r.server=$1 LIMIT $2",
        )
        .bind(&room.server)
        .bind(MAX_ROLES as i64 + 1)
        .fetch_all(&mut *tx)
        .await?;
        for row in roles {
            let color: String = row.try_get(1)?;
            if row.try_get::<i64, _>(4)? != 1 || !api::valid_color(&color) {
                return Err(unsupported());
            }
            let bits = row.try_get::<i64, _>(3)? as Mask;
            let role = Role {
                name: row.try_get(0)?,
                color: u32::from_str_radix(&color[1..], 16).map_err(|_| unsupported())?,
                pos: row.try_get(2)?,
                bits: to_wire(bits, engine::RULES, 0),
            };
            if role.hosted_bits()? != bits {
                return Err(unsupported());
            }
            out.add(role)?;
        }
        // LEFT joins deliberately retain dangling and cross-server grants
        // so an unsupported assignment cannot vanish during conversion.
        let grants: Vec<(Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT r.position,i.ik FROM user_roles ur
             LEFT JOIN roles r ON r.id=ur.role_id AND r.server=ur.server
             LEFT JOIN members m ON m.server=ur.server AND m.username=ur.username
                 AND m.gate=0 AND m.is_admin=0
             LEFT JOIN fed_room_identities i ON i.room=$2 AND i.member=m.username
                 AND i.joined=1 AND i.door=$3
                 AND (($5=1 AND i.uid IS NOT NULL AND EXISTS(
                    SELECT 1 FROM users u WHERE u.uid=i.uid AND u.username=i.member))
                   OR ($5=0 AND i.uid IS NULL AND EXISTS(SELECT 1 FROM fed_people p
                     WHERE p.name=i.member AND p.host=i.door AND p.gone_at IS NULL)
                     AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username=i.member)))
             WHERE ur.server=$1 LIMIT $4",
        )
        .bind(&room.server)
        .bind(&room.id)
        .bind(&room.home)
        .bind(MAX_ASSIGNMENTS as i64 + 1)
        .bind(i64::from(room.local_home()))
        .fetch_all(&mut *tx)
        .await?;
        for (pos, ik) in grants {
            out.assign(
                pos.ok_or_else(unsupported)?,
                &ik.ok_or_else(unsupported)?,
                &room.owner,
            )?;
        }
        Ok(out)
    }

    pub async fn matches(&self, tx: &mut AnyConnection, room: &Room) -> Result<(), ApiError> {
        if *self != Self::evaluated(tx, room).await? {
            return Err(unsupported());
        }
        Ok(())
    }

    pub async fn evaluated(tx: &mut AnyConnection, room: &Room) -> Result<Self, ApiError> {
        Ok(View::load(tx, room).await?.snapshot)
    }

    #[cfg(test)]
    pub(super) fn from_acl(acl: &mut AclRoom, owner: &str) -> Result<Self, ApiError> {
        Ok(View::from_acl(acl, owner)?.snapshot)
    }
}

impl View {
    pub async fn load(tx: &mut AnyConnection, room: &Room) -> Result<Self, ApiError> {
        Self::checked(tx, room, None).await
    }

    /// A projected username is not proof of who owns a device. Bind every
    /// privileged account, and the subject of a timeout, to its signed
    /// invitation. Resolve a historical key only by its original identity.
    pub async fn checked(
        tx: &mut AnyConnection,
        room: &Room,
        subject: Option<&str>,
    ) -> Result<Self, ApiError> {
        let replica = replica(tx, &room.id, None).await?;
        let owner = room.owner.clone();
        let home = room.home.clone();
        let local = room.local_home();
        let subject = subject.map(str::to_owned);
        let identities: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT i.ik,i.dk,i.member,CASE
              WHEN m.username IS NULL AND ((i.joined=0 AND i.secrets IS NULL)
                 OR (i.uid IS NOT NULL AND u.uid IS NULL)) THEN 0
              WHEN i.joined=1 AND m.gate=0 AND m.perms=0 AND
                (($4=1 AND u.uid=i.uid) OR ($4=0 AND i.uid IS NULL AND i.secrets IS NULL
                 AND u.uid IS NULL AND p.name=p.username || '@' || p.host)) THEN 1
              ELSE -1 END
             FROM fed_room_identities i
             LEFT JOIN members m ON m.server=$2 AND m.username=i.member
             LEFT JOIN users u ON u.username=i.member
             LEFT JOIN fed_people p ON p.name=i.member AND p.host=i.door AND p.gone_at IS NULL
             WHERE i.room=$1 AND i.door=$3",
        )
        .bind(&room.id)
        .bind(&room.server)
        .bind(&room.home)
        .bind(i64::from(local))
        .fetch_all(&mut *tx)
        .await?;
        work(move || {
            let mut acl = replica.restore()?;
            let mut view = Self::from_acl(&mut acl, &owner)?;
            let mut required: BTreeSet<_> = view
                .snapshot
                .held
                .iter()
                .map(|(_, ik)| ik.clone())
                .collect();
            required.insert(owner.clone());
            required.extend(subject.iter().cloned());
            let ix = &acl.r.acl.ix;
            for (ik, dk, member, state) in identities {
                if !required.remove(&ik) {
                    continue;
                }
                // Account teardown can precede a signed leave. Do not
                // excuse a lost grant while the membership still exists.
                if state == 0 && subject.as_ref() != Some(&ik) {
                    view.snapshot.held.retain(|(_, held)| *held != ik);
                    continue;
                }
                let row = view.members.get(&ik).ok_or_else(invalid)?;
                if state != 1 || row["m"] != "join" || row["devs"] != json!([dk]) {
                    return Err(invalid());
                }
                let name = if local {
                    member.as_str()
                } else {
                    member
                        .strip_suffix(&format!("@{home}"))
                        .ok_or_else(invalid)?
                };
                if ik == owner {
                    let genesis = &ix.ev[ix.genesis.ok_or_else(invalid)?];
                    let descriptor = genesis.c.get("shared").ok_or_else(invalid)?;
                    if *genesis.dev != dk
                        || descriptor["owner"] != name
                        || descriptor["home"] != home
                    {
                        return Err(invalid());
                    }
                } else {
                    let [add] = ix.add_ev.get(ik.as_str()).ok_or_else(invalid)?.as_slice() else {
                        return Err(invalid());
                    };
                    let body = &ix.ev[*add].c;
                    if row["via"] != owner
                        || body.get("account").and_then(Value::as_str) != Some(name)
                        || body.get("host").and_then(Value::as_str) != Some(home.as_str())
                        || body.get("dk").and_then(Value::as_str) != Some(dk.as_str())
                    {
                        return Err(invalid());
                    }
                }
            }
            if !required.is_empty() {
                return Err(invalid());
            }
            Ok(view)
        })
        .await
    }

    /// Project only effective grants. A correctly signed event that the
    /// evaluator cut or whose author isn't the owner must never grant rights.
    pub(super) fn from_acl(acl: &mut AclRoom, owner: &str) -> Result<Self, ApiError> {
        let sum = acl.fresh_summary();
        if sum["rules"] != engine::RULES
            || sum["owners"] != json!([owner])
            || sum["everyone"] != everyone_bits()
            || from_wire(everyone_bits(), engine::RULES) != masks::BASE & P2P_V6.known
        {
            return Err(invalid());
        }
        let mut out = Snapshot::default();
        let mut by_id = BTreeMap::new();
        let mut signed = BTreeSet::new();
        let mut created = BTreeSet::new();
        let mut changes = false;
        let mut overwrites = false;
        let mut assignments = 0;
        for e in &acl.r.acl.ix.ev {
            match &*e.t {
                // Admission separately verifies and projects membership.
                // A removal cuts earlier grants even after a fresh join.
                "genesis" | "join" | "mark" => continue,
                "kick" | "leave" | "ban" | "unban" | "host_ban" => changes = true,
                // Channel shape and the effective overwrite projection are
                // checked by their own handlers. None confer role authority.
                "add" | "partner" | "channel" | "category" | "chcat" | "chsep"
                    if &*e.a == owner =>
                {
                    continue;
                }
                "settings" | "colors" | "member_list" | "profile_mode" | "about"
                    if &*e.a == owner =>
                {
                    continue;
                }
                "profile" | "profile_reset" => continue,
                "chperm" if &*e.a == owner => overwrites = true,
                "role_create" if &*e.a == owner => {
                    let raw = Value::Object((*e.c).clone());
                    let role: Role = serde_json::from_value(raw).map_err(|_| invalid())?;
                    role.validate()?;
                    created.insert(&*e.id);
                }
                "assign" if &*e.a == owner && e.c.len() == 2 => {
                    let field = |key| e.c.get(key).and_then(Value::as_str).ok_or_else(invalid);
                    signed.insert((field("role")?, field("to")?));
                    assignments += 1;
                }
                "role_del" | "revoke" if &*e.a == owner => changes = true,
                "role_move" | "role_meta" | "role_bits" if &*e.a == owner => continue,
                "timeout" => continue,
                _ => return Err(unsupported()),
            }
        }
        if !overwrites && sum["overwrites"] != json!({}) {
            return Err(invalid());
        }
        let mut ids = BTreeMap::new();
        for (id, raw) in sum["roles"].as_object().ok_or_else(invalid)? {
            if !created.contains(id.as_str()) {
                return Err(invalid());
            }
            let role: Role = serde_json::from_value(raw.clone()).map_err(|_| invalid())?;
            by_id.insert(id.as_str(), role.pos);
            ids.insert(role.pos, id.clone());
            out.add(role)?;
        }
        for (ik, member) in sum["members"].as_object().ok_or_else(invalid)? {
            let roles = member["roles"].as_array().ok_or_else(invalid)?;
            if member.get("admin").is_some() || (!roles.is_empty() && member["m"] != "join") {
                return Err(invalid());
            }
            for id in roles {
                let id = id.as_str().ok_or_else(invalid)?;
                if !signed.contains(&(id, ik.as_str())) {
                    return Err(invalid());
                }
                let pos = *by_id.get(id).ok_or_else(invalid)?;
                out.assign(pos, ik, owner)?;
            }
        }
        // Before any removals each seed grant and creation must have
        // survived evaluation exactly once, including on checkpoint import.
        if !changes && (assignments != out.held.len() || created.len() != out.roles.len()) {
            return Err(invalid());
        }
        Ok(Self {
            snapshot: out,
            ids,
            members: sum["members"].as_object().ok_or_else(invalid)?.clone(),
        })
    }
}
