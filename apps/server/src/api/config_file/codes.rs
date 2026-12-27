use super::*;

async fn live_count(conn: &mut AnyConnection, now: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM registration_codes WHERE revoked_at IS NULL AND (expires_at IS NULL OR expires_at>$1) AND (max_uses IS NULL OR uses<max_uses)")
        .bind(now).fetch_one(conn).await
}

/// Resolve on lookup, never on the configurable key. Release obsolete keys
/// first so swapping two entries works in either order without resetting uses.
pub(super) async fn reconcile(
    conn: &mut AnyConnection,
    file: &mut File,
    ids: &profiles::Ids,
    limits: &Limits,
    now: i64,
) -> anyhow::Result<()> {
    let initial_count = live_count(conn, now).await?;
    let wanted: BTreeMap<_, _> = file.codes.iter().map(|(k, c)| (&c.digest, k)).collect();
    for row in sqlx::query("SELECT id,lookup,config_key FROM registration_codes WHERE source='file' AND revoked_at IS NULL")
        .fetch_all(&mut *conn).await? {
        let id:i64=row.try_get(0)?;
        let lookup:String=row.try_get(1)?;
        let key:Option<String>=row.try_get(2)?;
        match wanted.get(&lookup) {
            Some(k) if Some(k.as_str())==key.as_deref() => {}
            Some(_) => {
                sqlx::query("UPDATE registration_codes SET config_key=NULL WHERE id=$1").bind(id).execute(&mut *conn).await?;
            }
            None => {
                // No longer file-owned. A later issue on the site can revive
                // the same lookup, but cannot change its lifetime uses.
                sqlx::query("UPDATE registration_codes SET source='site',revoked_at=$1,config_key=NULL WHERE id=$2")
                    .bind(now).bind(id).execute(&mut *conn).await?;
                instance_audit::record_config(conn,"registration.code_revoke",None,json!({"id":id,"via":"file"}),now).await?;
            }
        }
    }
    let lock = if conn.backend_name() == "PostgreSQL" {
        " FOR UPDATE"
    } else {
        ""
    };
    let sql = format!(
        "SELECT id,label,profile_id,max_uses,uses,expires_at,revoked_at,used_up_at,created_at,source,config_key,grants_site_admin FROM registration_codes WHERE lookup=$1{lock}"
    );
    for (key, c) in &file.codes {
        let section = format!("registration_codes.{key}");
        let profile = profiles::id(ids, c.profile.as_deref());
        let allowed = access_profiles::prepare_registration(conn, profile, &[], &c.servers).await;
        match allowed {
            Err(e) => {
                file.notes.error(&section, "profile", e);
                continue;
            }
            Ok((_, servers)) if c.servers.iter().any(|s| !servers.contains(s)) => {
                file.notes.error(
                    &section,
                    "servers",
                    "a selected server is outside this profile",
                );
                continue;
            }
            _ => {}
        }
        let old = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&c.digest)
            .fetch_optional(&mut *conn)
            .await?;
        let (id, action, servers_changed, expiry) = if let Some(r) = old {
            let id: i64 = r.try_get(0)?;
            let source: String = r.try_get(9)?;
            if source == "console" || r.try_get::<i64, _>(11)? != 0 {
                file.notes.error(
                    &section,
                    "lookup",
                    "a console code cannot be managed by the file",
                );
                continue;
            }
            let used: i64 = r.try_get(4)?;
            let spent = c.max_uses.is_some_and(|n| used >= n);
            if spent {
                file.notes
                    .warn(&section, "uses", "this registration code is used up");
            }
            let expiry = c.expiry(r.try_get(8)?);
            let revoked = r.try_get::<Option<i64>, _>(6)?.is_some();
            let servers: Vec<String> = sqlx::query_scalar(
                "SELECT server FROM registration_code_servers WHERE code_id=$1 ORDER BY server",
            )
            .bind(id)
            .fetch_all(&mut *conn)
            .await?;
            let servers_changed = servers != c.servers;
            let same = source == "file"
                && !revoked
                && r.try_get::<Option<String>, _>(10)?.as_deref() == Some(key)
                && r.try_get::<Option<String>, _>(1)? == c.label
                && r.try_get::<Option<i64>, _>(2)? == profile
                && r.try_get::<Option<i64>, _>(3)? == c.max_uses
                && r.try_get::<Option<i64>, _>(5)? == expiry
                && r.try_get::<Option<i64>, _>(7)?.is_some() == spent;
            if same && !servers_changed {
                continue;
            }
            if !same {
                sqlx::query("UPDATE registration_codes SET source='file',config_key=$1,label=$2,profile_id=$3,max_uses=$4,expires_at=$5,revoked_at=NULL,used_up_at=CASE WHEN $6=1 THEN COALESCE(used_up_at,$7) ELSE NULL END WHERE id=$8")
                    .bind(key).bind(&c.label).bind(profile).bind(c.max_uses).bind(expiry).bind(i64::from(spent))
                    .bind(now).bind(id).execute(&mut *conn).await?;
            }
            (
                id,
                if revoked {
                    "registration.code_revive"
                } else {
                    "registration.code_update"
                },
                servers_changed,
                expiry,
            )
        } else {
            if c.is_exported_lookup() {
                file.notes.error(
                    &section,
                    "lookup",
                    "lookup does not name a registration code in this database",
                );
                continue;
            }
            let expiry = c.expiry(now);
            let id=sqlx::query_scalar("INSERT INTO registration_codes(source,config_key,lookup,label,profile_id,max_uses,expires_at,created_at) VALUES('file',$1,$2,$3,$4,$5,$6,$7) RETURNING id")
                .bind(key).bind(&c.digest).bind(&c.label).bind(profile).bind(c.max_uses).bind(expiry).bind(now)
                .fetch_one(&mut *conn).await?;
            (
                id,
                "registration.code_create",
                !c.servers.is_empty(),
                expiry,
            )
        };
        if servers_changed {
            sqlx::query("DELETE FROM registration_code_servers WHERE code_id=$1")
                .bind(id)
                .execute(&mut *conn)
                .await?;
            for server in &c.servers {
                sqlx::query("INSERT INTO registration_code_servers(code_id,server) VALUES($1,$2)")
                    .bind(id)
                    .bind(server)
                    .execute(&mut *conn)
                    .await?;
            }
        }
        instance_audit::record_config(conn,action,None,json!({
            "via":"file","id":id,"label":c.label,"profile_id":profile,"max_uses":c.max_uses,"expires_at":expiry,"servers":c.servers
        }),now).await?;
    }
    // A newly lowered cap must still allow retirement of existing entries.
    if live_count(conn, now).await? > limits.registration_codes_live_max.max(initial_count) {
        file.notes
            .error("registration_codes", "", "too many live registration codes");
    }
    file.notes.check()
}
