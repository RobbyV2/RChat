use super::{
    Actor, AnyConnection, ApiError, App, AppGrant, Grants, MAX_GRANTS, NewAppGrant, Row,
    StatusCode, authority, not_found, records, rules,
};

// Use the same current-member predicate for issue, lists and rule evaluation.
// The lock is taken by apps::open before any of these queries. Gate times are
// in seconds. App grant expiry and the engine clock are in milliseconds.
macro_rules! active {
    ($from:literal, $filter:literal) => {
        concat!(
            $from,
            " JOIN members m ON m.username=u.username
              WHERE m.server=$1 AND m.gate=0 AND u.uid>0
                AND u.suspended_at IS NULL AND u.password_hash <> '!purging'
                AND NOT EXISTS (SELECT 1 FROM member_timeouts t
                    WHERE t.server=m.server AND t.username=m.username AND t.until>$2)
                AND NOT EXISTS (SELECT 1 FROM server_bans b
                    WHERE b.server=m.server AND b.username=m.username
                      AND (b.expires_at IS NULL OR b.expires_at>$2)) ",
            $filter
        )
    };
}

pub(super) async fn member(
    conn: &mut AnyConnection,
    app: &App,
    uid: i64,
    now: i64,
) -> Result<(String, bool), ApiError> {
    let row = sqlx::query(active!(
        "SELECT u.username,s.creator FROM users u JOIN servers s ON s.name=$1",
        "AND u.uid=$3"
    ))
    .bind(&app.server)
    .bind(now.div_euclid(1000))
    .bind(uid)
    .fetch_optional(conn)
    .await?
    .ok_or_else(not_found)?;
    let name: String = row.try_get("username")?;
    let owner = row.try_get::<Option<String>, _>("creator")?.as_deref() == Some(name.as_str());
    Ok((name, owner))
}

fn full() -> ApiError {
    ApiError::account_limit(
        StatusCode::PAYLOAD_TOO_LARGE,
        "This app has reached its grant limit.",
        "app_grants",
        MAX_GRANTS as u32,
    )
}

pub(super) async fn held(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
) -> Result<Grants, ApiError> {
    let rows = sqlx::query(active!(
        "SELECT g.scope,g.privilege FROM app_grants g JOIN users u ON u.uid=g.uid",
        "AND g.app=$3 AND g.uid=$4 AND u.username=$5
         AND (g.expires_at IS NULL OR g.expires_at>$6) LIMIT $7"
    ))
    .bind(&app.server)
    .bind(actor.now.div_euclid(1000))
    .bind(app.id)
    .bind(uid)
    .bind(&actor.name)
    .bind(actor.now)
    .bind(MAX_GRANTS + 1)
    .fetch_all(conn)
    .await?;
    if rows.len() > MAX_GRANTS as usize {
        return Err(full());
    }
    let mut grants = Grants::default();
    for row in rows {
        let name: String = row.try_get("privilege")?;
        if rules::privilege(&app.definition, &name) {
            grants
                .0
                .entry(row.try_get("scope")?)
                .or_default()
                .insert(name);
        }
    }
    Ok(grants)
}

pub(super) async fn list(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
    scope: &str,
    after: i64,
) -> Result<Vec<AppGrant>, ApiError> {
    let actor = authority::caller(conn, app, actor, uid).await?;
    let scope = records::read(conn, app, &actor, scope).await?.id;
    if after < 0 {
        return Err(ApiError::invalid("Invalid grant id.", "after"));
    }
    let rows = sqlx::query(active!(
        "SELECT g.id,u.username,g.privilege,g.expires_at,a.depth,a.can_regrant
         FROM app_grants g JOIN users u ON u.uid=g.uid LEFT JOIN app_grant_authority a ON a.grant_id=g.id",
        "AND g.app=$3 AND g.scope=$4 AND g.id>$5
         AND (g.uid=$6 OR $7=1 OR EXISTS (
            SELECT 1 FROM app_grants mine JOIN app_grant_authority auth ON auth.grant_id=mine.id
            WHERE mine.app=g.app AND mine.scope=g.scope AND mine.privilege=g.privilege AND mine.uid=$6
              AND auth.can_regrant=1 AND (mine.expires_at IS NULL OR mine.expires_at>$8)))
         AND (g.expires_at IS NULL OR g.expires_at>$8) ORDER BY g.id LIMIT 50"
    ))
        .bind(&app.server).bind(actor.now.div_euclid(1000)).bind(app.id)
        .bind(&scope).bind(after).bind(uid).bind(i64::from(actor.manager)).bind(actor.now)
        .fetch_all(conn).await?;
    let mut grants = Vec::with_capacity(rows.len());
    for row in rows {
        let privilege: String = row.try_get("privilege")?;
        if rules::privilege(&app.definition, &privilege) {
            let user: String = row.try_get("username")?;
            grants.push(AppGrant {
                id: row.try_get("id")?,
                scope: scope.clone(),
                who: format!("u:{user}"),
                privilege,
                expires: row.try_get("expires_at")?,
                depth: row.try_get::<Option<i64>, _>("depth")?.unwrap_or(1),
                can_regrant: row.try_get::<Option<i64>, _>("can_regrant")? == Some(1),
            });
        }
    }
    Ok(grants)
}

pub(super) async fn issue(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    issuer: i64,
    request: NewAppGrant,
) -> Result<AppGrant, ApiError> {
    let (scope, source) =
        authority::issue(conn, app, actor, issuer, &request.scope, &request.privilege).await?;
    let invalid = || ApiError::invalid("Choose a current member.", "who");
    let name = request
        .who
        .strip_prefix("u:")
        .filter(|name| !name.is_empty() && name.len() <= 255 && !name.contains(['@', '\0']))
        .ok_or_else(invalid)?;
    let target: i64 = sqlx::query_scalar(active!("SELECT u.uid FROM users u", "AND u.username=$3"))
        .bind(&app.server)
        .bind(actor.now.div_euclid(1000))
        .bind(name)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(invalid)?;

    expire(conn, app, actor.now).await?;
    insert(
        conn,
        app,
        actor.now,
        source,
        target,
        NewAppGrant { scope, ..request },
    )
    .await
}

// Run before creating or consuming a link. Losing another grant on this
// record may have invalidated the maker's read authority and retired links.
pub(super) async fn expire(conn: &mut AnyConnection, app: &App, now: i64) -> Result<u64, ApiError> {
    Ok(
        sqlx::query("DELETE FROM app_grants WHERE app=$1 AND expires_at<=$2")
            .bind(app.id)
            .bind(now)
            .execute(conn)
            .await?
            .rows_affected(),
    )
}

// The direct and link paths share all checks on the resulting grant. Scope
// and privilege were checked together with the source by the caller.
pub(super) async fn insert(
    conn: &mut AnyConnection,
    app: &App,
    now: i64,
    source: authority::Authority,
    target: i64,
    request: NewAppGrant,
) -> Result<AppGrant, ApiError> {
    let scope = request.scope;
    let expires = source.expiry(now, request.expires, request.can_regrant)?;
    source.check_bar(conn, app, &scope, target).await?;
    let mut count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_grants WHERE app=$1")
        .bind(app.id)
        .fetch_one(&mut *conn)
        .await?;
    if count >= MAX_GRANTS {
        // Account numbers never transfer. A removed account cannot use its
        // grant again, and must not permanently occupy a slot.
        let stale = sqlx::query(
            "DELETE FROM app_grants WHERE app=$1 AND NOT EXISTS
             (SELECT 1 FROM users u WHERE u.uid=app_grants.uid)",
        )
        .bind(app.id)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        count -= stale as i64;
    }
    if count >= MAX_GRANTS {
        return Err(full());
    }

    let id: i64 = sqlx::query_scalar(
        "INSERT INTO app_grants(app,scope,uid,privilege,granted_by,created_at,expires_at)
         VALUES($1,$2,$3,$4,$5,$6,$7)
         ON CONFLICT(app,scope,uid,privilege) DO NOTHING RETURNING id",
    )
    .bind(app.id)
    .bind(&scope)
    .bind(target)
    .bind(&request.privilege)
    .bind(source.uid)
    .bind(now)
    .bind(expires)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| ApiError::conflict(StatusCode::CONFLICT, "Already granted."))?;
    sqlx::query(
        "INSERT INTO app_grant_authority(grant_id,parent_id,depth,can_regrant) VALUES($1,$2,$3,$4)",
    )
    .bind(id)
    .bind(source.source)
    .bind(source.depth + 1)
    .bind(i64::from(request.can_regrant))
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM app_grant_bars WHERE app=$1 AND scope=$2 AND uid=$3 AND depth>=$4")
        .bind(app.id)
        .bind(&scope)
        .bind(target)
        .bind(source.depth)
        .execute(conn)
        .await?;
    Ok(AppGrant {
        id,
        scope,
        who: request.who,
        privilege: request.privilege,
        expires,
        depth: source.depth + 1,
        can_regrant: request.can_regrant,
    })
}
