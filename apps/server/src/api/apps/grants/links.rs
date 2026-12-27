use super::{
    Actor, AnyConnection, ApiError, App, AppGrant, AppShareLink, CreatedAppShareLink, MAX_GRANTS,
    MAX_LINKS, NewAppGrant, NewAppShareLink, Row, StatusCode,
    authority::{self, Authority},
    not_found, records, rules, store,
};
use sqlx::any::AnyRow;

fn digest(code: &str) -> String {
    hex::encode(rchat_crypto::hash::sha256(code.as_bytes()))
}

pub(super) async fn create(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
    request: NewAppShareLink,
) -> Result<CreatedAppShareLink, ApiError> {
    let (scope, source) =
        authority::issue(conn, app, actor, uid, &request.scope, &request.privilege).await?;
    let expires = source.expiry(actor.now, request.expires, false)?;
    if request
        .max_uses
        .is_some_and(|limit| !(1..=MAX_GRANTS).contains(&limit))
    {
        return Err(ApiError::invalid(
            "Choose between 1 and 4096 claims.",
            "max_uses",
        ));
    }
    store::expire(conn, app, actor.now).await?;
    sqlx::query("DELETE FROM app_share_links WHERE app=$1 AND (expires_at<=$2 OR uses>=max_uses)")
        .bind(app.id)
        .bind(actor.now)
        .execute(&mut *conn)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_share_links WHERE app=$1")
        .bind(app.id)
        .fetch_one(&mut *conn)
        .await?;
    if count >= MAX_LINKS {
        return Err(ApiError::account_limit(
            StatusCode::PAYLOAD_TOO_LARGE,
            "This app has reached its share link limit.",
            "app_share_links",
            MAX_LINKS as u32,
        ));
    }
    let code = hex::encode(rchat_crypto::random::array::<32>().map_err(ApiError::internal)?);
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO app_share_links(app,scope,privilege,server,maker_uid,maker_name,source_id,
          digest,created_at,expires_at,max_uses)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id",
    )
    .bind(app.id)
    .bind(&scope)
    .bind(&request.privilege)
    .bind(&app.server)
    .bind(uid)
    .bind(&actor.name)
    .bind(source.source)
    .bind(digest(&code))
    .bind(actor.now)
    .bind(expires)
    .bind(request.max_uses)
    .fetch_one(conn)
    .await?;
    Ok(CreatedAppShareLink {
        link: AppShareLink {
            id,
            scope,
            privilege: request.privilege,
            maker: actor.name.clone(),
            expires,
            max_uses: request.max_uses,
            uses: 0,
        },
        code,
    })
}

impl AppShareLink {
    fn from_row(row: &AnyRow) -> Result<Self, ApiError> {
        Ok(Self {
            id: row.try_get("id")?,
            scope: row.try_get("scope")?,
            privilege: row.try_get("privilege")?,
            maker: row.try_get("maker_name")?,
            expires: row.try_get("expires_at")?,
            max_uses: row.try_get("max_uses")?,
            uses: row.try_get("uses")?,
        })
    }
}

pub(super) async fn list(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
    scope: &str,
    after: i64,
) -> Result<Vec<AppShareLink>, ApiError> {
    let current = authority::caller(conn, app, actor, uid).await?;
    let scope = records::read(conn, app, &current, scope).await?.id;
    if after < 0 {
        return Err(ApiError::invalid("Invalid link id.", "after"));
    }
    let rows = sqlx::query(
        "SELECT l.id,l.scope,l.privilege,l.maker_name,l.expires_at,l.max_uses,l.uses
         FROM app_share_links l JOIN users u ON u.uid=l.maker_uid AND u.username=l.maker_name
         WHERE l.app=$1 AND l.scope=$2 AND l.id>$3
           AND (l.expires_at IS NULL OR l.expires_at>$4) AND (l.max_uses IS NULL OR l.uses<l.max_uses)
           AND (l.maker_uid=$5 OR $6=1 OR EXISTS (
             SELECT 1 FROM app_grants g JOIN app_grant_authority a ON a.grant_id=g.id
             WHERE g.app=l.app AND g.scope=l.scope AND g.privilege=l.privilege AND g.uid=$5
               AND a.can_regrant=1 AND (g.expires_at IS NULL OR g.expires_at>$4)))
         ORDER BY l.id LIMIT 50")
        .bind(app.id).bind(scope).bind(after).bind(actor.now).bind(uid).bind(i64::from(current.manager))
        .fetch_all(conn).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let link = AppShareLink::from_row(&row)?;
        if rules::privilege(&app.definition, &link.privilege) {
            out.push(link);
        }
    }
    Ok(out)
}

async fn remove(conn: &mut AnyConnection, app: &App, id: i64) -> Result<(), ApiError> {
    if sqlx::query("DELETE FROM app_share_links WHERE app=$1 AND id=$2")
        .bind(app.id)
        .bind(id)
        .execute(conn)
        .await?
        .rows_affected()
        != 1
    {
        return Err(not_found());
    }
    Ok(())
}

pub(super) async fn end(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
    id: i64,
) -> Result<(), ApiError> {
    let current = authority::caller(conn, app, actor, uid).await?;
    let row = sqlx::query(
        "SELECT l.scope,l.privilege,l.maker_uid,COALESCE(a.depth,0) AS depth
         FROM app_share_links l LEFT JOIN app_grant_authority a ON a.grant_id=l.source_id
         WHERE l.app=$1 AND l.id=$2 AND (l.expires_at IS NULL OR l.expires_at>$3)
           AND (l.max_uses IS NULL OR l.uses<l.max_uses)",
    )
    .bind(app.id)
    .bind(id)
    .bind(actor.now)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    let scope: String = row.try_get("scope")?;
    records::read(conn, app, &current, &scope).await?;
    if !current.manager && row.try_get::<i64, _>("maker_uid")? != uid {
        let privilege: String = row.try_get("privilege")?;
        let depth: i64 = row.try_get("depth")?;
        if authority::find(conn, app, &current, uid, &scope, &privilege)
            .await?
            .is_none_or(|a| a.depth >= depth)
        {
            return Err(not_found());
        }
    }
    remove(conn, app, id).await
}

async fn maker_authority(
    conn: &mut AnyConnection,
    app: &App,
    now: i64,
    link: &AppShareLink,
    uid: i64,
    expected: Option<i64>,
) -> Result<Authority, ApiError> {
    let maker = authority::live(conn, app, uid, now).await?;
    if maker.name != link.maker {
        return Err(not_found());
    }
    records::read(conn, app, &maker, &link.scope).await?;
    let source = authority::find(conn, app, &maker, uid, &link.scope, &link.privilege)
        .await?
        .filter(|a| a.source == expected)
        .ok_or_else(not_found)?;
    if source.expiry(now, link.expires, false)? != link.expires {
        return Err(not_found());
    }
    Ok(source)
}

fn hidden(error: ApiError) -> ApiError {
    if error.failed() { error } else { not_found() }
}

/// Must be called in the app transaction. Err rolls back everything including
/// any provisional grant. None only commits retirement of an invalid link.
pub(super) async fn claim(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
    code: &str,
) -> Result<Option<AppGrant>, ApiError> {
    if code.len() != 64
        || !code
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(not_found());
    }
    let recipient = authority::caller(conn, app, actor, uid).await?;
    let row = sqlx::query(
        "SELECT id,scope,privilege,maker_uid,maker_name,source_id,expires_at,max_uses,uses
         FROM app_share_links WHERE app=$1 AND digest=$2 AND server=$3",
    )
    .bind(app.id)
    .bind(digest(code))
    .bind(&app.server)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    let link = AppShareLink::from_row(&row)?;
    let maker_uid: i64 = row.try_get("maker_uid")?;
    let expected: Option<i64> = row.try_get("source_id")?;
    if link.expires.is_some_and(|end| end <= actor.now)
        || link.max_uses.is_some_and(|limit| link.uses >= limit)
    {
        remove(conn, app, link.id).await?;
        return Ok(None);
    }
    if store::expire(conn, app, actor.now).await? > 0
        && sqlx::query("SELECT 1 FROM app_share_links WHERE app=$1 AND id=$2")
            .bind(app.id)
            .bind(link.id)
            .fetch_optional(&mut *conn)
            .await?
            .is_none()
    {
        return Ok(None);
    }
    let source = match maker_authority(conn, app, actor.now, &link, maker_uid, expected).await {
        Ok(source) => source,
        Err(error) if error.failed() => return Err(error),
        Err(_) => {
            remove(conn, app, link.id).await?;
            return Ok(None);
        }
    };
    if maker_uid == uid {
        return Err(not_found());
    }
    let request = NewAppGrant {
        scope: link.scope,
        privilege: link.privilege,
        who: format!("u:{}", recipient.name),
        expires: link.expires,
        can_regrant: false,
    };
    let grant = store::insert(conn, app, actor.now, source, uid, request)
        .await
        .map_err(hidden)?;
    // A grant can be just one part of a read rule. Do not return even the
    // record id or spend a use if the complete rule still excludes this member.
    let reader = authority::caller(conn, app, actor, uid).await?;
    records::read(conn, app, &reader, &grant.scope)
        .await
        .map_err(hidden)?;
    let charged = sqlx::query(
        "UPDATE app_share_links SET uses=uses+1 WHERE app=$1 AND id=$2
         AND (expires_at IS NULL OR expires_at>$3) AND (max_uses IS NULL OR uses<max_uses)",
    )
    .bind(app.id)
    .bind(link.id)
    .bind(actor.now)
    .execute(conn)
    .await?;
    if charged.rows_affected() != 1 {
        return Err(not_found());
    }
    Ok(Some(grant))
}
