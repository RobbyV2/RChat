//! Account restrictions apply to a new binding, backup or file grant. They do
//! not lock the owner out of downloading or deleting a previously stored copy.

use super::{ApiError, Db, Limit, Limits, Settings, Switch, enabled_in, not_found, policy_in};
use crate::api::policy::left_out;
use rchat_settings::items;
use sqlx::AnyConnection;

pub(crate) async fn backup_bytes(
    conn: &mut AnyConnection,
    username: &str,
    settings: &Settings,
    limits: &Limits,
) -> Result<u64, ApiError> {
    let policy = policy_in(conn, username, settings, Some(limits)).await?;
    if !policy.enabled(Switch::P2p) {
        return Err(left_out(&items::FEATURE_P2P, not_found()));
    }
    if !policy.enabled(Switch::P2pBackup) {
        return Err(left_out(&items::FEATURE_P2P_BACKUP, not_found()));
    }
    Ok(limits
        .p2p_backup_bytes()
        .min(u64::from(policy.limit(Limit::Backup)) << 20))
}

// The site's attachment switch is independent of its identity binding switch.
// Account restrictions on either feature apply to hosted P2P attachments.
pub(crate) async fn attachments(conn: &mut AnyConnection, username: &str) -> Result<(), ApiError> {
    if !enabled_in(conn, username, Switch::P2p, true).await? {
        return Err(ApiError::profile_off("P2P is off for your account.", "p2p"));
    }
    if !enabled_in(conn, username, Switch::P2pAttachments, true).await? {
        return Err(ApiError::profile_off(
            "P2P attachments are off for your account.",
            "p2p_attachments",
        ));
    }
    Ok(())
}

/// Never disclose which account prevented a transfer. Dropping a grant must
/// take effect even if a tab advertised its files before the policy changed.
pub(crate) async fn transfer(db: &Db, requester: &str, hoster: &str) -> bool {
    let Ok(mut conn) = db.acquire().await else {
        return false;
    };
    attachments(&mut conn, requester).await.is_ok() && attachments(&mut conn, hoster).await.is_ok()
}
