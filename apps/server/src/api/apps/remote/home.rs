//! Home side of the signed Apps service. Only the transport authenticates
//! instances. Only admit supplies an installation, actor and locked writer.
//! No operation resolves a remote name to a local user or a place principal.
use super::{admit, enabled, subscribe};
use crate::{
    api::{
        ApiError, Settings, SettingsExt,
        access::not_found,
        apps::{
            Actor, App, AppSignal, NewAppSignal, Tx, actions, bump, links, office, records, rules,
            screen,
        },
        budget::Slots,
    },
    db,
    fed::app_members::{self, Method},
    limits::{bucket::Policy, shared::Rate},
    state::AppState,
};
use rchat_fed::call::Origin;
use serde_json::{Value, json};
use std::{sync::LazyLock, time::Duration};
use tokio::time::timeout;

mod push;
#[cfg(test)]
mod tests;
mod wire;

pub(super) use push::revoked;
pub(in crate::api::apps) use push::{changed, document_changed, signaled};
use wire::{Operation, Request, reply};

fn description(app: &App, actor: &Actor) -> Value {
    // Never serialize App or the definition, even for the owner of the
    // calling instance. Only the member's explicitly delegated roles cross.
    json!({
        "id": app.id,
        "name": app.definition["name"].as_str().unwrap_or_default(),
        "revision": app.revision,
        "roles": actor.roles,
    })
}

// Page cursors and document bases must not travel between sessions of the
// same member. Keep the normal actor and pepper for stable record ids.
fn session_actor(actor: &Actor, instance: &str, session: &str) -> Actor {
    use rchat_crypto::hash::{self, Hash};
    let pepper = hash::hmac(
        Hash::Sha256,
        &actor.pepper,
        &[
            b"rchat-app-remote-session-v1\0",
            instance.as_bytes(),
            b"\0",
            session.as_bytes(),
        ],
    );
    Actor {
        pepper,
        ..actor.clone()
    }
}

pub(crate) async fn call(
    state: &AppState,
    peer: &Origin,
    instance: &str,
    method: Method,
    request: Value,
) -> Result<Value, ApiError> {
    let settings = Settings::cached(&state.db).await;
    if !enabled(&settings) {
        return Err(not_found());
    }
    let request = Request::parse(peer, method, request)?;
    let (mut tx, app, actor) = admit(
        state,
        peer,
        instance,
        &request.member,
        request.app,
        &request.session,
        request.lease.as_deref(),
    )
    .await?;
    if !actor.remote
        || actor.owner
        || actor.manager
        || actor.link.is_some()
        || actor.record.is_some()
        || actor.name != request.member
        || app.id != request.app
        || app.dm.is_some()
        || app.state != "on"
        || actor.pepper.is_empty()
    {
        return Err(not_found());
    }
    match Operation::parse(method, request.input)? {
        Operation::Open => {
            tx.rollback().await?;
            reply(&description(&app, &actor), None)
        }
        Operation::Page(query) => {
            let viewer = session_actor(&actor, instance, &request.session);
            let page = records::query(&mut tx, &app, &viewer, query).await?;
            tx.rollback().await?;
            reply(&page, None)
        }
        Operation::Write(req) => write(state, tx, &app, &actor, &settings, req).await,
        Operation::Run(name, req) => run(state, tx, &app, &actor, &settings, &name, req).await,
        Operation::Signal(input) => {
            let event = signal(&settings, &app, &actor, input)?;
            tx.rollback().await?;
            state
                .app_signals
                .send(&app, event.clone(), &state.clock, state.bus.as_ref())
                .await;
            signaled(state, &app, &event).await;
            reply(&json!({"ok":true}), None)
        }
        Operation::DocState(input) => {
            let proof = session_actor(&actor, instance, &request.session);
            let viewer = office::Viewer {
                app: &app,
                actor: &actor,
                binding: (&proof, 0),
            };
            let doc = viewer
                .state(&mut tx, &input.rec, &input.field, input.since.as_deref())
                .await?;
            tx.rollback().await?;
            reply(&doc, None)
        }
        Operation::DocEdit(rec, key, input) => {
            let proof = session_actor(&actor, instance, &request.session);
            let viewer = office::Viewer {
                app: &app,
                actor: &actor,
                binding: (&proof, 0),
            };
            let (doc, updated) = viewer.edit(&mut tx, &settings, &rec, &key, input).await?;
            let answer = reply(&doc, None)?;
            if let Some(id) = updated {
                bump(&mut tx, app.id).await?;
                tx.commit().await?;
                document_changed(state, &app, &id, &key).await;
            } else {
                tx.rollback().await?;
            }
            Ok(answer)
        }
        Operation::Subscribe(after) => {
            let lease = subscribe(
                &mut tx,
                peer,
                instance,
                &actor,
                &app,
                &request.session,
                request.lease.as_deref(),
            )
            .await?;
            let events = state.app_signals.visible(&app, &actor, after.as_deref());
            let answer = reply(&json!({"signals":events}), Some(lease))?;
            tx.commit().await?;
            Ok(answer)
        }
    }
}

fn signal(
    settings: &Settings,
    app: &App,
    actor: &Actor,
    input: NewAppSignal,
) -> Result<AppSignal, ApiError> {
    let values = rules::signal(&app.definition, &input.name, actor, &input.values)?;
    screen(settings, &values)?;
    if values.to_string().len() > 1024 {
        return Err(ApiError::invalid("Signal exceeds 1 KiB.", "values"));
    }
    let nonce = rchat_crypto::random::array::<16>().map_err(ApiError::internal)?;
    Ok(AppSignal {
        id: hex::encode(nonce),
        name: input.name,
        from: actor.name.clone(),
        values,
    })
}

async fn write(
    state: &AppState,
    mut tx: Tx,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    req: records::WriteRequest,
) -> Result<Value, ApiError> {
    for op in &req.writes {
        if let records::Write::Create { values, .. } | records::Write::Update { values, .. } = op {
            screen(settings, values)?;
        }
    }
    let written = records::write(&mut tx, app, actor, req).await?;
    actions::after_write(&mut tx, app, actor, settings, &written).await?;
    links::after_write(state, &mut tx, app, actor, settings, &written).await?;
    let answer = reply(&written, None)?;
    let ids: Vec<_> = written.records.into_iter().map(|row| row.id).collect();
    bump(&mut tx, app.id).await?;
    tx.commit().await?;
    changed(state, app, &ids).await;
    Ok(answer)
}

static RUNS: LazyLock<Rate> = LazyLock::new(|| Rate::new("remote-app-actions", 100_000));
static RUNNING: LazyLock<Slots> = LazyLock::new(Slots::default);

// Same invocation limits and rollback semantics as the local action route.
// The request selects an installed action; it can never supply module bytes.
async fn run(
    state: &AppState,
    mut tx: Tx,
    app: &App,
    actor: &Actor,
    settings: &Settings,
    name: &str,
    req: actions::AppActionRequest,
) -> Result<Value, ApiError> {
    let app_key = format!("{}:{}", db::pool_key(&state.db), app.id);
    let _slot = RUNNING
        .enter(format!("{app_key}:{}", actor.name), 1)
        .ok_or_else(|| ApiError::rate("One action at a time.", Some(1)))?;
    let policy = Policy::Window {
        limit: 120,
        window: Duration::from_secs(60),
    };
    RUNS.take(state, &actor.name, policy, 1.0)
        .await
        .map_err(|wait| ApiError::rate("Too many app actions.", Some(wait.as_secs().max(1))))?;
    let _app_slot = RUNNING
        .enter(app_key, 4)
        .ok_or_else(|| ApiError::unavailable("This app is busy.", Some(1)))?;
    let result = timeout(
        Duration::from_secs(3),
        actions::invoke(&mut tx, app, actor, settings, name, req),
    )
    .await
    .map_err(|_| ApiError::unavailable("The app action took too long.", None))??;
    let answer = reply(&result, None)?;
    if result.confirmed && result.writes != 0 {
        bump(&mut tx, app.id).await?;
        tx.commit().await?;
        changed(state, app, &result.changed).await;
    } else {
        tx.rollback().await?;
    }
    Ok(answer)
}
