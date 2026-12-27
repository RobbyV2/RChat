use super::{
    AnyConnection, ApiError, App, AppRemoteAccess, AppRemoteManage, AppRemoteMember, AppState,
    Origin, Row, StatusCode, leases, names, not_found, transport,
};
use std::collections::{BTreeMap, BTreeSet};

const MAX_MEMBERS: usize = 128;

// Keep this identical to the federation server's qualified member spelling.
// A remote username must never be confused with a local account or a second
// username suffix supplied by the peer.
pub(super) fn qualified(member: &str, peer: &Origin) -> bool {
    if member.len() > 255 {
        return false;
    }
    let Some((name, host)) = member.split_once('@') else {
        return false;
    };
    host == peer.authority()
        && names::could_be_username(name)
        && name.trim() == name
        && name == name.to_lowercase()
        && !name.chars().any(names::hidden_char)
}

pub(super) fn instance_id(value: &str) -> bool {
    (1..=255).contains(&value.len()) && !value.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn validate_roles(app: &App, roles: &[String]) -> Result<(), ApiError> {
    let mut seen = BTreeSet::new();
    for role in roles {
        if !seen.insert(role)
            || role.len() > 40
            || !app.definition["roles"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|r| r["name"].as_str() == Some(role.as_str()))
            })
        {
            return Err(ApiError::invalid(
                "Choose each declared app role at most once.",
                "roles",
            ));
        }
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
pub(super) struct Approval {
    pub origin: String,
    pub instance: String,
    pub roles: Vec<String>,
}

type Roster = BTreeMap<String, Approval>;

async fn roster(conn: &mut AnyConnection, app: i64) -> Result<Roster, ApiError> {
    let rows=sqlx::query(
        "SELECT member,origin,instance,roles FROM app_remote_members WHERE app=$1 ORDER BY member LIMIT $2")
        .bind(app).bind(MAX_MEMBERS as i64+1).fetch_all(conn).await?;
    if rows.len() > MAX_MEMBERS {
        return Err(not_found());
    }
    let mut records = Roster::new();
    for row in rows {
        let roles: String = row.try_get("roles")?;
        records.insert(
            row.try_get("member")?,
            Approval {
                origin: row.try_get("origin")?,
                instance: row.try_get("instance")?,
                roles: serde_json::from_str(&roles).map_err(ApiError::internal)?,
            },
        );
    }
    Ok(records)
}

async fn policy(conn: &mut AnyConnection, server: &str, uid: i64) -> Result<(i64, bool), ApiError> {
    let row: Option<(i64, i64, i64)> =
        sqlx::query_as("SELECT revision,enabled,owner_uid FROM app_remote_policy WHERE server=$1")
            .bind(server)
            .fetch_optional(conn)
            .await?;
    Ok(row.map_or((0, false), |(version, enabled, owner)| {
        (version, enabled == 1 && owner == uid)
    }))
}

pub(super) async fn read(
    conn: &mut AnyConnection,
    app: &App,
    uid: i64,
) -> Result<AppRemoteAccess, ApiError> {
    let (revision, enabled) = policy(conn, &app.server, uid).await?;
    let members = if enabled {
        roster(conn, app.id)
            .await?
            .into_iter()
            .map(|(member, grant)| AppRemoteMember {
                member,
                roles: grant.roles,
            })
            .collect()
    } else {
        Vec::new()
    };
    let pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM app_remote_sessions s JOIN installed_apps a ON a.id=s.app
         WHERE a.server=$1 AND s.status='pending'",
    )
    .bind(&app.server)
    .fetch_one(conn)
    .await?;
    Ok(AppRemoteAccess {
        revision,
        enabled,
        app_revision: app.revision,
        members,
        pending,
    })
}

fn conflict() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "Remote access changed. Reload and review the current settings.",
    )
}

// App access is independent of joining a federated server. It cannot override
// moderation, revive a departed remote identity or impersonate a local user.
async fn eligible(
    conn: &mut AnyConnection,
    server: &str,
    peer: &Origin,
    member: &str,
    now: i64,
) -> Result<bool, ApiError> {
    Ok(sqlx::query(
        "SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM users WHERE username=$1)
           AND NOT EXISTS (SELECT 1 FROM server_fed_hosts WHERE host=$2 AND server=$3 AND list='ban')
           AND NOT EXISTS (SELECT 1 FROM server_bans WHERE server=$3 AND username=$1
                           AND (expires_at IS NULL OR expires_at>$4))
           AND NOT EXISTS (SELECT 1 FROM member_timeouts WHERE server=$3 AND username=$1 AND until>$4)
           AND NOT EXISTS (SELECT 1 FROM members WHERE server=$3 AND username=$1 AND gate<>0)
           AND NOT EXISTS (SELECT 1 FROM fed_people WHERE name=$1 AND (gone_at IS NOT NULL OR host<>$2))")
        .bind(member).bind(peer.authority()).bind(server).bind(now.div_euclid(1000))
        .fetch_optional(conn).await?.is_some())
}

pub(super) async fn authorized(
    conn: &mut AnyConnection,
    app: &App,
    peer: &Origin,
    instance: &str,
    member: &str,
    now: i64,
) -> Result<Vec<String>, ApiError> {
    if app.state != "on" || app.dm.is_some() || !qualified(member, peer) || !instance_id(instance) {
        return Err(not_found());
    }
    let roles:String=sqlx::query_scalar(
        "SELECT g.roles FROM app_remote_members g
         JOIN installed_apps a ON a.id=g.app
         JOIN app_remote_policy p ON p.server=a.server
         JOIN servers s ON s.name=p.server
         JOIN users u ON u.username=s.creator AND u.uid=p.owner_uid
         JOIN members m ON m.username=u.username AND m.server=s.name
         WHERE g.app=$1 AND g.member=$2 AND g.origin=$3 AND g.instance=$4
           AND a.server=$5 AND a.dm IS NULL AND a.state='on' AND a.revision=$6 AND p.enabled=1
           AND a.removed_until IS NULL AND m.gate=0 AND u.suspended_at IS NULL
           AND u.password_hash<>'!purging' AND COALESCE(s.password_hash,'')<>'!purging'
           AND NOT EXISTS (SELECT 1 FROM e2ee_spaces WHERE server=s.name AND state='on')
           AND NOT EXISTS (SELECT 1 FROM member_timeouts WHERE server=s.name AND username=u.username AND until>$7)
           AND NOT EXISTS (SELECT 1 FROM server_bans WHERE server=s.name AND username=u.username
                           AND (expires_at IS NULL OR expires_at>$7))
           AND NOT EXISTS (SELECT 1 FROM app_remote_sessions r WHERE r.app=g.app AND r.member=g.member AND r.status='pending')")
        .bind(app.id).bind(member).bind(peer.as_str()).bind(instance).bind(&app.server)
        .bind(app.revision).bind(now.div_euclid(1000))
        .fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
    if !eligible(conn, &app.server, peer, member, now).await? {
        return Err(not_found());
    }
    let roles: Vec<String> = serde_json::from_str(&roles).map_err(|_| not_found())?;
    validate_roles(app, &roles).map_err(|_| not_found())?;
    Ok(roles)
}

pub(super) async fn replace(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    uid: i64,
    now: i64,
    edit: AppRemoteManage,
) -> Result<AppRemoteAccess, ApiError> {
    let (revision, active) = policy(conn, &app.server, uid).await?;
    app.match_revision(edit.app_revision)?;
    if edit.revision != revision {
        return Err(conflict());
    }
    if edit.members.len() > MAX_MEMBERS || (!edit.enabled && !edit.members.is_empty()) {
        return Err(ApiError::invalid(
            "Use at most 128 accounts, or none when disabling remote access.",
            "members",
        ));
    }
    let old = if active {
        roster(conn, app.id).await?
    } else {
        Roster::new()
    };
    let mut next = Roster::new();
    for AppRemoteMember { member, mut roles } in edit.members {
        let invalid = || {
            ApiError::invalid(
                "Choose a unique user@host on a trusted instance.",
                "members",
            )
        };
        if member.len() > 255 || next.contains_key(&member) {
            return Err(invalid());
        }
        let (_, host) = member.split_once('@').ok_or_else(invalid)?;
        let peer = transport::origin(state, &format!("https://{host}"))
            .filter(|peer| qualified(&member, peer))
            .ok_or_else(invalid)?;
        validate_roles(app, &roles)?;
        roles.sort();
        // Retaining an unchanged entry during another person's removal must
        // neither consult an offline host nor rebind its instance identity.
        let prior = old.get(&member);
        let instance = match prior {
            Some(prior) if prior.roles == roles && prior.origin == peer.as_str() => {
                prior.instance.clone()
            }
            _ => {
                let current = transport::identity(conn, &peer)
                    .await
                    .map_err(|error| if error.failed() { error } else { invalid() })?;
                if !instance_id(&current)
                    || prior.is_some_and(|g| g.instance != current)
                    || !eligible(conn, &app.server, &peer, &member, now).await?
                {
                    return Err(invalid());
                }
                current
            }
        };
        next.insert(
            member,
            Approval {
                origin: peer.as_str().to_owned(),
                instance,
                roles,
            },
        );
    }
    save(conn, app, uid, revision, edit.enabled, &next).await?;
    read(conn, app, uid).await
}

// The caller holds the server lock. The revision spans all apps because
// disabling the switch through any one of them withdraws every approval.
pub(super) async fn save(
    conn: &mut AnyConnection,
    app: &App,
    uid: i64,
    expected: i64,
    enabled: bool,
    next: &Roster,
) -> Result<(), ApiError> {
    let (revision, active) = policy(conn, &app.server, uid).await?;
    if revision != expected {
        return Err(conflict());
    }
    let updated = revision.checked_add(1).ok_or_else(conflict)?;
    if !enabled || !active {
        leases::invalidate_server(conn, &app.server).await?;
        sqlx::query(
            "DELETE FROM app_remote_members WHERE app IN
             (SELECT id FROM installed_apps WHERE server=$1)",
        )
        .bind(&app.server)
        .execute(&mut *conn)
        .await?;
    } else {
        for (name, previous) in roster(conn, app.id).await? {
            if next.get(&name) != Some(&previous) {
                leases::invalidate_member(conn, app.id, &name).await?;
            }
        }
        sqlx::query("DELETE FROM app_remote_members WHERE app=$1")
            .bind(app.id)
            .execute(&mut *conn)
            .await?;
    }
    sqlx::query(
        "INSERT INTO app_remote_policy(server,owner_uid,enabled,revision) VALUES($1,$2,$3,$4)
         ON CONFLICT(server) DO UPDATE SET owner_uid=excluded.owner_uid,enabled=excluded.enabled,revision=excluded.revision")
        .bind(&app.server).bind(uid).bind(i64::from(enabled)).bind(updated).execute(&mut *conn).await?;
    if enabled {
        for (member, approval) in next {
            let roles = serde_json::to_string(&approval.roles).map_err(ApiError::internal)?;
            sqlx::query(
                "INSERT INTO app_remote_members(app,member,origin,instance,roles) VALUES($1,$2,$3,$4,$5)")
                .bind(app.id).bind(member).bind(&approval.origin).bind(&approval.instance)
                .bind(roles).execute(&mut *conn).await?;
        }
    }
    Ok(())
}
