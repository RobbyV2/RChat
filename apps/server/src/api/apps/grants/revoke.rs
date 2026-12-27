use super::{Actor, AnyConnection, ApiError, App, Row, authority, not_found, records, rules};

// A child points to the exact grant it was made through. The parent may be
// absent after an ordinary revoke. A new grant to that member has a new id
// and cannot inherit the old grant's descendants or links.
macro_rules! subtree {
    ($operation:literal) => {
        concat!(
            "WITH RECURSIVE branch(id,uid,depth) AS (
               SELECT g.id,g.uid,COALESCE(root.depth,1) FROM app_grants g
               LEFT JOIN app_grant_authority root ON root.grant_id=g.id
               WHERE g.app=$1 AND g.id=$2
               UNION ALL
               SELECT child.id,child.uid,a.depth FROM branch b
               JOIN app_grant_authority a ON a.parent_id=b.id AND a.depth=b.depth+1
               JOIN app_grants child ON child.id=a.grant_id AND child.granted_by=b.uid
               WHERE $3=1 AND child.app=$1 AND child.scope=$4 AND child.privilege=$5
                 AND (child.expires_at IS NULL OR child.expires_at>$6)
             ) ",
            $operation
        )
    };
}

pub(super) async fn grant(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
    id: i64,
    cascade: bool,
) -> Result<(), ApiError> {
    let caller = authority::caller(conn, app, actor, uid).await?;
    let row = sqlx::query(
        "SELECT g.scope,g.uid,g.granted_by,g.privilege,COALESCE(a.depth,1) AS depth
         FROM app_grants g LEFT JOIN app_grant_authority a ON a.grant_id=g.id
         WHERE g.app=$1 AND g.id=$2 AND (g.expires_at IS NULL OR g.expires_at>$3)",
    )
    .bind(app.id)
    .bind(id)
    .bind(actor.now)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    let scope: String = row.try_get("scope")?;
    let privilege: String = row.try_get("privilege")?;
    let depth: i64 = row.try_get("depth")?;
    let holder: i64 = row.try_get("uid")?;
    let issuer: i64 = row.try_get("granted_by")?;
    if !rules::privilege(&app.definition, &privilege) {
        return Err(not_found());
    }
    records::read(conn, app, &caller, &scope).await?;
    let authority = authority::find(conn, app, &caller, uid, &scope, &privilege).await?;
    if holder != uid && issuer != uid && !authority.is_some_and(|a| a.depth < depth) {
        return Err(not_found());
    }
    // A junior link must not undo a senior removal. Giving up one's own
    // grant voluntarily does not bar the holder. Preserve a stronger bar.
    let rank = authority.map_or(depth, |a| a.depth);
    sqlx::query(subtree!(
        "INSERT INTO app_grant_bars(app,scope,uid,depth)
         SELECT $1,$4,uid,$7 FROM branch WHERE uid<>$8
         ON CONFLICT(app,scope,uid) DO UPDATE SET depth=excluded.depth
           WHERE excluded.depth<app_grant_bars.depth"
    ))
    .bind(app.id)
    .bind(id)
    .bind(i64::from(cascade))
    .bind(&scope)
    .bind(&privilege)
    .bind(actor.now)
    .bind(rank)
    .bind(uid)
    .execute(&mut *conn)
    .await?;
    let deleted = sqlx::query(subtree!(
        "DELETE FROM app_grants WHERE app=$1 AND id IN (SELECT id FROM branch)"
    ))
    .bind(app.id)
    .bind(id)
    .bind(i64::from(cascade))
    .bind(&scope)
    .bind(&privilege)
    .bind(actor.now)
    .execute(conn)
    .await?;
    if deleted.rows_affected() == 0 {
        return Err(not_found());
    }
    Ok(())
}
