//! Hosted content follows the author's current policy. Server and channel
//! choices, moderation targets and the upload buffer remain independent.

use super::{ApiError, AppState, Db, Effective, Limit, Settings, SettingsExt, Switch};
use crate::api::access::not_found;
use axum::http::StatusCode;
use rchat_access_policy::decide::{Reason, Refusal};
use rchat_settings::items;

async fn resolve(
    db: &Db,
    name: &str,
    limits: Option<&crate::limits::Limits>,
) -> Result<(Settings, Effective), ApiError> {
    let settings = Settings::cached(db).await;
    // Do not load the server lists on each message. This policy stays private
    // to content checks and never decides which servers the author can see.
    let layers = super::read_layers(&mut *db.acquire().await?, name, None, false).await?;
    let account = layers.resolve(super::site(&settings, limits), &super::account(0, false));
    Ok((settings, account))
}

/// Apply only author controls before the ordinary place switches are checked.
pub(crate) async fn author(db: &Db, name: &str, attaching: bool) -> Result<Settings, ApiError> {
    let (mut settings, account) = resolve(db, name, None).await?;
    settings.asset_uploads = uploads_allowed(&account, attaching)?;
    settings.asset_previews = account.enabled(Switch::Previews);
    settings.profanity_filter = account.enabled(Switch::ProfanityFilter);
    Ok(settings)
}

fn uploads_allowed(account: &Effective, attaching: bool) -> Result<bool, ApiError> {
    let allowed = account.enabled(Switch::Uploads);
    if attaching && !allowed && !off_site(account, Switch::Uploads) {
        return Err(ApiError::off_account(
            StatusCode::FORBIDDEN,
            "File uploads are off for this account",
            &items::FEATURE_FILE_UPLOADS,
        ));
    }
    Ok(allowed)
}

fn off_site(account: &Effective, flag: Switch) -> bool {
    matches!(
        account.require(flag),
        Err(Refusal::Denied(Reason::OffSite { .. }))
    )
}

fn profile_edits(allowed: bool) -> Result<(), ApiError> {
    if !allowed {
        return Err(ApiError::profile_off(
            "Your account can't change its profile here.",
            "profile_edits",
        ));
    }
    Ok(())
}

/// Check again inside the write, since decoding a picture may take a while.
pub(crate) async fn picture(conn: &mut sqlx::AnyConnection, name: &str) -> Result<(), ApiError> {
    profile_edits(super::enabled_in(conn, name, Switch::ProfileEdits, true).await?)
}

/// Validate every affected field before the profile update starts a write.
pub(crate) async fn profile(
    db: &Db,
    name: &str,
    edits_profile: bool,
    edits_name: bool,
) -> Result<Settings, ApiError> {
    let (mut settings, account) = resolve(db, name, None).await?;
    if edits_profile {
        profile_edits(account.enabled(Switch::ProfileEdits))?;
    }
    settings.display_names = account.enabled(Switch::DisplayNames);
    if edits_name && !settings.display_names {
        let item = &items::FEATURE_DISPLAY_NAMES;
        return Err(if off_site(&account, Switch::DisplayNames) {
            crate::api::policy::refused(item, not_found())
        } else {
            crate::api::policy::left_out(item, not_found())
        });
    }
    settings.profanity_filter = account.enabled(Switch::ProfanityFilter);
    Ok(settings)
}

/// A sender can ask for previews independently of posting a hosted message.
pub(crate) async fn previews(db: &Db, name: &str) -> Result<Settings, ApiError> {
    let (mut settings, account) = resolve(db, name, None).await?;
    settings.asset_previews = account.enabled(Switch::Previews);
    if !settings.asset_previews && !off_site(&account, Switch::Previews) {
        return Err(ApiError::off_account(
            StatusCode::NOT_FOUND,
            "Link previews are off for your account.",
            &items::FEATURE_LINK_PREVIEWS,
        ));
    }
    Ok(settings)
}

/// Management is an account action. Executing a saved webhook or viewing a
/// widget continues to use the service's own switches.
#[derive(Clone, Copy)]
pub(crate) enum Manage {
    Incoming,
    Outgoing,
    Widget,
}

impl Manage {
    pub(crate) async fn require(self, db: &Db, name: &str) -> Result<Settings, ApiError> {
        let (mut settings, account) = resolve(db, name, None).await?;
        let (flag, item) = match self {
            Self::Incoming => (Switch::IncomingWebhooks, &items::FEATURE_INCOMING_WEBHOOKS),
            Self::Outgoing => (Switch::OutgoingWebhooks, &items::OUTGOING_WEBHOOKS),
            Self::Widget => (Switch::WidgetCreate, &items::WIDGETS),
        };
        if !account.enabled(flag) {
            return Err(if off_site(&account, flag) {
                crate::api::policy::refused(item, not_found())
            } else if matches!(self, Self::Widget) {
                ApiError::profile_off_at(StatusCode::NOT_FOUND, "Not found", flag.spec().key)
            } else {
                crate::api::policy::left_out(item, not_found())
            });
        }
        settings.profanity_filter = account.enabled(Switch::ProfanityFilter);
        Ok(settings)
    }
}

pub(crate) struct Upload {
    pub settings: Settings,
    pub max: usize,
    pub budget: u64,
}

/// The per-file maximum applies to the bytes received. The budget counts
/// bytes retained, including files charged to the account by its webhooks.
pub(crate) async fn upload(
    state: &AppState,
    charge: crate::api::media::Charge<'_>,
    process_budget: u64,
) -> Result<Upload, ApiError> {
    let (mut settings, account) = resolve(&state.db, charge.account, Some(&state.limits)).await?;
    // A token executes a server-owned webhook. Its owner pays for storage
    // but their personal feature switches do not govern the webhook.
    if charge.hooks_of.is_none() {
        settings.asset_uploads = uploads_allowed(&account, true)?;
    }
    if !settings.asset_uploads {
        return Err(ApiError::off_site(
            StatusCode::FORBIDDEN,
            if charge.hooks_of.is_some() {
                "File uploads are turned off on this server"
            } else {
                "File uploads are disabled"
            },
            &items::FEATURE_FILE_UPLOADS,
        ));
    }
    let max = (account.limit(Limit::Upload) as usize).saturating_mul(1 << 20);
    let bytes = u64::from(account.limit(Limit::UploadBudget)) << 20;
    let budget = match (process_budget, bytes) {
        (0, n) | (n, 0) => n,
        (process, account) => process.min(account),
    };
    Ok(Upload {
        settings,
        max: max.min(state.limits.upload_bytes()),
        budget,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::api::media::Charge;
    use crate::api::test_util::{done, site_sets, temp_state};
    use crate::api::{Authed, ReasonKind, auth};
    use crate::db::{NewUser, get_user};
    use axum::Json;
    use axum::extract::State;
    use serde_json::json;

    pub(crate) async fn exception(db: &Db, name: &str, key: &str, value: &str) {
        let write = sqlx::query(
            "INSERT INTO user_policy(uid,key,value,set_at)
             SELECT uid,$2,$3,1 FROM users WHERE username=$1
             ON CONFLICT(uid,key) DO UPDATE SET value=excluded.value",
        )
        .bind(name)
        .bind(key)
        .bind(value)
        .execute(db)
        .await
        .unwrap();
        assert_eq!(write.rows_affected(), 1);
    }

    pub(crate) async fn assign(db: &Db, name: &str, values: &[(&str, &str)]) {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO profiles(name,name_key,created_at,updated_at) VALUES($1,$1,1,1) RETURNING id",
        )
        .bind(name)
        .fetch_one(db)
        .await
        .unwrap();
        for &(key, value) in values {
            sqlx::query("INSERT INTO profile_values(profile_id,key,value) VALUES($1,$2,$3)")
                .bind(id)
                .bind(key)
                .bind(value)
                .execute(db)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE users SET profile_id=$1 WHERE username=$2")
            .bind(id)
            .bind(name)
            .execute(db)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn refusals_match_the_switches_for_hosted_content() {
        let (state, path) = temp_state("profile_content").await;
        let db = &state.db;
        NewUser::plain("alice").add(db).await;
        NewUser::plain("bob").add(db).await;
        assign(
            db,
            "alice",
            &[
                ("asset_uploads", "false"),
                ("asset_previews", "false"),
                ("incoming_webhooks", "false"),
                ("profanity_filter", "true"),
            ],
        )
        .await;
        let rules = author(db, "alice", false).await.unwrap();
        assert!(!rules.asset_previews && !rules.asset_uploads && rules.profanity_filter);
        let denied = author(db, "alice", true).await.err().unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        assert_eq!(denied.reason().unwrap().kind, ReasonKind::OffAccount);
        site_sets(
            &state,
            json!({
                "asset_uploads": false,
                "asset_previews": false,
                "incoming_webhooks": false,
            }),
        )
        .await;
        for (name, kind) in [
            ("alice", ReasonKind::OffAccount),
            ("bob", ReasonKind::OffSite),
        ] {
            let err = upload(&state, Charge::own(name), 0).await.err().unwrap();
            assert_eq!(err.status(), StatusCode::FORBIDDEN);
            assert_eq!(err.reason().unwrap().kind, kind);
            assert_eq!(
                err.reason().unwrap().control.as_deref(),
                Some("asset_uploads")
            );
        }
        for key in ["asset_uploads", "asset_previews", "incoming_webhooks"] {
            exception(db, "alice", key, "true").await;
        }
        let allowed = author(db, "alice", true).await.unwrap();
        assert!(allowed.asset_uploads && allowed.asset_previews);
        let err = Manage::Incoming.require(db, "alice").await.err().unwrap();
        assert_eq!(err.status(), StatusCode::NOT_FOUND);
        assert_eq!(err.reason().unwrap().kind, ReasonKind::OffSite);
        exception(db, "alice", "asset_uploads", "garbage").await;
        assert!(author(db, "alice", true).await.is_err());
        done(state, path).await;
    }

    #[tokio::test]
    async fn upload_exceptions_cannot_exceed_the_site_and_zero_only_removes_the_account_cap() {
        let (state, path) = temp_state("profile_upload_limits").await;
        let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
            upload_max_mib: 3,
            upload_budget_mib: 5,
            ..Default::default()
        }));
        let db = &state.db;
        NewUser::plain("alice").add(db).await;
        assign(
            db,
            "alice",
            &[("upload_mib", "1"), ("upload_budget_mib", "2")],
        )
        .await;
        let charge = Charge::own("alice");
        for (file, budget, max, cap) in [
            ("10", "0", 3_usize, 5_u64),
            ("2", "8", 2, 5),
            ("2", "4", 2, 4),
            ("null", "broken", 1, 1),
        ] {
            exception(db, "alice", "upload_mib", file).await;
            exception(db, "alice", "upload_budget_mib", budget).await;
            let rules = upload(&state, charge, 0).await.unwrap();
            assert_eq!((rules.max, rules.budget), (max << 20, cap << 20));
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn profile_edits_check_only_submitted_fields_and_use_the_authors_filter() {
        let (state, path) = temp_state("profile_fields").await;
        let db = &state.db;
        NewUser::plain("alice").add(db).await;
        assign(
            db,
            "alice",
            &[
                ("profile_edits", "false"),
                ("display_names", "false"),
                ("profanity_filter", "true"),
            ],
        )
        .await;
        let user = get_user(db, "alice").await.unwrap().unwrap();
        let patch = |body| {
            auth::patch_me(
                State(state.clone()),
                Authed(user.clone()),
                Json(serde_json::from_value(body).unwrap()),
            )
        };
        let rejected = patch(json!({"bio":null,"appear_offline":true}))
            .await
            .err()
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            rejected.reason().unwrap().control.as_deref(),
            Some("profile_edits")
        );
        assert!(!get_user(db, "alice").await.unwrap().unwrap().appear_offline);
        let rejected = patch(json!({"display_name":"Al"})).await.err().unwrap();
        assert_eq!(rejected.status(), StatusCode::NOT_FOUND);
        assert_eq!(rejected.reason().unwrap().kind, ReasonKind::OffAccount);
        assert!(patch(json!({"appear_offline":true})).await.is_ok());
        exception(db, "alice", "profile_edits", "true").await;
        exception(db, "alice", "display_names", "true").await;
        for body in [json!({"display_name":"fuck"}), json!({"bio":"fuck"})] {
            let err = patch(body).await.err().unwrap();
            assert_eq!(err.status(), StatusCode::BAD_REQUEST);
            assert!(err.error().contains("profanity"));
        }
        exception(db, "alice", "profanity_filter", "false").await;
        assert!(
            patch(json!({"bio":"fuck","display_name":"Al"}))
                .await
                .is_ok()
        );
        done(state, path).await;
    }
}
