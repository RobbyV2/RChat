use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use rchat_server_api::SettingScope;
use rchat_server_plugin_host::live;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Disclosure, Entry, Runtime};
use crate::api::access::not_found;
use crate::api::admin::SiteAdmin;
use crate::api::controls::{ConfigRecords, Control};
use crate::api::{ApiError, Authed, instance_audit};
use crate::db::{Db, User, instance};
use crate::state::AppState;

/// The private view of one compiled plugin on this copy.
#[derive(Serialize, utoipa::ToSchema)]
#[schema(as = ServerPluginStatus)]
pub struct Status {
    /// Public plugin identity.
    #[serde(flatten)]
    pub plugin: Disclosure,
    /// Operator-facing description.
    pub description: &'static str,
    /// Build source known to the operator.
    pub source: &'static str,
    /// Current state: on, off or off_failures.
    pub state: &'static str,
    /// The operator's switch, independent of automatic suspension.
    pub on: bool,
    /// Whether the config controls this switch.
    pub pinned: bool,
    /// Whether a handler failure refuses the affected request.
    pub fails_closed: bool,
    /// Current handler failure count.
    pub strikes: usize,
    /// Number of responses that missed their deadline.
    pub late: usize,
    /// Whether the operator needs to check the handler.
    pub alerting: bool,
    /// Number of replacement worker pools.
    pub rebuilds: usize,
    /// Number of workers that did not stop on request.
    pub leaked: usize,
    /// Number of queued events that could not be delivered.
    pub dropped_events: u64,
    /// Whether a restart is required to apply changes.
    pub restart_needed: bool,
}

/// Set the operator switch for an installed plugin.
#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = ServerPluginSwitch)]
#[serde(deny_unknown_fields)]
pub struct Switch {
    /// Enable the plugin or suspend it until explicitly enabled.
    pub on: bool,
}

impl Runtime {
    fn status(&self, entry: &Entry, pinned: bool) -> Status {
        let id = entry.build.id;
        Status {
            plugin: entry.disclosure(),
            description: entry.about.description,
            source: entry.build.source,
            state: match self.live.state(id) {
                live::State::On => "on",
                live::State::Off => "off",
                live::State::OffFailures => "off_failures",
            },
            on: self.live.public_on(id),
            pinned,
            fails_closed: self.live.fails_closed(id),
            strikes: self.live.strikes(id),
            late: self.live.lates(id),
            alerting: self.live.alerting(id),
            rebuilds: self.live.rebuilds(id),
            leaked: self.live.leaked(id),
            dropped_events: self.live.dropped_events(id),
            restart_needed: self.live.restart_needed(),
        }
    }

    pub(super) async fn refresh(&self, db: &Db) -> anyhow::Result<()> {
        let _guard = self.changes.lock().await;
        let keys: Vec<_> = self
            .entries
            .iter()
            .flat_map(|e| [e.key(), e.options_key()])
            .collect();
        let values = instance::settings_among(db, &keys).await?;
        // Validate the entire update before publishing anything. A malformed
        // row must not partly apply another operator's policy.
        let options = super::options::Options::parse(self.entries, &values)?;
        let mut changes = Vec::new();
        for entry in self.entries {
            let id = entry.build.id;
            let on = match values.get(entry.key()).map(String::as_str) {
                Some("0") => false,
                Some("1") | None => true,
                Some(_) => anyhow::bail!("Invalid switch for server plugin {id}"),
            };
            // Auto-off is deliberately separate from the operator switch.
            // A refresh must never reset strikes or re-enable a failed plugin.
            if self.live.public_on(id) != on {
                changes.push((id, on));
            }
        }
        // Suspend first so a disabled handler cannot read a new option.
        for &(id, on) in &changes {
            if !on {
                self.live.set_on(id, false);
            }
        }
        let updates = {
            let mut current = self.host.options.write().expect("plugin options");
            if *current == options {
                Vec::new()
            } else {
                let updates = current.changes(&options, self.host.seal);
                *current = options;
                self.live.bump();
                updates
            }
        };
        for (id, on) in changes {
            if on {
                self.live.set_on(id, true);
                self.live.setting_changed(id, "on", SettingScope::Site);
            }
        }
        for (id, key, scope) in updates {
            self.live.setting_changed(id, &key, scope);
        }
        Ok(())
    }

    /// Other copies, file reloads and changes made from the console are read
    /// from the same settings rows. A read failure preserves the last state.
    pub(crate) async fn supervise(self: Arc<Self>, db: Db) {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if let Err(error) = self.refresh(&db).await {
                tracing::warn!("Could not refresh plugin switches: {error}");
            }
            for line in self.live.take_audit() {
                let mut words = line.split_ascii_whitespace();
                let Some(action) = words.next() else { continue };
                let id = words
                    .next()
                    .filter(|id| self.entries.iter().any(|e| e.build.id == *id));
                let result = async {
                    let mut conn = db.acquire().await?;
                    instance_audit::record_system(
                        &mut conn,
                        action,
                        id,
                        json!({"message": line}),
                        crate::db::now(),
                    )
                    .await
                }
                .await;
                if let Err(error) = result {
                    tracing::warn!("Could not record {line}: {error}");
                }
            }
        }
    }
}

fn admin(user: User) -> Result<SiteAdmin, ApiError> {
    if user.principal.grant().is_some() {
        return Err(not_found());
    }
    SiteAdmin::of(user)
}

/// List compiled server plugins and the health of their handlers.
///
/// Returns the settings and failure counters on this server copy to site administrators.
#[utoipa::path(get, path = "/api/v1/admin/plugins", tag = "Admin", operation_id = "admin_plugins",
    responses((status = 200, description = "Plugins in registration order", body = Vec<Status>),
        (status = 401, description = "Sign in required", body = crate::api::ApiErrorBody),
        (status = 404, description = "The caller is not a site administrator", body = crate::api::ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn admin_list(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<Vec<Status>>, ApiError> {
    admin(user)?;
    let Some(runtime) = &state.server_plugins else {
        return Ok(Json(Vec::new()));
    };
    let records = ConfigRecords::load(&state.db).await?;
    Ok(Json(
        runtime
            .entries
            .iter()
            .map(|entry| {
                let c = Control::of(&entry.setting);
                let pinned = records.pins(&c) || records.file(&c);
                runtime.status(entry, pinned)
            })
            .collect(),
    ))
}

/// Change one compiled plugin's switch.
///
/// Turning on again clears a suspension. A setting pinned by the operator stays read-only.
#[utoipa::path(put, path = "/api/v1/admin/plugins/{id}", tag = "Admin", operation_id = "admin_plugins_switch",
    params(("id" = String, Path, description = "Compiled plugin id")), request_body = Switch,
    responses((status = 200, description = "Current plugin status", body = Status),
        (status = 400, description = "The switch is set by the server configuration", body = crate::api::ApiErrorBody),
        (status = 401, description = "Sign in required", body = crate::api::ApiErrorBody),
        (status = 404, description = "Unknown plugin or caller is not a site administrator", body = crate::api::ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn admin_switch(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Authed(user): Authed,
    Json(Switch { on }): Json<Switch>,
) -> Result<Json<Status>, ApiError> {
    let actor = admin(user)?;
    let runtime = state.server_plugins.as_ref().ok_or_else(not_found)?;
    let entry = runtime
        .entries
        .iter()
        .find(|entry| entry.build.id == id)
        .ok_or_else(not_found)?;
    let control = Control::of(&entry.setting);
    let _guard = runtime.changes.lock().await;
    let mut tx = crate::db::begin_write(&state.db).await?;
    crate::api::two_factor::requirements::hold_site_admins(&mut tx).await?;
    let records = ConfigRecords::load_on(&mut tx).await?;
    let pinned = records.pins(&control) || records.file(&control);
    let from = instance::setting(&mut *tx, control.key).await?;
    let to = if on { "1" } else { "0" };
    let restart = on
        && (runtime.live.state(&id) == live::State::OffFailures
            || runtime.live.alerting(&id)
            || runtime.live.rebuilds(&id) > 0);
    let from = from.as_deref().unwrap_or(control.default);
    // Restarting a suspended handler is independent of the pinned switch.
    // It must never replace the configuration's row.
    if from != to {
        records.editable(&control)?;
        sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
            .bind(control.key)
            .bind(to)
            .execute(&mut *tx)
            .await?;
    }
    if from != to || restart {
        instance_audit::record_in(
            &mut tx,
            &actor.user().username,
            "settings.change",
            Some(control.key),
            json!({"key": control.key, "from": control.shown(from), "to": control.shown(to), "restart": restart}),
            state.clock.unix(),
        ).await?;
    }
    tx.commit().await?;
    if runtime.live.public_on(&id) != on || restart {
        runtime.live.set_on(entry.build.id, on);
        if on {
            runtime
                .live
                .setting_changed(entry.build.id, "on", SettingScope::Site);
        }
    }
    Ok(Json(runtime.status(entry, pinned)))
}
