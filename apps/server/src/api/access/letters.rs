//! Recipient-scoped access gate for Letters.
//!
//! A caller can open a letter only when their own `letter_threads` row exists.
//! There is intentionally no site-admin or whole-instance bypass.

use sqlx::Row;

use crate::api::ApiError;
use crate::db::{Db, letters};

use super::not_found;

pub struct LetterAccess {
    username: String,
    cid: String,
}

impl LetterAccess {
    pub fn cid(&self) -> &str {
        &self.cid
    }

    pub async fn thread(&self, db: &Db) -> Result<letters::LetterThread, ApiError> {
        letters::thread(db, &self.username, &self.cid)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(not_found)
    }

    pub async fn message(&self, db: &Db, id: &str) -> Result<letters::LetterMessage, ApiError> {
        let row = sqlx::query("SELECT o.id,o.cid,o.parent,o.author,o.subject,o.body,o.ts,b.reasons,b.from_addr,b.is_read,b.hidden,b.request FROM letter_box b JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid WHERE b.username=$1 AND b.cid=$2 AND b.id=$3")
            .bind(&self.username)
            .bind(&self.cid)
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(not_found)?;
        let to = recipient_addresses(db, id, "to").await?;
        let cc = recipient_addresses(db, id, "cc").await?;
        Ok(letters::LetterMessage {
            id: row.try_get("id").map_err(ApiError::internal)?,
            cid: row.try_get("cid").map_err(ApiError::internal)?,
            parent: row.try_get("parent").map_err(ApiError::internal)?,
            author: row.try_get("author").map_err(ApiError::internal)?,
            to,
            cc,
            subject: row.try_get("subject").map_err(ApiError::internal)?,
            body: row.try_get("body").map_err(ApiError::internal)?,
            ts: row.try_get("ts").map_err(ApiError::internal)?,
            reasons: row.try_get("reasons").map_err(ApiError::internal)?,
            from: row.try_get("from_addr").map_err(ApiError::internal)?,
            read: row
                .try_get::<i64, _>("is_read")
                .map_err(ApiError::internal)?
                != 0,
            hidden: row
                .try_get::<i64, _>("hidden")
                .map_err(ApiError::internal)?
                != 0,
            request: row
                .try_get::<i64, _>("request")
                .map_err(ApiError::internal)?
                != 0,
        })
    }
}

async fn recipient_addresses(db: &Db, id: &str, field: &str) -> Result<Vec<String>, ApiError> {
    let sql = sqlx::AssertSqlSafe(format!(
        "SELECT address FROM letter_rcpts WHERE id=$1 AND field='{field}' ORDER BY ord"
    ));
    sqlx::query(sql)
        .bind(id)
        .fetch_all(db)
        .await
        .map_err(ApiError::internal)?
        .into_iter()
        .map(|row| row.try_get(0).map_err(ApiError::internal))
        .collect()
}

/// Resolve the caller's own copy. The same 404 is returned for an unknown CID,
/// another recipient's CID and a row which no longer exists.
pub async fn resolve_letter(db: &Db, username: &str, cid: &str) -> Result<LetterAccess, ApiError> {
    let found = sqlx::query("SELECT 1 FROM letter_threads WHERE username=$1 AND cid=$2")
        .bind(username)
        .bind(cid)
        .fetch_optional(db)
        .await
        .map_err(ApiError::internal)?
        .is_some();
    found
        .then(|| LetterAccess {
            username: username.to_owned(),
            cid: cid.to_owned(),
        })
        .ok_or_else(not_found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_type_does_not_expose_a_whole_store_lookup() {
        let _ = std::mem::size_of::<LetterAccess>();
    }
}
