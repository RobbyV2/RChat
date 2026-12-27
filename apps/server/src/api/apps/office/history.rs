//! Live state is compacted on every edit. Saved versions have a separate
//! budget and form one base followed by Yjs deltas, oldest first.
use super::{
    Actor, AnyConnection, ApiError, AppDocVersion, Field, StatusCode, Value, content, not_found,
};
use rchat_app_docs::Document;
use sqlx::Row;

const MAX_VERSIONS: usize = 50;
const MAX_BYTES: usize = 32 << 20;
const IDLE_MS: i64 = 30 * 60 * 1000;

pub(super) struct Live {
    pub state: Vec<u8>,
    edited_at: i64,
    pub synchronized: bool,
}

impl Live {
    pub fn idle(&self, now: i64) -> bool {
        now.saturating_sub(self.edited_at) >= IDLE_MS
    }
}

impl Field {
    pub(super) async fn live(&self, conn: &mut AnyConnection) -> Result<Live, ApiError> {
        let stored: Option<(Vec<u8>, i64)> = sqlx::query_as(
            "SELECT state,edited_at FROM app_docs WHERE app=$1 AND rec=$2 AND field=$3",
        )
        .bind(self.app)
        .bind(&self.rec)
        .bind(&self.key)
        .fetch_optional(conn)
        .await?;
        let (base, edited_at) = stored.unwrap_or((vec![0, 0], self.updated_at));
        // The ordinary records endpoint may have replaced this field since
        // the last Office write. Keep the old clocks when reconciling it.
        let state = content::replace(&base, &self.value)?;
        let synchronized = state == base;
        Ok(Live {
            state,
            edited_at: if synchronized {
                edited_at
            } else {
                self.updated_at
            },
            synchronized,
        })
    }

    pub(super) async fn store(
        &self,
        conn: &mut AnyConnection,
        state: &[u8],
        at: i64,
    ) -> Result<(), ApiError> {
        if state.len() > self.max_state {
            return Err(content::full());
        }
        sqlx::query(
            "INSERT INTO app_docs(app,rec,field,state,edited_at) VALUES ($1,$2,$3,$4,$5)
             ON CONFLICT(app,rec,field) DO UPDATE SET state=excluded.state,edited_at=excluded.edited_at",
        ).bind(self.app).bind(&self.rec).bind(&self.key).bind(state).bind(at).execute(conn).await?;
        Ok(())
    }

    pub(super) async fn versions(
        &self,
        conn: &mut AnyConnection,
    ) -> Result<Vec<AppDocVersion>, ApiError> {
        let rows = sqlx::query(
            "SELECT n,name,author,created_at FROM app_doc_versions
             WHERE app=$1 AND rec=$2 AND field=$3 ORDER BY n DESC",
        )
        .bind(self.app)
        .bind(&self.rec)
        .bind(&self.key)
        .fetch_all(conn)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(AppDocVersion {
                    n: row.try_get("n")?,
                    name: row.try_get("name")?,
                    author: if self.show_author {
                        row.try_get("author")?
                    } else {
                        String::new()
                    },
                    created_at: row.try_get("created_at")?,
                })
            })
            .collect()
    }

    pub(super) async fn snapshot(
        &self,
        conn: &mut AnyConnection,
        n: i64,
    ) -> Result<Value, ApiError> {
        let rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(
            "SELECT n,delta FROM app_doc_versions
             WHERE app=$1 AND rec=$2 AND field=$3 AND n<=$4 ORDER BY n",
        )
        .bind(self.app)
        .bind(&self.rec)
        .bind(&self.key)
        .bind(n)
        .fetch_all(conn)
        .await?;
        if rows.last().map(|row| row.0) != Some(n) {
            return Err(not_found());
        }
        let doc = Document::load(rows.iter().map(|row| &row.1)).map_err(ApiError::internal)?;
        content::value(&doc, self.value.is_string())
    }

    pub(super) async fn save(
        &self,
        conn: &mut AnyConnection,
        actor: &Actor,
        live: &Live,
        name: String,
    ) -> Result<AppDocVersion, ApiError> {
        let mut rows: Vec<(i64, String, Vec<u8>)> = sqlx::query_as(
            "SELECT n,name,delta FROM app_doc_versions
             WHERE app=$1 AND rec=$2 AND field=$3 ORDER BY n",
        )
        .bind(self.app)
        .bind(&self.rec)
        .bind(&self.key)
        .fetch_all(&mut *conn)
        .await?;
        let n = rows
            .last()
            .map_or(0, |row| row.0)
            .checked_add(1)
            .ok_or_else(content::stale)?;
        let delta = difference(&rows, &live.state)?;
        self.store(conn, &live.state, live.edited_at).await?;
        sqlx::query(
            "INSERT INTO app_doc_versions(app,rec,field,n,name,author,created_at,delta)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(self.app)
        .bind(&self.rec)
        .bind(&self.key)
        .bind(n)
        .bind(&name)
        .bind(&actor.name)
        .bind(actor.now)
        .bind(&delta)
        .execute(&mut *conn)
        .await?;
        rows.push((n, name.clone(), delta));
        while rows.len() > MAX_VERSIONS
            || rows.iter().map(|row| row.2.len()).sum::<usize>() > MAX_BYTES
        {
            let (removed, i) = fold(&mut rows)?;
            let (next, _, delta) = &rows[i];
            sqlx::query("UPDATE app_doc_versions SET delta=$1 WHERE app=$2 AND rec=$3 AND field=$4 AND n=$5")
                .bind(delta).bind(self.app).bind(&self.rec).bind(&self.key).bind(*next).execute(&mut *conn).await?;
            sqlx::query(
                "DELETE FROM app_doc_versions WHERE app=$1 AND rec=$2 AND field=$3 AND n=$4",
            )
            .bind(self.app)
            .bind(&self.rec)
            .bind(&self.key)
            .bind(removed)
            .execute(&mut *conn)
            .await?;
        }
        Ok(AppDocVersion {
            n,
            name,
            created_at: actor.now,
            author: if self.show_author {
                actor.name.clone()
            } else {
                String::new()
            },
        })
    }
}

type Version = (i64, String, Vec<u8>);

fn difference(rows: &[Version], current: &[u8]) -> Result<Vec<u8>, ApiError> {
    if rows.is_empty() {
        return Ok(current.to_vec());
    }
    let prior = Document::load(rows.iter().map(|row| &row.2)).map_err(ApiError::internal)?;
    let vector = prior.state_vector().map_err(ApiError::internal)?;
    Document::load([current])
        .and_then(|doc| doc.state_since(&vector))
        .map_err(ApiError::internal)
}

// Never evict a named version or the just-requested save. The caller holds
// the installation lock and rolls back the whole transaction on refusal.
fn fold(rows: &mut Vec<Version>) -> Result<(i64, usize), ApiError> {
    let i = rows
        .iter()
        .take(rows.len().saturating_sub(1))
        .position(|row| row.1.is_empty())
        .ok_or_else(|| ApiError::conflict(StatusCode::CONFLICT, "The saved versions are full."))?;
    let (removed, _, before) = rows.remove(i);
    let next = &mut rows[i].2;
    *next = if i == 0 {
        Document::load([&before, &*next]).and_then(|doc| doc.compact())
    } else {
        rchat_app_docs::merge(&before, next)
    }
    .map_err(ApiError::internal)?;
    Ok((removed, i))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_survive_folding_and_a_restore() {
        let mut state = vec![0, 0];
        let mut rows = Vec::new();
        for (i, (name, text)) in [("", "a"), ("keep", "a b"), ("", "b"), ("last", "a")]
            .iter()
            .enumerate()
        {
            state = content::replace(&state, &Value::from(*text)).unwrap();
            let delta = difference(&rows, &state).unwrap();
            rows.push((i as i64 + 1, name.to_string(), delta));
        }
        assert_eq!(fold(&mut rows).unwrap(), (1, 0));
        assert_eq!(fold(&mut rows).unwrap(), (3, 1));
        assert!(fold(&mut rows).is_err());
        let mut doc = Document::load([&rows[0].2]).unwrap();
        assert_eq!(doc.plain_text("body").unwrap(), "a b");
        doc.apply(&rows[1].2).unwrap();
        assert_eq!(doc.plain_text("body").unwrap(), "a");
    }
}
