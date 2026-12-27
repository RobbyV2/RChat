//! A push says only to refresh. Do not even advance a session's sequence
//! for activity it cannot see. Resolve visibility after the source commit
//! and release all database locks before sending a signed call.
use super::super::{PushTarget, enabled, next_push, push_targets};
use super::{
    Actor, ApiError, App, AppSignal, AppState, Method, Origin, Settings, SettingsExt, Value, admit,
    app_members, records,
};
use crate::db;
use futures_util::{StreamExt, stream};
use serde_json::json;
use sqlx::AnyConnection;
use tokio::sync::Semaphore;
use tokio::time::{Duration, timeout};

static JOBS: Semaphore = Semaphore::const_new(4);
const LIMIT: Duration = Duration::from_secs(10);

pub(super) enum Notice {
    Records(Vec<String>),
    Document { record: String, field: String },
    Signal(String),
}

// In tests capture the local change without starting a network task.
#[cfg(test)]
tokio::task_local! {
    pub(super) static CAPTURE: std::sync::mpsc::Sender<Notice>;
}

pub(in crate::api::apps) async fn changed(state: &AppState, app: &App, ids: &[String]) {
    if !ids.is_empty() {
        schedule(state, app, || Notice::Records(ids.to_vec()));
    }
}

pub(in crate::api::apps) async fn document_changed(
    state: &AppState,
    app: &App,
    record: &str,
    field: &str,
) {
    schedule(state, app, || Notice::Document {
        record: record.to_owned(),
        field: field.to_owned(),
    });
}

pub(in crate::api::apps) async fn signaled(state: &AppState, app: &App, signal: &AppSignal) {
    schedule(state, app, || Notice::Signal(signal.id.clone()));
}

fn schedule(state: &AppState, app: &App, notice: impl FnOnce() -> Notice) {
    if app.dm.is_some() || app.state != "on" {
        return;
    }
    #[cfg(test)]
    if let Ok(outbox) = CAPTURE.try_with(Clone::clone) {
        let _ = outbox.send(notice());
        return;
    }
    // Hints are best-effort, unlike Revoked. No unbounded queue and no
    // dependence of the response latency on the number of remote members.
    let Ok(permit) = JOBS.try_acquire() else {
        return;
    };
    let (state, id, revision, notice) = (state.clone(), app.id, app.revision, notice());
    tokio::spawn(async move {
        let _permit = permit;
        let _ = timeout(LIMIT, dispatch(&state, id, revision, &notice)).await;
    });
}

async fn dispatch(
    state: &AppState,
    id: i64,
    revision: i64,
    notice: &Notice,
) -> Result<(), ApiError> {
    if !enabled(&Settings::cached(&state.db).await) {
        return Ok(());
    }
    let pepper = db::pepper(&state.db).await?;
    let mut tx = db::writer(&state.db).begin().await?;
    let targets = push_targets(&mut tx, id, revision, state.clock.unix_ms(), &pepper).await?;
    tx.rollback().await?;
    // A disconnected peer must not hold the entire fan-out behind it.
    let mut pending = stream::iter(targets)
        .map(|target| {
            timeout(
                Duration::from_secs(3),
                notify(state, revision, notice, target),
            )
        })
        .buffer_unordered(4);
    while pending.next().await.is_some() {}
    Ok(())
}

async fn visible(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    notice: &Notice,
) -> Result<bool, ApiError> {
    match notice {
        Notice::Signal(id) => Ok(state
            .app_signals
            .visible(app, actor, None)
            .iter()
            .any(|event| event.id == *id)),
        Notice::Document { record, field } => Ok(records::read(conn, app, actor, record)
            .await?
            .values
            .get(field)
            .is_some()),
        Notice::Records(ids) => {
            for id in ids {
                match records::read(conn, app, actor, id).await {
                    Ok(_) => return Ok(true),
                    Err(e) if e.status() == axum::http::StatusCode::NOT_FOUND => continue,
                    Err(e) => return Err(e),
                }
            }
            Ok(false)
        }
    }
}

async fn notify(
    state: &AppState,
    revision: i64,
    notice: &Notice,
    target: PushTarget,
) -> Result<(), ApiError> {
    let Some(request) = prepare(state, revision, notice, &target).await? else {
        return Ok(());
    };
    ack(app_members::send(state, &target.peer, &target.instance, Method::Push, request).await?)
}

pub(super) async fn prepare(
    state: &AppState,
    revision: i64,
    notice: &Notice,
    target: &PushTarget,
) -> Result<Option<Value>, ApiError> {
    let (mut tx, app, actor) = admit(
        state,
        &target.peer,
        &target.instance,
        &target.member,
        target.app,
        &target.session,
        Some(&target.lease),
    )
    .await?;
    if app.revision != revision || !visible(state, &mut tx, &app, &actor, notice).await? {
        tx.rollback().await?;
        return Ok(None);
    }
    let seq = next_push(&mut tx, target).await?;
    tx.commit().await?;
    if seq <= 0 {
        return Ok(None);
    }
    let request = json!({
        "member":target.member, "app":target.app, "session":target.session, "lease":target.lease,
        "seq":seq, "data":{"reload":true}
    });
    Ok(Some(request))
}

pub(in crate::api::apps::remote) async fn revoked(
    state: &AppState,
    peer: &Origin,
    instance: &str,
    member: &str,
    app: i64,
    session: &str,
) -> Result<(), ApiError> {
    let request = json!({"member":member,"app":app,"session":session});
    ack(app_members::send(state, peer, instance, Method::Revoked, request).await?)
}

fn ack(reply: Value) -> Result<(), ApiError> {
    if reply != json!({"ok":true}) {
        return Err(ApiError::unavailable(
            "No acknowledgement from the other instance.",
            None,
        ));
    }
    Ok(())
}
