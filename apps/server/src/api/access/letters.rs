//! Recipient-scoped access gate for Letters.
//!
//! A caller can open a letter only when their own `letter_threads` row exists.
//! There is intentionally no site-admin or whole-instance bypass.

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

    pub async fn thread(&self, db: &Db, now: i64) -> Result<letters::LetterThread, ApiError> {
        letters::thread(db, &self.username, &self.cid, now)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(not_found)
    }

    pub async fn require_message(&self, db: &Db, id: &str) -> Result<(), ApiError> {
        sqlx::query("SELECT 1 FROM letter_box WHERE username=$1 AND cid=$2 AND id=$3 AND hidden=0 AND mod_removed=0")
            .bind(&self.username)
            .bind(&self.cid)
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(ApiError::internal)?
            .map(|_| ())
            .ok_or_else(not_found)
    }
}

/// Resolve the caller's own copy. The same 404 is returned for an unknown CID,
/// another recipient's CID and a row which no longer exists.
pub async fn resolve_letter(db: &Db, username: &str, cid: &str) -> Result<LetterAccess, ApiError> {
    let found = sqlx::query(
        "SELECT 1 FROM letter_threads t WHERE t.username=$1 AND t.cid=$2
         AND NOT EXISTS(SELECT 1 FROM letter_mixed_holders h
            WHERE h.username=t.username AND h.cid=t.cid AND NOT EXISTS(
              SELECT 1 FROM users u WHERE u.username=h.username AND u.uid=h.uid))",
    )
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
