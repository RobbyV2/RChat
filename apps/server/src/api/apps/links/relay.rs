//! A sender stores only a record reference and the mask seen at emit time.
//! Probe, permit, data and receipt are independent signed calls. The transport
//! acknowledgement never grants permission and cannot complete a transfer.
use super::{
    Actor, AnyConnection, ApiError, App, AppLink, AppLinkRoute, AppState, Row, Settings,
    StatusCode, Value, access, contract, delivery, log, not_found, records, remote,
};
use crate::{
    api::{
        SettingsExt as _,
        apps::{bump, screen},
    },
    db,
    fed::apps::{self as transport, Step},
};
use rchat_fed::call::Origin;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const LEASE: i64 = 90;
const RETRY: i64 = 30;
const LIFETIME: i64 = 3600;
const MAX_QUEUE: i64 = 500;
const BODY: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Probe,
    Permit,
    Data,
    Receipt,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    phase: Phase,
    from: i64,
    to: i64,
    name: String,
    generation: i64,
    revision: i64,
    other_generation: i64,
    other_revision: i64,
    ticket: String,
    collection: String,
    until: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    values: Option<Value>,
}

impl Frame {
    fn new(
        app: &App,
        link: &AppLink,
        phase: Phase,
        ticket: &str,
        collection: &str,
        until: i64,
    ) -> Self {
        Self {
            phase,
            from: app.id,
            to: link.peer,
            name: link.name.clone(),
            generation: link.id,
            revision: app.revision,
            other_generation: link.generation,
            other_revision: link.peer_revision,
            ticket: ticket.to_owned(),
            collection: collection.to_owned(),
            until,
            values: None,
        }
    }

    fn matches(&self, app: &App, link: &AppLink) -> bool {
        self.to == app.id
            && self.from == link.peer
            && self.name == link.name
            && self.generation == link.generation
            && self.other_generation == link.id
            && self.revision == link.peer_revision
            && self.other_revision == app.revision
            && link.state == "remote_consented"
    }

    fn valid(&self, now: i64) -> bool {
        self.ticket.len() == 32
            && self
                .ticket
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && self.from > 0
            && self.to > 0
            && contract::identifier(&self.name)
            && contract::identifier(&self.collection)
            && match self.phase {
                Phase::Probe | Phase::Receipt => self.until == 0 && self.values.is_none(),
                Phase::Permit => {
                    self.until > now && self.until <= now + LEASE && self.values.is_none()
                }
                Phase::Data => {
                    self.until > now
                        && self.until <= now + LEASE
                        && self
                            .values
                            .as_ref()
                            .and_then(Value::as_object)
                            .is_some_and(|v| (1..=32).contains(&v.len()))
                }
            }
    }

    fn encode(&self) -> Result<Vec<u8>, ApiError> {
        let bytes = serde_json::to_vec(self).map_err(ApiError::internal)?;
        if bytes.len() > BODY {
            return Err(ApiError::app(
                StatusCode::PAYLOAD_TOO_LARGE,
                "This change is too large to send to a linked app.",
            ));
        }
        Ok(bytes)
    }
}

fn label(link: &AppLink) -> String {
    format!(
        "{} on {} ({})",
        link.title,
        link.server,
        link.origin.as_deref().unwrap_or_default()
    )
}

fn mask(route: &AppLinkRoute, values: &Value) -> i64 {
    route.fields.iter().enumerate().fold(0, |bits, (i, key)| {
        if values.get(key).is_some() {
            bits | (1_i64 << i)
        } else {
            bits
        }
    })
}

async fn live(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    item: &remote::Offer,
    settings: &Settings,
) -> Result<Option<AppLink>, ApiError> {
    if !transport::available(state, settings)
        || !item.consented()
        || !item
            .current(conn, app, settings, state.clock.unix_ms())
            .await?
    {
        return Ok(None);
    }
    let link = item.review(app, true);
    if link.state != "remote_consented" {
        return Ok(None);
    }
    let origin = transport::origin(state, link.origin.as_deref().ok_or_else(not_found)?)?;
    if !transport::identity(conn, &origin)
        .await
        .is_ok_and(|id| id == item.instance)
    {
        return Ok(None);
    }
    Ok(Some(link))
}

pub(super) async fn destinations(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    row: &records::AppRecord,
    labels: &mut BTreeSet<String>,
) -> Result<(), ApiError> {
    if !transport::available(state, settings) {
        return Ok(());
    }
    for item in remote::offers(conn, app.id).await? {
        if let Some(link) = live(state, conn, app, &item, settings).await?
            && let Some(route) = link.sends.iter().find(|s| s.collection == row.collection)
            && delivery::payload(
                conn,
                app,
                &delivery::principal(&link.name, actor.now),
                route,
                row,
            )
            .await?
            .is_some()
        {
            labels.insert(label(&link));
        }
    }
    Ok(())
}

pub(in crate::api::apps) async fn enqueue(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    written: &records::Written,
    uid: i64,
) -> Result<(), ApiError> {
    if app.dm.is_some()
        || app.state != "on"
        || actor.link.is_some()
        || uid <= 0
        || written.records.is_empty()
        || app.definition["links"].as_array().is_none_or(Vec::is_empty)
        || !transport::available(state, settings)
    {
        return Ok(());
    }
    let now = state.clock.unix();
    for item in remote::offers(conn, app.id).await? {
        let Some(link) = live(state, conn, app, &item, settings).await? else {
            continue;
        };
        let principal = delivery::principal(&link.name, actor.now);
        let mut left = MAX_QUEUE
            - sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM app_link_outbox WHERE offer=$1 AND expires_at>$2",
            )
            .bind(link.id)
            .bind(now)
            .fetch_one(&mut *conn)
            .await?;
        for row in &written.records {
            let event = if row.version == 1 { "create" } else { "update" };
            if !contract::emits(&app.definition, &row.collection, &link.name, event) {
                continue;
            }
            let Some(route) = link.sends.iter().find(|s| s.collection == row.collection) else {
                continue;
            };
            let Some(values) = delivery::payload(conn, app, &principal, route, row).await? else {
                continue;
            };
            if left <= 0 {
                return Err(ApiError::app(
                    StatusCode::CONFLICT,
                    "This app link is busy. Retry later.",
                ));
            }
            let ticket =
                hex::encode(rchat_crypto::random::array::<16>().map_err(ApiError::internal)?);
            let bits = mask(route, &values);
            let mut check = Frame::new(app, &link, Phase::Data, &ticket, &row.collection, i64::MAX);
            check.values = Some(values);
            check.encode()?;
            sqlx::query("INSERT INTO app_link_outbox(ticket,offer,app,rec,version,uid,collection,field_mask,
                revision,peer_offer,peer_revision,next_at,expires_at)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) ON CONFLICT(offer,rec,version) DO NOTHING")
                .bind(ticket).bind(link.id).bind(app.id).bind(&row.id).bind(row.version).bind(uid)
                .bind(&row.collection).bind(bits).bind(app.revision).bind(link.generation)
                .bind(link.peer_revision).bind(now).bind(now+LIFETIME).execute(&mut *conn).await?;
            left -= 1;
        }
    }
    Ok(())
}

pub(super) async fn receive(state: &AppState, peer: &Origin, bytes: &[u8]) -> Result<(), ApiError> {
    let settings = Settings::cached(&state.db).await;
    if !transport::available(state, &settings) || bytes.len() > BODY {
        return Err(not_found());
    }
    let msg: Frame = serde_json::from_slice(bytes).map_err(|_| not_found())?;
    if !msg.valid(state.clock.unix()) {
        return Err(not_found());
    }
    let (mut tx, app, item) = remote::locked(state, peer, msg.to, msg.from, &msg.name).await?;
    let link = live(state, &mut tx, &app, &item, &settings)
        .await?
        .ok_or_else(not_found)?;
    let now = state.clock.unix();
    if !msg.matches(&app, &link) || !msg.valid(now) {
        return Err(not_found());
    }
    match msg.phase {
        Phase::Probe | Phase::Data => {
            let route = link
                .receives
                .iter()
                .find(|r| r.collection == msg.collection)
                .ok_or_else(not_found)?;
            incoming(&mut tx, &app, &link, route, &settings, &msg, now).await?;
        }
        Phase::Permit | Phase::Receipt => {
            if !link.sends.iter().any(|r| r.collection == msg.collection) {
                return Err(not_found());
            }
            // No record values travel with a permit or receipt. Both bind
            // the same opaque ticket and the exact reviewed offer pair.
            let sql = if msg.phase == Phase::Permit {
                "UPDATE app_link_outbox SET permit_until=$1,next_at=$2 WHERE ticket=$3 AND app=$4
                 AND offer=$5 AND collection=$6 AND peer_offer=$7 AND revision=$8 AND peer_revision=$9
                 AND permit_until<$1 AND expires_at>$2"
            } else {
                "DELETE FROM app_link_outbox WHERE permit_until>0 AND $1=0 AND expires_at>$2
                 AND ticket=$3 AND app=$4 AND offer=$5 AND collection=$6 AND peer_offer=$7
                 AND revision=$8 AND peer_revision=$9"
            };
            sqlx::query(sql)
                .bind(msg.until)
                .bind(now)
                .bind(&msg.ticket)
                .bind(app.id)
                .bind(link.id)
                .bind(&msg.collection)
                .bind(link.generation)
                .bind(app.revision)
                .bind(link.peer_revision)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn incoming(
    conn: &mut AnyConnection,
    app: &App,
    link: &AppLink,
    route: &AppLinkRoute,
    settings: &Settings,
    msg: &Frame,
    now: i64,
) -> Result<(), ApiError> {
    if msg.phase == Phase::Probe {
        // A replay of a delivered ticket schedules only another receipt.
        sqlx::query("INSERT INTO app_link_inbox(offer,ticket,collection,next_at)
            SELECT $1,$2,$3,$4 WHERE (SELECT COUNT(*) FROM app_link_inbox WHERE offer=$1 AND delivered=0)<$5
            ON CONFLICT(offer,ticket) DO UPDATE SET next_at=excluded.next_at
            WHERE app_link_inbox.collection=excluded.collection")
            .bind(link.id).bind(&msg.ticket).bind(&msg.collection).bind(now).bind(MAX_QUEUE)
            .execute(conn).await?;
        return Ok(());
    }
    let values = msg.values.as_ref().ok_or_else(not_found)?;
    if values
        .as_object()
        .is_none_or(|v| v.is_empty() || v.keys().any(|k| !route.fields.contains(k)))
    {
        return Err(not_found());
    }
    // The permit was written under this same server lock. Consume it and
    // create the destination record in a single transaction. The delivered
    // row survives retries and deletion of the created record.
    let result = sqlx::query(
        "UPDATE app_link_inbox SET delivered=1,next_at=$1 WHERE offer=$2
        AND ticket=$3 AND collection=$4 AND delivered=0 AND permit_until=$5 AND permit_until>$1",
    )
    .bind(now)
    .bind(link.id)
    .bind(&msg.ticket)
    .bind(&msg.collection)
    .bind(msg.until)
    .execute(&mut *conn)
    .await?;
    if result.rows_affected() == 0 {
        sqlx::query("UPDATE app_link_inbox SET next_at=$1 WHERE offer=$2 AND ticket=$3 AND collection=$4 AND delivered=1")
            .bind(now).bind(link.id).bind(&msg.ticket).bind(&msg.collection).execute(conn).await?;
        return Ok(());
    }
    let principal = delivery::principal(&link.name, now.saturating_mul(1000));
    screen(settings, values).map_err(|_| not_found())?;
    records::write(
        conn,
        app,
        &principal,
        records::WriteRequest {
            writes: vec![records::Write::Create {
                collection: route.into.clone(),
                values: values.clone(),
                cid: None,
            }],
        },
    )
    .await
    .map_err(|_| not_found())?;
    bump(conn, app.id).await?;
    log(conn, app, &principal, "link_received").await?;
    Ok(())
}

struct Call {
    peer: Origin,
    instance: String,
    bytes: Vec<u8>,
}

async fn outgoing(state: &AppState, ticket: &str) -> Result<Call, ApiError> {
    let (app_id,uid,username):(i64,i64,String)=sqlx::query_as(
        "SELECT q.app,q.uid,u.username FROM app_link_outbox q JOIN users u ON u.uid=q.uid WHERE q.ticket=$1")
        .bind(ticket).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    let user = db::get_user(&state.db, &username)
        .await?
        .filter(|u| u.uid == uid)
        .ok_or_else(not_found)?;
    // Re-enter the original app gate, including current membership, roles,
    // account status, grants, placement and the current installation.
    let (mut tx, app, actor, settings) = access(state, &user, app_id).await?;
    let now = state.clock.unix();
    let row=sqlx::query("SELECT offer,rec,version,collection,field_mask,revision,peer_offer,peer_revision,permit_until
        FROM app_link_outbox WHERE ticket=$1 AND app=$2 AND uid=$3 AND expires_at>$4")
        .bind(ticket).bind(app.id).bind(user.uid).bind(now)
        .fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    let offer: i64 = row.try_get("offer")?;
    let item = remote::offers(&mut tx, app.id)
        .await?
        .into_iter()
        .find(|o| o.id == offer)
        .ok_or_else(not_found)?;
    let link = live(state, &mut tx, &app, &item, &settings)
        .await?
        .ok_or_else(not_found)?;
    if row.try_get::<i64, _>("revision")? != app.revision
        || row.try_get::<i64, _>("peer_offer")? != link.generation
        || row.try_get::<i64, _>("peer_revision")? != link.peer_revision
    {
        return Err(not_found());
    }
    let peer = transport::origin(state, link.origin.as_deref().ok_or_else(not_found)?)?;
    let caller = records::read(&mut tx, &app, &actor, &row.try_get::<String, _>("rec")?).await?;
    if row.try_get::<i64, _>("version")? != caller.version
        || row.try_get::<String, _>("collection")? != caller.collection
    {
        return Err(not_found());
    }
    let route = link
        .sends
        .iter()
        .find(|r| r.collection == caller.collection)
        .ok_or_else(not_found)?;
    let principal = delivery::principal(&link.name, actor.now);
    let mut values = delivery::payload(&mut tx, &app, &principal, route, &caller)
        .await?
        .ok_or_else(not_found)?;
    let bits: i64 = row.try_get("field_mask")?;
    // A role gained since enqueue must never add fields to an old emit.
    for (i, key) in route.fields.iter().enumerate() {
        if bits & (1_i64 << i) == 0 {
            values.as_object_mut().ok_or_else(not_found)?.remove(key);
        }
    }
    if mask(route, &values) == 0 {
        return Err(not_found());
    }
    let until: i64 = row.try_get("permit_until")?;
    let frame = if until > state.clock.unix() + 15 && until <= now + LEASE {
        screen(&settings, &values)?;
        let mut data = Frame::new(&app, &link, Phase::Data, ticket, &caller.collection, until);
        data.values = Some(values);
        // Log the release attempt, even if the recipient's receipt is lost.
        log(&mut tx, &app, &principal, "link_remote_send").await?;
        sqlx::query(
            "INSERT INTO app_remote_receipts(app,rec,origin,peer,label) VALUES($1,$2,$3,$4,$5)
             ON CONFLICT(app,rec,origin,peer) DO UPDATE SET label=excluded.label",
        )
        .bind(app.id)
        .bind(&caller.id)
        .bind(peer.as_str())
        .bind(link.peer)
        .bind(label(&link))
        .execute(&mut *tx)
        .await?;
        data
    } else {
        Frame::new(&app, &link, Phase::Probe, ticket, &caller.collection, 0)
    };
    let bytes = frame.encode()?;
    tx.commit().await?;
    Ok(Call {
        peer,
        instance: item.instance,
        bytes,
    })
}

async fn response(state: &AppState, offer: i64, ticket: &str) -> Result<Call, ApiError> {
    let (origin, app_id, other, name): (String, i64, i64, String) = sqlx::query_as(
        "SELECT origin,app,peer,name FROM app_remote_offers WHERE id=$1 AND closed=0",
    )
    .bind(offer)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let peer = transport::origin(state, &origin)?;
    let settings = Settings::cached(&state.db).await;
    let (mut tx, app, item) = remote::locked(state, &peer, app_id, other, &name).await?;
    if item.id != offer {
        return Err(not_found());
    }
    let link = live(state, &mut tx, &app, &item, &settings)
        .await?
        .ok_or_else(not_found)?;
    let now = state.clock.unix();
    let (collection, delivered, until): (String, i64, i64) = sqlx::query_as(
        "SELECT collection,delivered,permit_until FROM app_link_inbox WHERE offer=$1 AND ticket=$2",
    )
    .bind(offer)
    .bind(ticket)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if !link.receives.iter().any(|r| r.collection == collection) {
        return Err(not_found());
    }
    let frame = if delivered != 0 {
        Frame::new(&app, &link, Phase::Receipt, ticket, &collection, 0)
    } else {
        let until = if until > now + 15 { until } else { now + LEASE };
        sqlx::query("UPDATE app_link_inbox SET permit_until=$1 WHERE offer=$2 AND ticket=$3 AND delivered=0")
            .bind(until).bind(offer).bind(ticket).execute(&mut *tx).await?;
        Frame::new(&app, &link, Phase::Permit, ticket, &collection, until)
    };
    let bytes = frame.encode()?;
    tx.commit().await?;
    Ok(Call {
        peer,
        instance: item.instance,
        bytes,
    })
}

// Workers atomically claim a small batch. A failed response is requested
// again by the next signed probe/data retry. A lost receipt cannot duplicate
// the create. No database lock is held during a network operation.
pub(crate) async fn dispatch(state: &AppState) -> Result<(), ApiError> {
    let settings = Settings::cached(&state.db).await;
    if !transport::available(state, &settings) {
        return Ok(());
    }
    let now = state.clock.unix();
    sqlx::query(
        "DELETE FROM app_link_outbox WHERE ticket IN
        (SELECT ticket FROM app_link_outbox WHERE expires_at<=$1 ORDER BY expires_at LIMIT 128)",
    )
    .bind(now)
    .execute(&state.db)
    .await?;
    // An abandoned probe must not reserve a queue slot forever. Delivered
    // tickets remain deduplicated until the generation is retired.
    sqlx::query("DELETE FROM app_link_inbox WHERE (offer,ticket) IN
        (SELECT offer,ticket FROM app_link_inbox WHERE delivered=0 AND next_at=0 AND permit_until>0 AND permit_until<=$1 LIMIT 128)
        AND delivered=0 AND next_at=0 AND permit_until<=$1")
        .bind(now).execute(&state.db).await?;
    let jobs:Vec<(String,i64,i64)>=sqlx::query_as(
        "SELECT ticket,offer,next_at FROM app_link_inbox WHERE next_at>0 AND next_at<=$1
         UNION ALL SELECT ticket,CAST(0 AS BIGINT),next_at FROM app_link_outbox WHERE next_at<=$1 AND expires_at>$1
         ORDER BY next_at LIMIT 8")
        .bind(now).fetch_all(&state.db).await?;
    for (ticket, offer, due) in jobs {
        let request = if offer == 0 {
            if sqlx::query("UPDATE app_link_outbox SET next_at=$1 WHERE ticket=$2 AND next_at=$3")
                .bind(now + RETRY)
                .bind(&ticket)
                .bind(due)
                .execute(&state.db)
                .await?
                .rows_affected()
                == 0
            {
                continue;
            }
            outgoing(state, &ticket).await
        } else {
            if sqlx::query(
                "UPDATE app_link_inbox SET next_at=0 WHERE offer=$1 AND ticket=$2 AND next_at=$3",
            )
            .bind(offer)
            .bind(&ticket)
            .bind(due)
            .execute(&state.db)
            .await?
            .rows_affected()
                == 0
            {
                continue;
            }
            response(state, offer, &ticket).await
        };
        match request {
            Ok(call) => {
                let _ = transport::send(state, &call.peer, &call.instance, Step::Send, call.bytes)
                    .await;
            }
            Err(error) if offer == 0 && error.status() == StatusCode::NOT_FOUND => {
                sqlx::query("DELETE FROM app_link_outbox WHERE ticket=$1")
                    .bind(&ticket)
                    .execute(&state.db)
                    .await?;
            }
            Err(error) if offer != 0 && error.status() == StatusCode::NOT_FOUND => {
                sqlx::query("DELETE FROM app_link_inbox WHERE offer=$1 AND ticket=$2 AND delivered=0 AND permit_until=0 AND next_at=0")
                    .bind(offer).bind(&ticket).execute(&state.db).await?;
            }
            Err(error) if error.status().is_server_error() => return Err(error),
            Err(_) => (),
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
