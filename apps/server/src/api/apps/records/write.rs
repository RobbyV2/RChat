use super::{
    Actor, AnyConnection, ApiError, App, AppRecord, BTreeMap, Value, Write, WriteRequest, Written,
    collection, ids, load, not_found, references, rules, unique, usage,
};
use axum::http::StatusCode;

fn conflict() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "This record has changed. Reload it and try again.",
    )
}

async fn current(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    id: &str,
    version: i64,
) -> Result<AppRecord, ApiError> {
    let id = ids::resolve(app, actor, id)?;
    let record = load(conn, app, &id).await?.ok_or_else(not_found)?;
    // An invisible record cannot disclose even whether a version is stale.
    record.visible_values(app, actor).ok_or_else(not_found)?;
    if record.version != version {
        return Err(conflict());
    }
    Ok(record)
}

async fn create(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    name: String,
    mut values: Value,
    cid: Option<&str>,
    checks: &mut references::Checks,
) -> Result<AppRecord, ApiError> {
    let coll = collection(app, &name)?;
    let id = ids::make(app, actor, &name, cid)?;
    references::resolve(app, actor, coll, &mut values)?;
    let cleaned = rules::create(&app.definition, &name, actor, &values)?;
    let data = serde_json::to_string(&cleaned).map_err(ApiError::internal)?;
    checks
        .validate(conn, app, actor, coll, &cleaned, None)
        .await?;
    let result = sqlx::query(
        "INSERT INTO app_records(app,id,collection,author,created_at,updated_at,version,data)
         VALUES ($1,$2,$3,$4,$5,$6,1,$7) ON CONFLICT(app,id) DO NOTHING",
    )
    .bind(app.id)
    .bind(&id)
    .bind(&name)
    .bind(&actor.name)
    .bind(actor.now)
    .bind(actor.now)
    .bind(data)
    .execute(conn)
    .await?;
    if result.rows_affected() != 1 {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "That already exists.",
        ));
    }
    Ok(AppRecord {
        id,
        collection: name,
        author: actor.name.clone(),
        created_at: actor.now,
        updated_at: actor.now,
        version: 1,
        values: cleaned,
    })
}

async fn update(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    mut row: AppRecord,
    mut patch: Value,
    checks: &mut references::Checks,
) -> Result<AppRecord, ApiError> {
    let coll = collection(app, &row.collection)?;
    references::resolve(app, actor, coll, &mut patch)?;
    let cleaned = rules::update(
        &app.definition,
        &row.collection,
        &actor.for_record(&row.id),
        &row.author,
        &row.values,
        &patch,
    )?;
    let data = serde_json::to_string(&cleaned).map_err(ApiError::internal)?;
    checks
        .validate(
            conn,
            app,
            actor,
            coll,
            &cleaned,
            Some((&row.values, &patch)),
        )
        .await?;
    let version = row.version.checked_add(1).ok_or_else(conflict)?;
    let result = sqlx::query(
        "UPDATE app_records SET updated_at=$1,version=$2,data=$3
         WHERE app=$4 AND id=$5 AND version=$6",
    )
    .bind(actor.now)
    .bind(version)
    .bind(data)
    .bind(app.id)
    .bind(&row.id)
    .bind(row.version)
    .execute(conn)
    .await?;
    if result.rows_affected() != 1 {
        return Err(conflict());
    }
    row.values = cleaned;
    row.updated_at = actor.now;
    row.version = version;
    Ok(row)
}

async fn delete(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    row: &AppRecord,
) -> Result<(), ApiError> {
    if !rules::can_delete(
        &app.definition,
        &row.collection,
        &actor.for_record(&row.id),
        &row.author,
        &row.values,
    ) {
        return Err(ApiError::app(StatusCode::FORBIDDEN, "Refused by the app."));
    }
    let result = sqlx::query("DELETE FROM app_records WHERE app=$1 AND id=$2 AND version=$3")
        .bind(app.id)
        .bind(&row.id)
        .bind(row.version)
        .execute(conn)
        .await?;
    if result.rows_affected() != 1 {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn apply(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    req: WriteRequest,
) -> Result<Written, ApiError> {
    if !(1..=500).contains(&req.writes.len()) {
        return Err(ApiError::invalid(
            "Send 1 to 500 changes at once.",
            "writes",
        ));
    }
    // The handler owns the transaction and propagates every error before commit.
    let mut ids = BTreeMap::new();
    let mut changed = BTreeMap::new();
    // Deletion cascades to the grant table. The request's original grant
    // projection must never apply to a different row with a reused client id.
    let mut retired = std::collections::HashSet::new();
    let mut usage = usage::Usage::default();
    let mut checks = references::Checks::default();
    for (order, op) in req.writes.into_iter().enumerate() {
        let row = match op {
            Write::Create {
                collection,
                values,
                cid,
            } => {
                let row = create(
                    conn,
                    app,
                    actor,
                    collection,
                    values,
                    cid.as_deref(),
                    &mut checks,
                )
                .await?;
                if retired.contains(&row.id) {
                    return Err(ApiError::invalid(
                        "Use a fresh client id after deleting a record.",
                        "cid",
                    ));
                }
                if let Some(cid) = cid
                    && ids.insert(cid, row.id.clone()).is_some()
                {
                    return Err(ApiError::invalid(
                        "Duplicate client id in this batch.",
                        "cid",
                    ));
                }
                row
            }
            Write::Update {
                id,
                version,
                values,
            } => {
                let row = current(conn, app, actor, &id, version).await?;
                usage.include(&row, -1);
                update(conn, app, actor, row, values, &mut checks).await?
            }
            Write::Delete { id, version } => {
                let row = current(conn, app, actor, &id, version).await?;
                delete(conn, app, actor, &row).await?;
                usage.include(&row, -1);
                changed.remove(&row.id);
                retired.insert(row.id);
                continue;
            }
        };
        usage.include(&row, 1);
        changed.insert(row.id.clone(), (order, row));
    }
    // The installation lock serializes quota checks. A delete may make room
    // for a create in the same batch regardless of their order.
    usage.apply(conn, app).await?;
    // Return each surviving record once. An earlier operation might have
    // exposed fields or a record that a later one hid or deleted.
    let mut changed: Vec<_> = changed.into_values().collect();
    changed.sort_unstable_by_key(|(order, _)| *order);
    unique::refresh(conn, app, &changed).await?;
    let records = changed
        .into_iter()
        .filter_map(|(_, row)| row.project(app, actor))
        .collect();
    Ok(Written { ids, records })
}
