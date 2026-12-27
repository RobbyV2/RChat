use super::{
    Actor, AnyConnection, ApiError, App, AppRecord, Page, Query, Value, collection, has_mask,
};
use crate::api::sealed;

const LIST: &str = "app-records-v1";
const HOUR_MS: i64 = 3_600_000;
const MAX_SCAN: usize = 2_000;
// Limit both memory and overfetch when a page fills near the start of the scan.
const CHUNK: usize = 16;
const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;

fn invalid_cursor() -> ApiError {
    ApiError::invalid(
        "This cursor is no longer good. Start this list again.",
        "cursor",
    )
}

// The last scanned row may have failed the read rule. Its time and id never go
// on the wire in the clear. Edits do not move a row across a page boundary.
struct Position {
    created: i64,
    id: String,
}

impl Position {
    fn start(actor: &Actor, binding: &[&str], raw: Option<&str>) -> Result<Self, ApiError> {
        let Some(raw) = raw else {
            return Ok(Self {
                created: i64::MAX,
                id: String::new(),
            });
        };
        let parts =
            sealed::open(&actor.pepper, LIST, binding, raw, 3).map_err(|_| invalid_cursor())?;
        let expires: i64 = parts[2].parse().map_err(|_| invalid_cursor())?;
        if expires <= actor.now {
            return Err(invalid_cursor());
        }
        Ok(Self {
            created: parts[0].parse().map_err(|_| invalid_cursor())?,
            id: parts[1].clone(),
        })
    }

    fn cursor(&self, actor: &Actor, binding: &[&str]) -> String {
        let expires = actor.now.saturating_add(HOUR_MS);
        sealed::seal(
            &actor.pepper,
            LIST,
            binding,
            &[&self.created.to_string(), &self.id, &expires.to_string()],
        )
    }
}

// The built-in templates omit the optional search list. In that case use
// written fields, excluding any field subject to a mask.
fn search_fields(coll: &Value) -> Vec<&str> {
    let mut names = Vec::new();
    for field in coll["fields"].as_array().into_iter().flatten() {
        let Some(name) = field["name"].as_str() else {
            continue;
        };
        let written = matches!(field["type"].as_str(), Some("text" | "markdown"))
            || (field["type"] == "doc"
                && matches!(field["doc"]["kind"].as_str(), Some("text" | "rich")));
        if !written {
            continue;
        }
        if let Some(search) = coll.get("search")
            && !search
                .as_array()
                .is_some_and(|keys| keys.iter().any(|key| key == name))
        {
            continue;
        }
        if has_mask(coll, name) {
            continue;
        }
        names.push(name);
    }
    names
}

pub(super) async fn query(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    req: Query,
) -> Result<Page, ApiError> {
    let coll = collection(app, &req.collection)?;
    let limit = req.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(ApiError::invalid("Choose a limit from 1 to 200.", "limit"));
    }
    let q = req.q.as_deref().unwrap_or_default();
    if q.len() > 256 || q.contains('\0') {
        return Err(ApiError::invalid("Invalid search text.", "q"));
    }
    let q = q.trim().to_lowercase();
    let fields = search_fields(coll);
    let app_id = app.id.to_string();
    let revision = app.revision.to_string();
    let binding = [app_id.as_str(), &revision, &actor.name, &req.collection, &q];
    let mut after = Position::start(actor, &binding, req.cursor.as_deref())?;
    let mut records = Vec::with_capacity(limit as usize);
    if !q.is_empty() && fields.is_empty() {
        return Ok(Page {
            records,
            cursor: None,
            more: false,
        });
    }
    let mut remaining = MAX_SCAN;
    let mut bytes = 0usize;
    'scan: while remaining > 0 {
        let take = CHUNK.min(remaining);
        let rows = sqlx::query(
            "SELECT id,collection,author,created_at,updated_at,version,data FROM app_records
             WHERE app=$1 AND collection=$2 AND (created_at,id)<($3,$4)
             ORDER BY created_at DESC,id DESC LIMIT $5",
        )
        .bind(app.id)
        .bind(&req.collection)
        .bind(after.created)
        .bind(&after.id)
        .bind(take as i64)
        .fetch_all(&mut *conn)
        .await?;
        for row in &rows {
            let row = AppRecord::from_row(row)?;
            let position = Position {
                created: row.created_at,
                id: row.id.clone(),
            };
            if let Some(record) = row.project(app, actor)
                && (q.is_empty()
                    || fields.iter().any(|name| {
                        record.values[*name]
                            .as_str()
                            .is_some_and(|s| s.to_lowercase().contains(&q))
                    }))
            {
                // Stop before consuming the next visible match. Hidden or nonmatching
                // rows after a full page alone do not produce another page.
                if records.len() == limit as usize {
                    break 'scan;
                }
                // Count the projected values, so a masked document cannot
                // change a viewer's page boundary.
                let size = serde_json::to_vec(&record.values)
                    .map_err(ApiError::internal)?
                    .len();
                if !records.is_empty() && bytes + size > MAX_PAGE_BYTES {
                    break 'scan;
                }
                bytes += size;
                records.push(record);
            }
            after = position;
        }
        if rows.len() < take {
            return Ok(Page {
                records,
                cursor: None,
                more: false,
            });
        }
        remaining -= take;
    }
    Ok(Page {
        records,
        cursor: Some(after.cursor(actor, &binding)),
        more: true,
    })
}
