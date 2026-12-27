//! Exact counts for bounded reviews. Never return record data or a partial
//! count as if it covered a whole collection. A dynamic audience cannot be
//! counted before the destination record exists.
use super::{AnyConnection, ApiError, App, AppLinkRoute, delivery, records, store};

pub(super) async fn audience(
    conn: &mut AnyConnection,
    app: &App,
    rule: &str,
    now: i64,
    onboarding: bool,
) -> Result<Option<i64>, ApiError> {
    let binding = match rule.trim() {
        "true" | "me.member" => "everyone",
        "false" => "none",
        "me.owner" => "owner",
        "me.admin" => "admins",
        source => {
            let Some(role) = app.definition["roles"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|role| source == format!("me.role({})", role["name"]))
            else {
                return Ok(None);
            };
            role["bind"].as_str().unwrap_or("none")
        }
    };
    match binding {
        "none" => Ok(Some(0)),
        // Both current owners have already passed the locked place check.
        "owner" => Ok(Some(1)),
        "everyone" | "admins" => {
            store::audience(conn, app, now, onboarding, binding == "admins").await
        }
        _ => Ok(None),
    }
}

async fn describe_routes(
    conn: &mut AnyConnection,
    from: &App,
    to: &App,
    name: &str,
    routes: &mut [AppLinkRoute],
    now: i64,
    onboarding: bool,
) -> Result<bool, ApiError> {
    let link = delivery::principal(name, now);
    let mut complete = true;
    for route in routes {
        route.members = audience(conn, to, &route.readers, now, onboarding).await?;
        route.records = record_count(conn, from, &link, route).await?;
        complete &= route.members.is_some() && route.records.is_some();
    }
    Ok(complete)
}

pub(super) async fn describe(
    conn: &mut AnyConnection,
    app: &App,
    pair: &mut store::Pair,
    now: i64,
    onboarding: bool,
) -> Result<(), ApiError> {
    let link = &mut pair.link;
    let outgoing = describe_routes(
        conn,
        app,
        &pair.peer,
        &link.name,
        &mut link.sends,
        now,
        onboarding,
    )
    .await?;
    let incoming = describe_routes(
        conn,
        &pair.peer,
        app,
        &link.name,
        &mut link.receives,
        now,
        onboarding,
    )
    .await?;
    if !(outgoing && incoming) && link.state != "active" {
        link.state = "unavailable".into();
    }
    Ok(())
}

pub(super) async fn record_count(
    conn: &mut AnyConnection,
    from: &App,
    link: &super::Actor,
    route: &AppLinkRoute,
) -> Result<Option<i64>, ApiError> {
    let page = records::query(
        conn,
        from,
        link,
        records::Query {
            collection: route.collection.clone(),
            limit: Some(200),
            cursor: None,
            q: None,
        },
    )
    .await?;
    if !page.more {
        let mut count = 0;
        for row in page.records {
            if route
                .fields
                .iter()
                .any(|field| row.values.get(field).is_some())
                && delivery::admitted(conn, from, link, &row.id).await?
            {
                count += 1;
            }
        }
        return Ok(Some(count));
    }
    Ok(None)
}
