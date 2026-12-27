use super::*;
use rchat_access_policy::resolve::Warning;

/// A row with a NULL uid means the name was unclaimed on its first apply.
/// Never fill it from a later name lookup alone. A non-NULL uid is permanent.
async fn bind(
    conn: &mut AnyConnection,
    name: &str,
    explicit: Option<i64>,
    current: Option<(i64, i64)>,
    now: i64,
    out: &mut Changes,
) -> sqlx::Result<Option<i64>> {
    let prior: Option<Option<i64>> =
        sqlx::query_scalar("SELECT uid FROM config_users WHERE name=$1")
            .bind(name)
            .fetch_optional(&mut *conn)
            .await?;
    let candidate = match prior {
        Some(Some(bound)) => Some(bound),
        Some(None) => explicit,
        None => explicit.or(current.map(|(uid, _)| uid)),
    };
    let matched =
        current.filter(|(uid, _)| candidate == Some(*uid) && explicit.is_none_or(|n| n == *uid));
    if prior.is_none() {
        sqlx::query("INSERT INTO config_users(name,uid,first_seen) VALUES($1,$2,$3)")
            .bind(name)
            .bind(matched.map(|p| p.0))
            .bind(now)
            .execute(&mut *conn)
            .await?;
    } else if let (Some(None), Some((uid, _))) = (prior, matched) {
        sqlx::query("UPDATE config_users SET uid=$1 WHERE name=$2 AND uid IS NULL")
            .bind(uid)
            .bind(name)
            .execute(&mut *conn)
            .await?;
    }
    if let Some((uid, created_at)) = matched
        && prior.flatten().is_none()
    {
        out.bindings.push(ConfigBinding {
            username: name.to_owned(),
            uid,
            created_at,
        });
    }
    Ok(matched.map(|p| p.0))
}

async fn role(
    conn: &mut AnyConnection,
    name: &str,
    uid: i64,
    grant: bool,
    now: i64,
    changes: &mut Changes,
) -> anyhow::Result<()> {
    let changed=sqlx::query("UPDATE users SET is_site_admin=$1,site_admin_source=$2,site_admin_at=$3,site_admin_by=NULL WHERE uid=$4 AND username=$5 AND is_site_admin<>$1")
        .bind(i64::from(grant)).bind(grant.then_some("file")).bind(grant.then_some(now))
        .bind(uid).bind(name).execute(&mut *conn).await?.rows_affected();
    if changed == 0 {
        return Ok(());
    }
    crate::api::auth::end_sessions(conn, name, None, now).await?;
    let action = if grant {
        "site_admin.grant"
    } else {
        "site_admin.revoke"
    };
    instance_audit::record_config(
        conn,
        action,
        Some(name),
        json!({"uid":uid,"via":"file"}),
        now,
    )
    .await?;
    changes.revoked.push((uid, name.to_owned(), grant));
    Ok(())
}

async fn exceptions(
    conn: &mut AnyConnection,
    name: &str,
    uid: i64,
    values: &Rows,
    now: i64,
) -> anyhow::Result<bool> {
    let mut changed = false;
    for row in sqlx::query("SELECT key FROM user_policy WHERE uid=$1")
        .bind(uid)
        .fetch_all(&mut *conn)
        .await?
    {
        let key: String = row.try_get(0)?;
        if !values.contains_key(&key) {
            sqlx::query("DELETE FROM user_policy WHERE uid=$1 AND key=$2")
                .bind(uid)
                .bind(key)
                .execute(&mut *conn)
                .await?;
            changed = true;
        }
    }
    for (key, v) in values {
        changed |= sqlx::query("INSERT INTO user_policy(uid,key,value,source,set_at) VALUES($1,$2,$3,'file',$4) ON CONFLICT(uid,key) DO UPDATE SET value=excluded.value,source='file',set_by=NULL,set_at=excluded.set_at WHERE user_policy.value<>excluded.value OR user_policy.source<>'file'")
            .bind(uid).bind(key).bind(v.to_string()).bind(now).execute(&mut *conn).await?.rows_affected()>0;
    }
    if changed {
        instance_audit::record_config(
            conn,
            "profile.exception",
            Some(name),
            json!({"uid":uid,"via":"file","values":values}),
            now,
        )
        .await?;
    }
    Ok(changed)
}

pub(super) async fn reconcile(
    conn: &mut AnyConnection,
    file: &mut File,
    ids: &profiles::Ids,
    settings: &Settings,
    now: i64,
    changes: &mut Changes,
) -> anyhow::Result<()> {
    let mut locked = BTreeSet::new();
    let mut admins = BTreeSet::new();
    let exclusive = file.admins.exclusive == Some(true);
    let lock = if conn.backend_name() == "PostgreSQL" {
        " FOR UPDATE"
    } else {
        ""
    };
    let sql = format!(
        "SELECT uid,created_at,suspended_at,profile_id,profile_source,is_site_admin,policy_locked,site_admin_locked FROM users WHERE username=$1 AND password_hash<>'!purging'{lock}"
    );
    for (name, user) in &file.users {
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(name)
            .fetch_optional(&mut *conn)
            .await?;
        let account = row
            .as_ref()
            .map(|r| Ok::<_, sqlx::Error>((r.try_get(0)?, r.try_get(1)?)))
            .transpose()?;
        let bound = bind(conn, name, user.uid, account, now, changes).await?;
        let section = format!("users.{name}");
        // A typo in an explicit uid must not release an existing file lock.
        // Only preserve the original binding, never a later holder of the name.
        if bound.is_none()
            && let Some((uid, _)) = account
            && sqlx::query("SELECT 1 FROM config_users WHERE name=$1 AND uid=$2")
                .bind(name)
                .bind(uid)
                .fetch_optional(&mut *conn)
                .await?
                .is_some()
        {
            locked.insert(uid);
        }
        let (Some(uid), Some(r)) = (bound, row) else {
            if user.site_admin == Some(true) {
                file.notes.error(
                    &section,
                    "site_admin",
                    "cannot make this account an admin: no account it is bound to",
                );
            } else {
                file.notes.warn(&section,"uid","no account it is bound to; not applied. For an unbound name, add uid once the account exists.");
            }
            continue;
        };
        let admin = r.try_get::<i64, _>(5)? != 0;
        if user.site_admin == Some(true) {
            if !admin && r.try_get::<Option<i64>, _>(2)?.is_some() {
                file.notes.error(
                    &section,
                    "site_admin",
                    "cannot grant site administration to a suspended account",
                );
                continue;
            }
            admins.insert(uid);
        }
        locked.insert(uid);
        if r.try_get::<i64, _>(6)? != 1 || r.try_get::<i64, _>(7)? != 1 {
            sqlx::query("UPDATE users SET policy_locked=1,site_admin_locked=1 WHERE uid=$1")
                .bind(uid)
                .execute(&mut *conn)
                .await?;
        }
        if let Some(grant) = user.site_admin
            && grant != admin
        {
            role(conn, name, uid, grant, now, changes).await?;
        }
        let mut moved = false;
        if let Some(profile) = &user.profile {
            let to = profiles::id(ids, Some(profile));
            let from = r.try_get::<Option<i64>, _>(3)?;
            if to != from || r.try_get::<Option<String>, _>(4)?.as_deref() != Some("file") {
                sqlx::query("UPDATE users SET profile_id=$1,profile_source='file',policy_rev=policy_rev+1 WHERE uid=$2")
                    .bind(to).bind(uid).execute(&mut *conn).await?;
                instance_audit::record_config(conn,"profile.assign",Some(name),json!({"uid":uid,"from":from,"to":to,"via":"file","source":"file","keep_current":false}),now).await?;
                moved = from != to;
            }
        }
        let edited = match &user.exceptions {
            Some(values) => exceptions(conn, name, uid, values, now).await?,
            None => false,
        };
        if user.exceptions.is_some() || user.profile.is_some() {
            let policy = access_profiles::policy_in(conn, name, settings, None).await?;
            if policy
                .warnings()
                .iter()
                .any(|w| matches!(w, Warning::Unenforceable(_)))
            {
                file.notes.error(
                    &section,
                    "exceptions",
                    "enable the account protection before requiring it",
                );
            }
        }
        if moved || edited {
            sqlx::query("INSERT INTO profile_jobs(uid,kind,keep_current,created_at,total) VALUES($1,'apply',$2,$3,1)")
                .bind(uid).bind(i64::from(!moved)).bind(now).execute(&mut *conn).await?;
            if let WsEvent::ProtectionsChanged {
                username,
                restricted,
                next,
            } = requirements::changed(conn, settings, name, now)
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?
            {
                changes.policy.push((uid, username, restricted, next));
            }
        }
    }
    file.notes.check()?;
    for row in sqlx::query("SELECT uid,username,is_site_admin FROM users WHERE policy_locked=1 OR site_admin_locked=1 OR ($1=1 AND is_site_admin=1)")
        .bind(i64::from(exclusive)).fetch_all(&mut *conn).await? {
        let uid:i64=row.try_get(0)?;
        let name:String=row.try_get(1)?;
        if !locked.contains(&uid) {
            sqlx::query("UPDATE users SET policy_locked=0,site_admin_locked=0,profile_source=CASE WHEN profile_source='file' THEN 'site' ELSE profile_source END WHERE uid=$1 AND (policy_locked=1 OR site_admin_locked=1)")
                .bind(uid).execute(&mut *conn).await?;
            sqlx::query("UPDATE user_policy SET source='site' WHERE uid=$1 AND source='file'").bind(uid).execute(&mut *conn).await?;
        }
        if exclusive && !admins.contains(&uid) && row.try_get::<i64,_>(2)?!=0 {
            role(conn,&name,uid,false,now,changes).await?;
        }
    }
    Ok(())
}
