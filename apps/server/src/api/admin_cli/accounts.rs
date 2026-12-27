use serde_json::json;

use crate::api::{ApiError, account_deletion, admin_users, auth, instance_audit, names};
use crate::db::{Db, now};
use crate::sso::config::SsoConfig;

pub(super) async fn list(db: &Db, after: Option<&str>) -> Result<String, ApiError> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT username FROM users WHERE password_hash <> '!purging' AND username > $1 ORDER BY username LIMIT 50",
    )
    .bind(after.unwrap_or_default().to_lowercase())
    .fetch_all(db)
    .await?;
    Ok(names.join("\n"))
}

#[derive(Clone, Copy)]
pub(super) enum Change {
    Suspend,
    Unsuspend,
    SignOut,
    Delete,
    Unlock,
}

pub(super) async fn change(
    db: &Db,
    sso: &SsoConfig,
    minimum: i64,
    name: &str,
    change: Change,
) -> Result<String, ApiError> {
    let mut tx = db.begin().await?;
    let user = admin_users::protections::hold(&mut tx, &name.to_lowercase()).await?;
    let key = &user.username;
    let t = now();
    let (action, detail, text) = match change {
        Change::Suspend | Change::Unsuspend => {
            let active = matches!(change, Change::Unsuspend);
            if !active
                && user.suspended_at.is_none()
                && user.staff().is_some()
                && !crate::api::site_admins::can_remove(&mut tx, sso, user.uid, minimum).await?
            {
                return Err(ApiError::invalid(
                    "This account can't be suspended",
                    "username",
                ));
            }
            let changed = crate::sso::accounts::set_active_in(&mut tx, key, active, t).await?;
            let (action, state) = match active {
                true => ("user.unsuspend", "active"),
                false => ("user.suspend", "suspended"),
            };
            if !changed {
                return Ok(format!("{key} is already {state}."));
            }
            (action, json!({}), format!("{key} is {state}."))
        }
        Change::SignOut => {
            let ended = auth::end_sessions(&mut tx, key, None, t).await?;
            (
                "user.sign_out",
                json!({"sessions":ended}),
                format!("Signed {key} out everywhere."),
            )
        }
        Change::Delete => {
            let delete_at = account_deletion::schedule(&mut tx, sso, &user, minimum, t).await?;
            (
                "user.request_deletion",
                json!({"delete_at":delete_at}),
                format!(
                    "Scheduled deletion of {key} at Unix time {delete_at}. Signing in again cancels it."
                ),
            )
        }
        Change::Unlock => {
            let mut keys = names::pace_keys(Some(&user), key);
            if let (_, Some(alt)) = names::username_keys(key, &user.display_name) {
                keys.push(format!("@{alt}"));
                keys.sort_unstable();
                keys.dedup();
            }
            for row in keys {
                sqlx::query(
                    "DELETE FROM login_attempts WHERE username = $1 OR substr(username, 1, length(CAST($2 AS TEXT))) = $2",
                )
                .bind(&row)
                .bind(format!("{row}\n"))
                .execute(&mut *tx)
                .await?;
            }
            (
                "user.unlock",
                json!({}),
                format!("Cleared sign-in limits for {key}."),
            )
        }
    };
    instance_audit::record_cli(&mut tx, action, Some(key), detail, t).await?;
    tx.commit().await?;
    Ok(text)
}
