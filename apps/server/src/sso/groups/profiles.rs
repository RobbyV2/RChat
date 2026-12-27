//! Resolve profile assignments in the same transaction as the provider snapshot.
//! SCIM can remember an explicit choice while a site or file pin takes precedence.
use super::{AnyConnection, ApiError, Row, db, group_sources, instance_audit, json};
use crate::api::{
    access_profiles, site_admins, sso_rules::SsoGroupProfile as Rule, two_factor::requirements,
};
use crate::ws::WsEvent;

type Assignment = (Option<i64>, Option<&'static str>);

enum Decision {
    NoRules,
    Refuse,
    Assign(Option<i64>, &'static str),
}

impl Decision {
    fn assignment(self) -> Result<Assignment, ApiError> {
        match self {
            Self::NoRules => Ok((None, None)),
            Self::Refuse => Err(refused()),
            Self::Assign(id, source) => Ok((id, Some(source))),
        }
    }
}

fn refused() -> ApiError {
    ApiError::spec(
        axum::http::StatusCode::FORBIDDEN,
        "Your account isn't set up for this instance yet. Ask the people who run it.",
    )
}

async fn rules(conn: &mut AnyConnection) -> Result<Vec<Rule>, ApiError> {
    let raw = db::instance::setting(conn, "sso_group_profiles").await?;
    serde_json::from_str(raw.as_deref().unwrap_or("[]")).map_err(|_| refused())
}

pub(crate) async fn named_profile(conn: &mut AnyConnection, key: &str) -> Result<i64, ApiError> {
    profile_reference(conn, key, None).await
}

/// An archived file key remains bound to its original profile. It must not
/// silently select a different profile with the same display name.
async fn profile_reference(
    conn: &mut AnyConnection,
    key: &str,
    current: Option<i64>,
) -> Result<i64, ApiError> {
    let key = key.trim();
    sqlx::query_as::<_, (i64, Option<i64>)>(
        "SELECT id,archived_at FROM profiles WHERE config_key=$1 OR name_key=$2
         ORDER BY CASE WHEN config_key=$1 THEN 0 ELSE 1 END LIMIT 1",
    )
    .bind(key)
    .bind(key.to_lowercase())
    .fetch_optional(conn)
    .await?
    .filter(|(id, retired)| retired.is_none() || Some(*id) == current)
    .map(|(id, _)| id)
    .ok_or_else(|| ApiError::invalid("Choose an active profile", "profile"))
}

async fn resolve(
    conn: &mut AnyConnection,
    username: &str,
    rules: &[Rule],
    current: Option<i64>,
) -> Result<Decision, ApiError> {
    let directory: Option<(Option<i64>,)> = sqlx::query_as(
        "SELECT profile_id FROM scim_users WHERE username=$1 AND deleted_at IS NULL",
    )
    .bind(username)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((Some(id),)) = directory {
        if current == Some(id) {
            return Ok(Decision::Assign(current, "scim_attr"));
        }
        return Ok(Decision::Assign(
            access_profiles::assignable(conn, Some(id)).await?,
            "scim_attr",
        ));
    }
    if rules.is_empty() {
        return Ok(Decision::NoRules);
    }
    let groups = group_sources(&mut *conn, username).await?;
    let (key, source) = match rules
        .iter()
        .find_map(|r| groups.get(&r.group).map(|source| (&r.profile, *source)))
    {
        Some((profile, source)) => (profile.clone(), source),
        None => {
            let Some(fallback) = db::instance::setting(&mut *conn, "sso_unmatched")
                .await?
                .filter(|s| !s.is_empty() && s != "refuse")
            else {
                return Ok(Decision::Refuse);
            };
            let source = if directory.is_some() {
                "scim_rule"
            } else {
                "sso_rule"
            };
            (fallback, source)
        }
    };
    let id = profile_reference(&mut *conn, &key, current).await?;
    if current == Some(id) {
        return Ok(Decision::Assign(current, source));
    }
    Ok(Decision::Assign(
        access_profiles::assignable(conn, Some(id)).await?,
        source,
    ))
}

pub(crate) async fn release_profile_pin(
    conn: &mut AnyConnection,
    username: &str,
) -> Result<Assignment, ApiError> {
    if sqlx::query(
        "SELECT 1 FROM users WHERE username=$1
         AND (policy_locked<>0 OR site_admin_locked<>0 OR profile_source='file')",
    )
    .bind(username)
    .fetch_optional(&mut *conn)
    .await?
    .is_some()
    {
        return Err(ApiError::invalid("Set in the config file", "username"));
    }
    let rules = rules(conn).await?;
    resolve(conn, username, &rules, None).await?.assignment()
}

/// Keep provider snapshots limited to the groups this instance actually uses.
pub(crate) async fn profile_groups(
    db: &db::Db,
) -> Result<std::collections::BTreeSet<String>, ApiError> {
    Ok(rules(&mut *db.acquire().await?)
        .await?
        .into_iter()
        .map(|r| r.group)
        .collect())
}

pub(crate) async fn lock_assignments(conn: &mut AnyConnection) -> Result<(), ApiError> {
    requirements::hold_site_admins(conn).await?;
    access_profiles::lock_profiles(conn).await?;
    Ok(())
}

pub(crate) enum Origin<'a> {
    Login {
        id: &'a crate::sso::accounts::Identity,
        created: bool,
    },
    Provision {
        activating: bool,
    },
    Refresh,
}

/// Existing assignments survive an incomplete provider response. An explicit empty
/// group list, however, must run the configured unmatched policy.
pub(crate) async fn reconcile_profile(
    conn: &mut AnyConnection,
    state: &crate::state::AppState,
    username: &str,
    origin: Origin<'_>,
) -> Result<Vec<WsEvent>, ApiError> {
    let row = sqlx::query(
        "SELECT uid,profile_id,profile_source,is_site_admin,policy_locked,site_admin_locked FROM users
         WHERE username=$1 AND password_hash<>'!purging' AND suspended_at IS NULL",
    )
    .bind(username)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return match origin {
            Origin::Refresh => Ok(vec![]),
            Origin::Login { .. } | Origin::Provision { .. } => Err(refused()),
        };
    };
    let old: Option<i64> = row.try_get("profile_id")?;
    let source: Option<String> = row.try_get("profile_source")?;
    let uid: i64 = row.try_get("uid")?;
    let now = state.clock.unix();
    let rules = rules(conn).await?;
    // Never let an omitted or partial claim overwrite the last complete
    // snapshot. An explicit empty list, including on a pin, is authoritative.
    if let Origin::Login { id, .. } = origin
        && !id.groups_missing
    {
        super::set_claim_groups(conn, &state.sso.config.group_map, username, id, &rules).await?;
    } else if let Origin::Login { id, created: false } = origin
        && !rules.is_empty()
    {
        if sqlx::query(
            "SELECT 1 FROM instance_audit WHERE target=$1 AND action='sso.groups_missing'
             AND at>$2 LIMIT 1",
        )
        .bind(username)
        .bind(now - 86_400)
        .fetch_optional(&mut *conn)
        .await?
        .is_none()
        {
            instance_audit::record_system(
                conn,
                "sso.groups_missing",
                Some(username),
                json!({"uid":uid,"via":"sso","provider":id.provider,"profile_id":old}),
                now,
            )
            .await?;
        }
        return Ok(vec![]);
    }
    if matches!(source.as_deref(), Some("site" | "file"))
        || row.try_get::<i64, _>("policy_locked")? != 0
        || row.try_get::<i64, _>("site_admin_locked")? != 0
    {
        return Ok(vec![]);
    }
    // A bare link is not evidence of a complete group list. A restart after
    // a missing claim must preserve a code or domain assignment. Accounts
    // already managed by a fallback still follow later fallback edits.
    if matches!(origin, Origin::Refresh)
        && sqlx::query(
            "SELECT 1 FROM sso_links WHERE username=$1 AND $2=1
             UNION ALL SELECT 1 FROM scim_users WHERE username=$1 AND deleted_at IS NULL
             UNION ALL SELECT 1 FROM sso_user_groups WHERE username=$1
             UNION ALL SELECT 1 FROM scim_group_members WHERE username=$1 LIMIT 1",
        )
        .bind(username)
        .bind(i32::from(source.as_deref() == Some("sso_rule")))
        .fetch_optional(&mut *conn)
        .await?
        .is_none()
    {
        return Ok(vec![]);
    }
    let decision = resolve(conn, username, &rules, old).await.map_err(|e| {
        // A rule referencing a retired profile is an operator problem. The
        // login response must not disclose profile names or editor fields.
        if matches!(origin, Origin::Login { .. })
            && e.status() == axum::http::StatusCode::BAD_REQUEST
        {
            refused()
        } else {
            e
        }
    })?;
    let (new, new_source) = match decision {
        // Background group pushes and unrelated attribute edits can arrive
        // separately. A new activation or removal of an explicit choice still
        // needs a valid assignment before it may commit.
        Decision::Refuse
            if matches!(origin, Origin::Refresh)
                || (matches!(origin, Origin::Provision { activating: false })
                    && source.as_deref() != Some("scim_attr")) =>
        {
            return Ok(vec![]);
        }
        Decision::NoRules if source.as_deref() != Some("scim_attr") => return Ok(vec![]),
        other => other.assignment()?,
    };
    if (old, source.as_deref()) == (new, new_source) {
        return Ok(vec![]);
    }
    let via = match origin {
        Origin::Login { .. } => "sso",
        Origin::Refresh if new_source == Some("sso_rule") => "sso",
        Origin::Provision { .. } | Origin::Refresh => "scim",
    };
    // SCIM can provision the first administrator before an SSO link exists.
    // Only an existing usable administrator can be lost through this move.
    let protect_admin = row.try_get::<i64, _>("is_site_admin")? != 0
        && !matches!(
            origin,
            Origin::Provision { activating: true } | Origin::Login { created: true, .. }
        )
        && site_admins::guard_requirement_change(conn, &state.sso.config).await?;
    sqlx::query(
        "UPDATE users SET profile_id=$1,profile_source=$2,policy_rev=policy_rev+1 WHERE uid=$3",
    )
    .bind(new)
    .bind(new_source)
    .bind(uid)
    .execute(&mut *conn)
    .await?;
    if protect_admin && !site_admins::guard_requirement_change(conn, &state.sso.config).await? {
        return Err(ApiError::invalid(
            rchat_identity::protections::NO_ADMIN_LEFT,
            "profile_id",
        ));
    }
    instance_audit::record_system(
        conn,
        "profile.assign",
        Some(username),
        json!({"uid":uid,"via":via,"source":new_source,"from":old,"to":new,"keep_current":false}),
        now,
    )
    .await?;
    access_profiles::enqueue(conn, None, Some(uid), false, via, now).await?;
    let settings = site_admins::settings_on(conn).await?;
    Ok(vec![
        access_profiles::events::account(uid, username),
        requirements::changed(conn, &settings, username, now).await?,
    ])
}
