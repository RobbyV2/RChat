//! Keep a wiki revision's plain fields and its sealed copy in sync across storage changes.

use super::{COPIES_BATCH, Direction, Target, servers};
use crate::api::forum::wiki::SEALED;
use crate::api::{ApiError, seal};
use crate::crypt::copies;
use crate::db::{self, Db};

#[derive(sqlx::FromRow)]
struct Revision {
    id: i64,
    server: String,
    title: Option<String>,
    body: String,
    sealed: Option<Vec<u8>>,
}

pub(super) async fn migrate(
    db: &Db,
    target: &Target,
    direction: Direction,
) -> Result<(), ApiError> {
    let Some((scope, name)) = servers(target) else {
        return Ok(());
    };
    let form = match direction {
        Direction::Seal => "s.sealed IS NULL",
        Direction::Unseal => "s.sealed IS NOT NULL AND r.title IS NULL AND r.content = ''",
    };
    let sql = format!(
        "SELECT r.id, c.server, r.title, r.content AS body, s.sealed FROM post_revisions r
         JOIN messages m ON m.id = r.message_id JOIN channels c ON c.id = m.channel_id
         LEFT JOIN post_revision_seals s ON s.revision_id = r.id
         WHERE r.id > $1 AND {scope} AND {form} ORDER BY r.id LIMIT $2"
    );
    let mut after = 0_i64;
    loop {
        let rows: Vec<Revision> = sqlx::query_as(sqlx::AssertSqlSafe(sql.clone()))
            .bind(after)
            .bind(COPIES_BATCH)
            .bind(name.unwrap_or(""))
            .fetch_all(db)
            .await?;
        let opener =
            copies::Opener::of(db, rows.iter().filter_map(|r| r.sealed.as_deref())).await?;
        for row in &rows {
            match (direction, &row.sealed) {
                (Direction::Seal, None) => row.seal(db).await?,
                (Direction::Unseal, Some(record)) => row.unseal(db, &opener, record).await?,
                _ => {}
            }
        }
        if direction == Direction::Seal && !rows.is_empty() {
            super::scrubbed(db).await;
        }
        match rows.last() {
            Some(last) if rows.len() as i64 == COPIES_BATCH => after = last.id,
            _ => return Ok(()),
        }
    }
}

impl Revision {
    /// Compare both plain fields and the owning server. Commit only if the matching
    /// insert or delete of the sealed copy also succeeds in this transaction.
    async fn replace(
        &self,
        conn: &mut sqlx::AnyConnection,
        title: Option<&str>,
        content: &str,
    ) -> sqlx::Result<bool> {
        let changed = sqlx::query(
            "UPDATE post_revisions SET title = $1, content = $2 WHERE id = $3
             AND (title = $4 OR (title IS NULL AND $4 IS NULL)) AND content = $5
             AND EXISTS (SELECT 1 FROM messages m JOIN channels c ON c.id = m.channel_id
                         WHERE m.id = post_revisions.message_id AND c.server = $6)",
        )
        .bind(title)
        .bind(content)
        .bind(self.id)
        .bind(&self.title)
        .bind(&self.body)
        .bind(&self.server)
        .execute(conn)
        .await?;
        Ok(changed.rows_affected() == 1)
    }

    async fn seal(&self, db: &Db) -> Result<(), ApiError> {
        let mut tx = db::begin_write(db).await?;
        let source = seal::Source::Server(&self.server);
        let Some(sealer) = seal::copy_sealer_of(&db::ring(db), &mut tx, source).await? else {
            return Ok(());
        };
        if !self.replace(&mut tx, None, "").await? {
            return Ok(());
        }
        let plain = serde_json::to_vec(&(&self.title, &self.body)).map_err(ApiError::internal)?;
        let inserted = sqlx::query(
            "INSERT INTO post_revision_seals(revision_id, sealed) VALUES($1, $2)
             ON CONFLICT(revision_id) DO NOTHING",
        )
        .bind(self.id)
        .bind(sealer.seal(SEALED, &self.id.to_string(), &plain))
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 1 {
            tx.commit().await?;
        }
        Ok(())
    }

    async fn unseal(
        &self,
        db: &Db,
        opener: &copies::Opener,
        record: &[u8],
    ) -> Result<(), ApiError> {
        let Some(plain) = opener.open(SEALED, &self.id.to_string(), record) else {
            return Ok(());
        };
        let Ok((title, content)) = serde_json::from_slice::<(Option<String>, String)>(&plain)
        else {
            return Ok(());
        };
        let mut tx = db::begin_write(db).await?;
        if !self.replace(&mut tx, title.as_deref(), &content).await? {
            return Ok(());
        }
        let deleted =
            sqlx::query("DELETE FROM post_revision_seals WHERE revision_id = $1 AND sealed = $2")
                .bind(self.id)
                .bind(record)
                .execute(&mut *tx)
                .await?;
        if deleted.rows_affected() == 1 {
            tx.commit().await?;
        }
        Ok(())
    }
}
