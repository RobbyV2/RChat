use super::{
    Actor, AnyConnection, ApiError, App, AppDocState, AppState, Field, Kind, Settings, SettingsExt,
    Tx, User, Value, Viewer, bump, content, not_found, open, records, screen,
};
use serde_json::json;

pub(super) async fn document(
    state: &AppState,
    user: &User,
    app: i64,
    rec: &str,
    key: &str,
) -> Result<(Tx, App, Actor, Field), ApiError> {
    let (mut tx, app, actor) = open(state, user, app).await?;
    let row = records::read(&mut tx, &app, &actor, rec).await?;
    let field = Field::visible(&app, row, key)?;
    Ok((tx, app, actor, field))
}

impl Field {
    pub(super) fn visible(
        app: &App,
        mut row: records::AppRecord,
        key: &str,
    ) -> Result<Self, ApiError> {
        // Use only the projection, including its canonical record id. A
        // masked field and a missing field give exactly the same answer.
        let value = row.values.get_mut(key).ok_or_else(not_found)?.take();
        let schema = app.definition["collections"]
            .as_array()
            .and_then(|items| items.iter().find(|c| c["name"] == row.collection))
            .and_then(|coll| coll["fields"].as_array())
            .and_then(|items| {
                items
                    .iter()
                    .find(|f| f["name"] == key && f["type"] == "doc")
            })
            .ok_or_else(not_found)?;
        Ok(Self {
            app: app.id,
            revision: app.revision,
            rec: row.id,
            key: key.to_owned(),
            value,
            version: row.version,
            updated_at: row.updated_at,
            created_at: row.created_at,
            show_author: !row.author.is_empty(),
            kind: match schema["doc"]["kind"].as_str() {
                Some("text" | "rich") => Kind::Text,
                Some("sheet") => Kind::Sheet,
                Some("slides") => Kind::Slides,
                Some("scene") => Kind::Scene,
                _ => return Err(not_found()),
            },
            max_state: schema["doc"]["max_kib"]
                .as_u64()
                .map_or(content::MAX_CONTENT, |kib| {
                    (kib.min((content::MAX_CONTENT >> 10) as u64) as usize) << 10
                }),
        })
    }

    pub(super) fn expect(&self, version: i64) -> Result<(), ApiError> {
        (self.version == version)
            .then_some(())
            .ok_or_else(content::stale)
    }

    pub(super) async fn editable(
        &self,
        conn: &mut AnyConnection,
        app: &App,
        actor: &Actor,
    ) -> Result<(), ApiError> {
        let patch = json!({(&self.key): self.value});
        records::check_update(conn, app, actor, &self.rec, &patch).await
    }

    // Validate the entire submitted value before matching any rows or cells.
    // In particular, never silently drop unknown fields or duplicate addresses.
    // Move the potentially large draft into the patch and back out again.
    async fn checked_draft(
        &self,
        conn: &mut AnyConnection,
        app: &App,
        actor: &Actor,
        draft: Value,
    ) -> Result<Value, ApiError> {
        let mut patch = Value::Object(Default::default());
        patch[self.key.as_str()] = draft;
        records::check_update(conn, app, actor, &self.rec, &patch).await?;
        Ok(patch[self.key.as_str()].take())
    }

    async fn write(
        &self,
        conn: &mut AnyConnection,
        app: &App,
        actor: &Actor,
        value: &Value,
    ) -> Result<Self, ApiError> {
        let update = records::Write::Update {
            id: self.rec.clone(),
            version: self.version,
            values: json!({(&self.key): value}),
        };
        let request = records::WriteRequest {
            writes: vec![update],
        };
        let mut result = records::write(conn, app, actor, request).await?;
        // A write whose new projection hides this field must never return
        // its bytes. Refuse the transaction rather than leaking an echo.
        let row = result.records.pop().ok_or_else(not_found)?;
        Self::visible(app, row, &self.key)
    }

    pub(super) fn same_sheet(&self, current: &Self) -> Result<(), ApiError> {
        if current.kind != Kind::Sheet
            || self.rec != current.rec
            || self.version != current.version
            || self.created_at != current.created_at
            || self.value != current.value
        {
            return Err(content::stale());
        }
        Ok(())
    }
}

pub(super) enum Change {
    Replace(Value),
    Merge { base: String, draft: Value },
    Text(String),
    Restore(i64),
    Import(Field, Value),
}

pub(super) async fn apply(
    state: &AppState,
    user: &User,
    path: (i64, String, String),
    version: i64,
    change: Change,
) -> Result<AppDocState, ApiError> {
    let settings = Settings::cached(&state.db).await;
    let (id, rec, key) = path;
    let (mut tx, app, actor) = open(state, user, id).await?;
    let viewer = Viewer {
        app: &app,
        actor: &actor,
        binding: (&actor, user.uid),
    };
    let field = viewer.field(&mut tx, &rec, &key).await?;
    let (response, updated) = apply_in(&mut tx, &viewer, &settings, field, version, change).await?;
    let primary = !tx.external();
    if primary && updated.is_some() {
        bump(&mut tx, app.id).await?;
    }
    tx.commit().await?;
    if primary
        && settings.apps_remote
        && settings.fed
        && app.dm.is_none()
        && let Some(record) = updated
    {
        crate::api::apps::remote::home::document_changed(state, &app, &record, &key).await;
    }
    Ok(response)
}

// Return the canonical record id only on a mutation. Both callers must
// finish their own transaction before publishing a refresh.
pub(super) async fn apply_in(
    conn: &mut AnyConnection,
    viewer: &Viewer<'_>,
    settings: &Settings,
    field: Field,
    version: i64,
    change: Change,
) -> Result<(AppDocState, Option<String>), ApiError> {
    let (app, actor) = (viewer.app, viewer.actor);
    let (proof, uid) = viewer.binding;
    if !matches!(change, Change::Merge { .. }) {
        field.expect(version)?;
    }
    let live = field.live(conn).await?;
    let checkpoint = matches!(change, Change::Restore(_)) || live.idle(actor.now);
    let (value, patched) = match change {
        Change::Replace(value) => (value, None),
        Change::Merge { base, draft } => {
            // Check the current grant even for a replay or a conflicting draft.
            // The final write checks the rules again with the merged value.
            let draft = field.checked_draft(conn, app, actor, draft).await?;
            let merged = field.merge_value(proof, uid, version, &base, draft)?;
            if merged == field.value {
                // A retry or a draft with no changes must not bump the record
                // or create another checkpoint.
                let result = field.response(proof, uid, &live.state, None, false)?;
                return Ok((result, None));
            }
            (merged, None)
        }
        Change::Import(before, value) => {
            before.same_sheet(&field)?;
            (value, None)
        }
        Change::Restore(n) => (field.snapshot(conn, n).await?, None),
        Change::Text(encoded) if field.kind == Kind::Text => {
            let (value, state) = content::patch(&live.state, &encoded)?;
            (value, Some(state))
        }
        Change::Text(_) => return Err(ApiError::invalid("Only text accepts updates.", "update")),
    };
    screen(settings, &value)?;
    let after = field.write(conn, app, actor, &value).await?;
    if checkpoint {
        field.save(conn, actor, &live, String::new()).await?;
    }
    let next = match patched {
        Some(state) if after.value == value => state,
        _ => content::replace(&live.state, &after.value)?,
    };
    field.store(conn, &next, actor.now).await?;
    let response = after.response(proof, uid, &next, None, false)?;
    Ok((response, Some(field.rec)))
}
