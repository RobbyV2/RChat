//! An outgoing action transmits trigger metadata. An opaque, server-bound reference lets a
//! receiving webhook echo the original cause without supplying an actor or a chain itself.

use super::{Fact, OUTGOING, Switches, hook_owner, payload, queue_in, sending_on};
use crate::api::{ApiError, Settings, SettingsExt as _};
use crate::automations::chain::Chain;
use crate::automations::exec::{Acted, Run, Skip};
use crate::automations::queue::{self, Cause};
use crate::db::{Db, webhooks as stored};
use axum::http::HeaderMap;
use rchat_automation::model::Id;

pub(crate) async fn enqueue(run: &Run<'_>, hook: i64, key: &str) -> Result<Acted, ApiError> {
    let db = &run.state.db;
    let switches = Switches::site(&Settings::cached(db).await);
    if sending_on(&switches).is_err() {
        return Ok(Acted::Skipped(Skip::Disabled));
    }
    let number = |id: &Id| if let Id::Num(n) = id { Some(*n) } else { None };
    let fact = Fact::Automation {
        server: run.server.into(),
        automation_id: run.acts.id(),
        trigger: run.automation.trigger.name().into(),
        channel_id: run.ev.and_then(|e| e.channel.as_ref()).and_then(number),
        message_id: run.ev.and_then(|e| e.message.as_ref()).and_then(number),
        at: run.ev.map_or(run.at, |e| e.at),
    };
    let owner = stored::enabled_owner(&mut *db.acquire().await?, run.server, hook).await?;
    let Some(user) = hook_owner(db, run.server, owner.as_deref()).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if payload(db, &user, &fact).await?.is_none() {
        return Ok(Acted::Skipped(Skip::Unseen));
    }
    let mut tx = crate::db::begin_write(db).await?;
    crate::db::lock_server(&mut tx, run.server).await?;
    if stored::enabled_owner(&mut tx, run.server, hook).await? != owner {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    if queue::effect(&mut tx, key, run.at).await?.is_none() {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let Some(delivery) = queue_in(run.state, &mut tx, hook, &fact).await? else {
        return Ok(Acted::Skipped(Skip::QueueFull));
    };
    let tag = hex::encode(rand::random::<[u8; 32]>());
    stored::preserve_cause(
        &mut tx,
        delivery,
        &tag,
        &run.chain.cause.text(),
        run.chain.answers.as_deref(),
    )
    .await?;
    tx.commit().await?;
    OUTGOING.wake();
    Ok(Acted::Done)
}

pub(super) async fn returned(
    db: &Db,
    server: &str,
    headers: &HeaderMap,
) -> Result<Chain, ApiError> {
    let Some(raw) = headers.get("x-rchat-cause") else {
        return Ok(Chain::default());
    };
    let invalid = || ApiError::invalid("Unknown webhook cause", "X-RChat-Cause");
    let tag = raw
        .to_str()
        .ok()
        .and_then(|v| v.strip_prefix("v1."))
        .filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(invalid)?;
    let (cause, answers) = stored::returned_cause(db, server, tag)
        .await?
        .ok_or_else(invalid)?;
    let ids = serde_json::from_str(&cause).map_err(|_| invalid())?;
    Ok(Chain {
        cause: Cause::of(ids),
        answers,
    })
}
