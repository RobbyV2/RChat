use super::{
    Actor, ApiError, App, AppReplies, AppReply, AppState, StatusCode, Tx, User, not_found, open,
    page, records,
};
use sqlx::{AnyConnection, Row};

pub(super) struct Thread {
    app: App,
    actor: Actor,
    uid: i64,
    rec: String,
    writable: bool,
    show_author: bool,
    limit: usize,
}

fn permission(app: &App, actor: &Actor, record: &records::AppRecord) -> Result<bool, ApiError> {
    let collection = app.definition["collections"]
        .as_array()
        .and_then(|list| list.iter().find(|c| c["name"] == record.collection))
        .ok_or_else(not_found)?;
    match collection["thread"]["reply"].as_str() {
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some("me.admin") => Ok(actor.manager),
        Some("author == me") => Ok(!record.author.is_empty() && record.author == actor.name),
        _ => Err(not_found()),
    }
}

pub(super) async fn thread(
    state: &AppState,
    user: &User,
    id: i64,
    rec: &str,
) -> Result<(Tx, Thread), ApiError> {
    let (mut tx, app, actor) = open(state, user, id).await?;
    let row = records::read(&mut tx, &app, &actor, rec).await?;
    let writable = permission(&app, &actor, &row)?;
    Ok((
        tx,
        Thread {
            app,
            actor,
            uid: user.uid,
            rec: row.id,
            writable,
            show_author: !row.author.is_empty(),
            limit: state.limits.message_max_chars,
        },
    ))
}

fn conflict() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "This reply has changed. Reload it and try again.",
    )
}

impl Thread {
    pub(super) async fn list(
        &self,
        conn: &mut AnyConnection,
        cursor: Option<&str>,
    ) -> Result<AppReplies, ApiError> {
        let list = page::List::new(
            "app-replies-v1",
            &self.app,
            &self.actor,
            self.uid,
            &self.rec,
        );
        let mut before = list.before(cursor)?;
        // Resolve the original account number at read time. A new account
        // with the same username never becomes the author of an old reply.
        let rows = sqlx::query(
            "SELECT r.position_id,r.id,COALESCE(u.username,'') AS author,r.body,r.created_at,r.version
             FROM app_replies r LEFT JOIN users u ON u.uid=r.author_uid AND u.password_hash<>'!purging'
             WHERE r.app=$1 AND r.rec=$2 AND r.position_id<$3
             ORDER BY r.position_id DESC LIMIT $4",
        )
        .bind(self.app.id)
        .bind(&self.rec)
        .bind(before)
        .bind((page::SIZE + 1) as i64)
        .fetch_all(conn)
        .await?;
        let mut replies = Vec::new();
        let mut bytes = 0;
        let mut more = false;
        for row in rows {
            let body: String = row.try_get("body")?;
            if replies.len() == page::SIZE
                || (!replies.is_empty() && bytes + body.len() > page::MAX_BYTES)
            {
                more = true;
                break;
            }
            bytes += body.len();
            before = row.try_get("position_id")?;
            replies.push(AppReply {
                id: row.try_get("id")?,
                author: if self.show_author {
                    row.try_get("author")?
                } else {
                    String::new()
                },
                body,
                created_at: row.try_get("created_at")?,
                version: row.try_get("version")?,
            });
        }
        Ok(AppReplies {
            replies,
            cursor: more.then(|| list.next(before)),
            more,
        })
    }

    fn require_write(&self) -> Result<(), ApiError> {
        self.writable
            .then_some(())
            .ok_or_else(|| ApiError::app(StatusCode::FORBIDDEN, "Refused by the app."))
    }

    async fn check_limit(&self, conn: &mut AnyConnection, body: &str) -> Result<(), ApiError> {
        let limit = crate::api::access_profiles::account_limit(
            conn,
            &self.actor.name,
            rchat_access_policy::Limit::Message,
            self.limit as i64,
        )
        .await?;
        crate::api::check_len(body, limit as usize, "Body")
    }

    fn written(&self, id: i64, body: String, created_at: i64, version: i64) -> AppReply {
        AppReply {
            id,
            author: if self.show_author {
                self.actor.name.clone()
            } else {
                String::new()
            },
            body,
            created_at,
            version,
        }
    }

    pub(super) async fn add(
        &self,
        conn: &mut AnyConnection,
        checked: Result<String, ApiError>,
    ) -> Result<AppReply, ApiError> {
        self.require_write()?;
        let body = checked?;
        self.check_limit(conn, &body).await?;
        // The public id never reveals how many replies other threads have.
        for _ in 0..3 {
            let id = rand::random_range(1..=9_007_199_254_740_991_i64);
            let saved = sqlx::query(
                "INSERT INTO app_replies(app,rec,id,author_uid,body,created_at)
                 VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(app,rec,id) DO NOTHING",
            )
            .bind(self.app.id)
            .bind(&self.rec)
            .bind(id)
            .bind(self.uid)
            .bind(&body)
            .bind(self.actor.now)
            .execute(&mut *conn)
            .await?;
            if saved.rows_affected() == 1 {
                return Ok(self.written(id, body, self.actor.now, 1));
            }
        }
        Err(ApiError::unavailable(
            "Could not save this reply. Try again.",
            None,
        ))
    }

    async fn owned(&self, conn: &mut AnyConnection, id: i64, version: i64) -> Result<(), ApiError> {
        self.require_write()?;
        let stored: i64 = sqlx::query_scalar(
            "SELECT version FROM app_replies WHERE app=$1 AND rec=$2 AND id=$3 AND author_uid=$4",
        )
        .bind(self.app.id)
        .bind(&self.rec)
        .bind(id)
        .bind(self.uid)
        .fetch_optional(conn)
        .await?
        .ok_or_else(not_found)?;
        (version == stored).then_some(()).ok_or_else(conflict)
    }

    pub(super) async fn edit(
        &self,
        conn: &mut AnyConnection,
        id: i64,
        version: i64,
        checked: Result<String, ApiError>,
    ) -> Result<AppReply, ApiError> {
        self.owned(conn, id, version).await?;
        let body = checked?;
        self.check_limit(conn, &body).await?;
        let next = version.checked_add(1).ok_or_else(conflict)?;
        let created_at = sqlx::query_scalar(
            "UPDATE app_replies SET body=$1,version=$2
             WHERE app=$3 AND rec=$4 AND id=$5 AND author_uid=$6 AND version=$7 RETURNING created_at",
        )
        .bind(&body)
        .bind(next)
        .bind(self.app.id)
        .bind(&self.rec)
        .bind(id)
        .bind(self.uid)
        .bind(version)
        .fetch_optional(conn)
        .await?
        .ok_or_else(conflict)?;
        Ok(self.written(id, body, created_at, next))
    }

    pub(super) async fn remove(
        &self,
        conn: &mut AnyConnection,
        id: i64,
        version: i64,
    ) -> Result<(), ApiError> {
        self.owned(conn, id, version).await?;
        let removed = sqlx::query(
            "DELETE FROM app_replies WHERE app=$1 AND rec=$2 AND id=$3 AND author_uid=$4 AND version=$5",
        )
        .bind(self.app.id)
        .bind(&self.rec)
        .bind(id)
        .bind(self.uid)
        .bind(version)
        .execute(conn)
        .await?;
        (removed.rows_affected() == 1)
            .then_some(())
            .ok_or_else(conflict)
    }
}
