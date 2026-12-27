//! A trigger observes only the caller's surviving projected versions. Its
//! output joins the original transaction once, without firing another trigger.

use super::{
    Actor, AnyConnection, ApiError, App, Catalog, DEADLINE, Event, MAX_WRITES, Scope, Settings,
    not_found, propose, records, rules, timed_out, timeout, too_many_writes,
};
use axum::http::StatusCode;
use serde_json::json;

const MAX_RUNS: usize = 8;

pub(in crate::api::apps) async fn after_write(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    written: &records::Written,
) -> Result<(), ApiError> {
    if app.dm.is_some()
        || actor.link.is_some()
        || written.records.is_empty()
        || app.definition["actions"]
            .as_array()
            .is_none_or(Vec::is_empty)
    {
        return Ok(());
    }
    timeout(DEADLINE, fire(conn, app, actor, settings, written))
        .await
        .map_err(|_| timed_out())?
}

async fn fire(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    written: &records::Written,
) -> Result<(), ApiError> {
    let catalog = Catalog::parse(&app.definition)?;
    let mut jobs = Vec::new();
    for (i, row) in written.records.iter().enumerate() {
        let event = if row.version == 1 {
            Event::Create
        } else {
            Event::Update
        };
        for index in catalog.matching(&row.collection, event) {
            if jobs.len() >= MAX_RUNS {
                return Err(ApiError::account_limit(
                    StatusCode::BAD_REQUEST,
                    "Too many triggers for one write.",
                    "app_triggers_per_write",
                    MAX_RUNS as u32,
                ));
            }
            jobs.push((i, index, event));
        }
    }
    let mut writes = Vec::new();
    for (i, index, event) in jobs {
        let action = &catalog.actions[index];
        let args = match rules::action_args(
            &app.definition,
            &app.definition["actions"][index],
            actor,
            &json!({}),
        ) {
            Ok(args) => args,
            Err(error) if error.status() == StatusCode::FORBIDDEN => continue,
            Err(error) => return Err(error),
        };
        // Rebind under the same caller before giving a guest any values.
        // An echo from an earlier view or another member cannot widen access.
        let source = &written.records[i];
        let row = records::read(conn, app, actor, &source.id).await?;
        if row.id != source.id
            || row.collection != source.collection
            || row.version != source.version
        {
            return Err(not_found());
        }
        let record = (action.scope == Scope::Record).then_some(&row);
        let output = propose(action, actor, settings, &args, record, Some(event)).await?;
        if writes.len() + output.writes.len() > MAX_WRITES {
            return Err(too_many_writes());
        }
        writes.extend(output.writes);
    }
    if !writes.is_empty() {
        records::write(conn, app, actor, records::WriteRequest { writes }).await?;
    }
    Ok(())
}
