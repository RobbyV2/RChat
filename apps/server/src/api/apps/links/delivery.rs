use super::{
    Actor, AnyConnection, ApiError, App, AppLinkRoute, AppState, Settings, StatusCode, Switches,
    Value, contract, records, store,
};
use crate::api::apps::{bump, log, screen};
use rchat_settings::features::AppLinks;
use std::collections::BTreeSet;

pub(super) fn principal(name: &str, now: i64) -> Actor {
    Actor {
        name: format!("link:{name}"),
        link: Some(name.to_owned()),
        now,
        ..Default::default()
    }
}

async fn projected(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    id: &str,
) -> Result<Option<records::AppRecord>, ApiError> {
    match records::read(conn, app, actor, id).await {
        Ok(row) => Ok(Some(row)),
        Err(error) if error.status() == StatusCode::NOT_FOUND => Ok(None),
        Err(error) => Err(error),
    }
}

// The named link must make a difference to the decision. Re-evaluate as
// exactly the same non-member with every me.link(...) false. This also rules
// out public reads, inert mentions in comments and irrelevant OR branches.
pub(super) async fn admitted(
    conn: &mut AnyConnection,
    app: &App,
    link: &Actor,
    id: &str,
) -> Result<bool, ApiError> {
    let neutral = Actor {
        link: Some(String::new()),
        ..link.clone()
    };
    Ok(projected(conn, app, &neutral, id).await?.is_none())
}

pub(super) async fn payload(
    conn: &mut AnyConnection,
    app: &App,
    link: &Actor,
    route: &AppLinkRoute,
    caller: &records::AppRecord,
) -> Result<Option<Value>, ApiError> {
    let Some(row) = projected(conn, app, link, &caller.id).await? else {
        return Ok(None);
    };
    if row.collection != route.collection
        || row.version != caller.version
        || !admitted(conn, app, link, &row.id).await?
    {
        return Ok(None);
    }
    let fields: serde_json::Map<_, _> = route
        .fields
        .iter()
        .filter_map(|key| {
            let value = caller.values.get(key)?;
            (row.values.get(key) == Some(value)).then(|| (key.clone(), value.clone()))
        })
        .collect();
    Ok((!fields.is_empty()).then_some(Value::Object(fields)))
}

pub(super) async fn shared_with(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    id: &str,
) -> Result<Vec<String>, ApiError> {
    // Re-check the record before even reading a past receipt. Receipts survive
    // a pause or an end, and disappear on record deletion (including cid reuse).
    let row = records::read(conn, app, actor, id).await?;
    let mut labels: BTreeSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT label FROM app_link_receipts WHERE app=$1 AND rec=$2 UNION SELECT label FROM app_remote_receipts WHERE app=$1 AND rec=$2",
    )
    .bind(app.id)
    .bind(&row.id)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    for offer in store::offers(conn, app.id).await? {
        if !offer.approved_here(app) {
            continue;
        }
        if let Some(pair) = store::pair(state, conn, app, &offer, actor.now).await?
            && pair.active()
            && let Some(route) = pair
                .link
                .sends
                .iter()
                .find(|s| s.collection == row.collection)
            && payload(conn, app, &principal(&offer.name, actor.now), route, &row)
                .await?
                .is_some()
        {
            labels.insert(pair.label());
        }
    }
    super::relay::destinations(state, conn, app, actor, settings, &row, &mut labels).await?;
    Ok(labels.into_iter().collect())
}

fn refused() -> ApiError {
    ApiError::app(
        StatusCode::CONFLICT,
        "The linked app could not accept this change.",
    )
}

// Called once on the final, projected write echo, in the source transaction.
// Destination creates use the normal rules, uniqueness checks and quota path.
// No recursive emits, caller credentials, foreign record ids or reply values.
pub(in crate::api::apps) async fn after_write(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    written: &records::Written,
) -> Result<(), ApiError> {
    if app.dm.is_some()
        || app.state != "on"
        || actor.link.is_some()
        || app.definition["links"].as_array().is_none_or(Vec::is_empty)
        || written.records.is_empty()
        || Switches::site(settings).part::<AppLinks>().is_none()
    {
        return Ok(());
    }
    let mut remaining = 500;
    for offer in store::offers(conn, app.id).await? {
        if !offer.approved_here(app) {
            continue;
        }
        let candidates = written
            .records
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let event = if row.version == 1 { "create" } else { "update" };
                contract::emits(&app.definition, &row.collection, &offer.name, event)
                    .then_some(index)
            })
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            continue;
        }
        let Some(pair) = store::pair(state, conn, app, &offer, actor.now).await? else {
            continue;
        };
        if !pair.active() {
            continue;
        }
        let link = principal(&offer.name, actor.now);
        for index in candidates {
            let row = &written.records[index];
            let Some(route) = pair
                .link
                .sends
                .iter()
                .find(|s| s.collection == row.collection)
            else {
                continue;
            };
            let Some(values) = payload(conn, app, &link, route, row).await? else {
                continue;
            };
            if remaining == 0 {
                return Err(refused());
            }
            remaining -= 1;
            screen(settings, &values).map_err(|_| refused())?;
            records::write(
                conn,
                &pair.peer,
                &link,
                records::WriteRequest {
                    writes: vec![records::Write::Create {
                        collection: route.into.clone(),
                        values,
                        cid: None,
                    }],
                },
            )
            .await
            .map_err(|_| refused())?;
            bump(conn, pair.peer.id).await?;
            sqlx::query(
                "INSERT INTO app_link_receipts(app,rec,peer,label) VALUES($1,$2,$3,$4)
                    ON CONFLICT(app,rec,peer) DO UPDATE SET label=excluded.label",
            )
            .bind(app.id)
            .bind(&row.id)
            .bind(pair.peer.id)
            .bind(pair.label())
            .execute(&mut *conn)
            .await?;
            log(conn, app, &link, "link_sent").await?;
        }
    }
    Ok(())
}
