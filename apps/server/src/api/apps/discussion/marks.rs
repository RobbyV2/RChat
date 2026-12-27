use super::{Actor, ApiError, App, AppMarks, AppState, User, open, page, records};
use crate::api::allowed;
use sqlx::AnyConnection;

const MAX_SCAN: usize = 200;

fn check_kind(kind: &str) -> Result<(), ApiError> {
    match kind {
        "star" | "read" => Ok(()),
        _ => Err(ApiError::invalid("Use star or read.", "kind")),
    }
}

pub(super) async fn set(
    state: &AppState,
    user: &User,
    id: i64,
    rec: &str,
    kind: &str,
    on: bool,
) -> Result<(), ApiError> {
    let (mut tx, app, actor) = open(state, user, id).await?;
    let row = records::read(&mut tx, &app, &actor, rec).await?;
    check_kind(kind)?;
    if on {
        // The username FK handles erasure. Only the permanent account number
        // determines ownership, including after a name has been reused.
        sqlx::query(
            "INSERT INTO app_marks(app,rec,uid,username,kind) VALUES($1,$2,$3,$4,$5)
             ON CONFLICT(app,uid,kind,rec) DO NOTHING",
        )
        .bind(app.id)
        .bind(&row.id)
        .bind(user.uid)
        .bind(&user.username)
        .bind(kind)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query("DELETE FROM app_marks WHERE app=$1 AND rec=$2 AND uid=$3 AND kind=$4")
            .bind(app.id)
            .bind(&row.id)
            .bind(user.uid)
            .bind(kind)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn list(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
    kind: &str,
    cursor: Option<&str>,
) -> Result<AppMarks, ApiError> {
    check_kind(kind)?;
    let list = page::List::new("app-marks-v1", app, actor, uid, kind);
    let mut before = list.before(cursor)?;
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT m.position_id,m.rec,COALESCE(u.username,'') FROM app_marks m
         JOIN app_records r ON r.app=m.app AND r.id=m.rec
         LEFT JOIN users u ON u.username=r.author AND u.password_hash<>'!purging'
         WHERE m.app=$1 AND m.uid=$2 AND m.kind=$3 AND m.position_id<$4
         ORDER BY m.position_id DESC LIMIT $5",
    )
    .bind(app.id)
    .bind(uid)
    .bind(kind)
    .bind(before)
    .bind((MAX_SCAN + 1) as i64)
    .fetch_all(&mut *conn)
    .await?;
    let mut records = Vec::new();
    let mut bytes = 0;
    let mut more = rows.len() > MAX_SCAN;
    for (position, rec, live_author) in rows.into_iter().take(MAX_SCAN) {
        // Visibility and masks may have changed since this mark was set.
        // Stop before consuming the first visible record of the next page.
        if let Some(mut row) = allowed(records::read(conn, app, actor, &rec).await)? {
            // A purge can be in progress before the stored author is cleared.
            // Never fill an author the record projection masked.
            if row.author != live_author {
                row.author.clear();
            }
            let size = serde_json::to_vec(&row).map_err(ApiError::internal)?.len();
            if records.len() == page::SIZE
                || (!records.is_empty() && bytes + size > page::MAX_BYTES)
            {
                more = true;
                break;
            }
            bytes += size;
            records.push(row);
        }
        before = position;
    }
    Ok(AppMarks {
        records,
        cursor: more.then(|| list.next(before)),
        more,
    })
}
