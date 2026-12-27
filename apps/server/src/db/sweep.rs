use sqlx::Row;

use super::pool::{Db, no_statement_limit, reader};
use super::{now, recount_members};
use crate::limits::Limits;

/// Servers checked per read by `fix_member_counts`.
const COUNT_BATCH: i64 = 500;

/// Recounts every server whose `member_count` differs from its member rows (an update lost to a
/// crash or an older binary, a recount that failed). Reads `batch` servers at a time in name order
/// on the read pool, without locks, and recounts only the ones that are off. Returns how many it
/// fixed.
pub(crate) async fn fix_member_counts(db: &Db, batch: i64) -> sqlx::Result<u64> {
    let read = reader(db);
    let mut after = String::new();
    let mut fixed = 0;
    loop {
        let names = sqlx::query("SELECT name FROM servers WHERE name > $1 ORDER BY name LIMIT $2")
            .bind(&after)
            .bind(batch)
            .fetch_all(&read)
            .await?;
        let Some(last) = names.last() else {
            return Ok(fixed);
        };
        let last: String = last.try_get(0)?;
        let off = sqlx::query("SELECT s.name FROM servers s WHERE s.name > $1 AND s.name <= $2 AND s.member_count <> (SELECT COUNT(*) FROM members m WHERE m.server = s.name)")
            .bind(&after)
            .bind(&last)
            .fetch_all(&read)
            .await?;
        for row in &off {
            recount_members(db, &row.try_get::<String, _>(0)?).await?;
            fixed += 1;
        }
        if (names.len() as i64) < batch {
            return Ok(fixed);
        }
        after = last;
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Swept {
    pub guest_grants: u64,
    /// Ended invite secrets cleared. Their ids and use counts stay in history.
    pub server_passwords: u64,
    pub login_attempts: u64,
    pub password_attempts: u64,
    pub embeds: u64,
    pub pings: u64,
    pub config_shares: u64,
    pub move_grants: u64,
    pub audit_log: u64,
    pub member_timeouts: u64,
    pub server_bans: u64,
    pub bulk_delete_jobs: u64,
    pub scheduled_messages: u64,
    pub webhook_deliveries: u64,
    pub recovery_challenges: u64,
    pub sso_pending: u64,
    pub reports: u64,
    pub p2p_backups: u64,
    pub p2p_listings: u64,
    pub p2p_hook_posts: u64,
    pub member_onboarding: u64,
    pub member_notes: u64,
    pub p2p_out_deliveries: u64,
    pub member_counts: u64,
    pub avatar_images: u64,
    pub e2ee_keypackages: u64,
    pub e2ee_challenges: u64,
    pub e2ee_handshakes: u64,
    pub e2ee_welcomes: u64,
    pub e2ee_expired: u64,
    pub expired_messages: u64,
    pub automations: u64,
    pub automation_cards: u64,
    pub notices: u64,
    pub role_memory: u64,
    pub reminders: u64,
}

pub(crate) async fn expire_messages(db: &Db, at: i64) -> sqlx::Result<u64> {
    delete_batched(
        db,
        "DELETE FROM messages WHERE id IN (SELECT id FROM messages WHERE expires_at <= $1 ORDER BY expires_at LIMIT $2)",
        at,
    )
    .await
}

pub(crate) async fn delete_batched(db: &Db, sql: &'static str, cutoff: i64) -> sqlx::Result<u64> {
    let mut total = 0;
    loop {
        let mut tx = db.begin().await?;
        no_statement_limit(&mut tx).await?;
        let n = sqlx::query(sql)
            .bind(cutoff)
            .bind(PURGE_BATCH)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        total += n;
        if n < PURGE_BATCH as u64 {
            return Ok(total);
        }
        tokio::task::yield_now().await;
    }
}

/// How long ended rows appear in the ordinary password list.
pub const SERVER_PASSWORD_KEEP: i64 = 30 * 86400;

/// How long the onboarding of a member who left is kept for a rejoin. A hold is kept as long as
/// the member could come back.
pub const ONBOARDING_LEFT_KEEP: i64 = 30 * 86400;

/// How long an ended timeout row is kept before the sweep deletes it (the checks ignore it).
pub const TIMEOUT_KEEP: i64 = 3600;

/// Most seen and retracted pings kept per recipient. Seen pings stay until they age out, so the
/// inbox can list them and taking a reaction back and adding it again does not ping again; this
/// caps them.
pub const PINGS_KEPT: i64 = 2000;

/// Deletes what has aged out, with the retention times of `limits`.
pub async fn sweep_stale(db: &Db, limits: &Limits) -> sqlx::Result<Swept> {
    sweep_stale_at(db, limits, now()).await
}

pub(crate) async fn sweep_stale_at(db: &Db, limits: &Limits, t: i64) -> sqlx::Result<Swept> {
    delete_batched(
        db,
        "DELETE FROM installed_apps WHERE engine='sql' AND store IS NULL AND removed_until <= $1 AND id IN
         (SELECT id FROM installed_apps WHERE engine='sql' AND store IS NULL AND removed_until <= $1 ORDER BY removed_until LIMIT $2)",
        t.saturating_mul(1000),
    )
    .await?;
    sqlx::query("UPDATE installed_apps SET previous = NULL, previous_until = NULL WHERE engine='sql' AND store IS NULL AND previous_until <= $1")
        .bind(t.saturating_mul(1000))
        .execute(db)
        .await?;
    delete_batched(
        db,
        "DELETE FROM fed_cache WHERE (host,kind,key) IN (SELECT host,kind,key FROM fed_cache WHERE expires_at <= $1 ORDER BY expires_at LIMIT $2)",
        t,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM fed_blobs WHERE sha256 IN (SELECT sha256 FROM fed_blobs WHERE fetched_at <= $1 LIMIT $2)",
        t - 7 * 86400,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM fed_blobs WHERE sha256 IN (SELECT sha256 FROM
          (SELECT sha256,SUM(size) OVER (ORDER BY used_at DESC,sha256) AS bytes_used FROM fed_blobs) ranked
          WHERE bytes_used > $1 LIMIT $2)",
        i64::from(limits.fed_blobs_mib) * 1024 * 1024,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM application_name_keys WHERE key IN (SELECT key FROM application_name_keys WHERE held_until <= $1 LIMIT $2)",
        t,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM application_audit WHERE id IN (SELECT id FROM application_audit WHERE at <= $1 LIMIT $2)",
        t - 365 * 86400,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM application_removals WHERE id IN (SELECT id FROM application_removals WHERE at <= $1 LIMIT $2)",
        t - 14 * 86400,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM device_code_misses WHERE key IN (SELECT key FROM device_code_misses WHERE expires_at <= $1 LIMIT $2)",
        t,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM proxy_sessions WHERE key IN (SELECT key FROM proxy_sessions WHERE expires_at<=$1 OR last_seen_at<=$1-43200 LIMIT $2)",
        t,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM auth_pending WHERE id IN (SELECT id FROM auth_pending WHERE expires_at <= $1 LIMIT $2)",
        t,
    )
    .await?;
    delete_batched(
        db,
        "UPDATE grant_tokens SET successor=NULL WHERE key IN (SELECT key FROM grant_tokens WHERE successor IS NOT NULL AND used_at<=$1 LIMIT $2)",
        t-30,
    ).await?;
    delete_batched(
        db,
        "DELETE FROM grant_tokens WHERE key IN (SELECT key FROM grant_tokens WHERE expires_at <= $1 OR revoked_at <= $1 - 604800 LIMIT $2)",
        t,
    )
    .await?;
    delete_batched(db,"DELETE FROM logout_deliveries WHERE id IN (SELECT id FROM logout_deliveries WHERE finished_at<=$1 LIMIT $2)",t-604800).await?;
    delete_batched(db, "DELETE FROM client_jtis WHERE (app_id,jti) IN (SELECT app_id,jti FROM client_jtis WHERE expires_at<=$1 LIMIT $2)",t).await?;
    delete_batched(db, "DELETE FROM cimd_documents WHERE url IN (SELECT url FROM cimd_documents WHERE adopted_by IS NULL AND fetched_at<=$1 LIMIT $2)",t-rchat_identity::cimd::CACHE_SECS).await?;
    let cutoff = t - 90 * 86400;
    crate::api::grants::record::sweep(db, cutoff).await?;
    delete_batched(db,"DELETE FROM grant_reads WHERE (grant_id,day,scope) IN (SELECT grant_id,day,scope FROM grant_reads WHERE day < $1 LIMIT $2)",cutoff.div_euclid(86400)).await?;
    delete_batched(db,"DELETE FROM grant_activity_days WHERE (grant_id,day,action,place) IN (SELECT grant_id,day,action,place FROM grant_activity_days WHERE day < $1 LIMIT $2)",cutoff.div_euclid(86400)).await?;
    delete_batched(
        db,
        "DELETE FROM grant_sessions WHERE sid IN (SELECT s.sid FROM grant_sessions s WHERE s.created_at<=$1 AND NOT EXISTS(SELECT 1 FROM grant_tokens t WHERE t.sid=s.sid)
         AND NOT EXISTS(SELECT 1 FROM proxy_sessions p WHERE p.sid=s.sid)
         AND NOT EXISTS(SELECT 1 FROM logout_watches w WHERE w.sid=s.sid) LIMIT $2)",
        t-604800,
    ).await?;
    delete_batched(
        db,
        "DELETE FROM grants WHERE id IN (SELECT id FROM grants WHERE kind='personal' AND (expires_at <= $1 OR revoked_at <= $1) LIMIT $2)",
        t,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM trusted_devices WHERE id IN (SELECT id FROM trusted_devices WHERE expires_at <= $1 LIMIT $2)",
        t,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM second_factor_failures WHERE day < $1 AND (uid, grp) IN (SELECT uid, grp FROM second_factor_failures WHERE day < $1 LIMIT $2)",
        t.div_euclid(86400) - 1,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM guest_chat_sessions WHERE secret IN (SELECT secret FROM guest_chat_sessions WHERE last_used < $1 LIMIT $2)",
        t - crate::api::visitors::SESSION_TTL,
    )
    .await?;
    delete_batched(
        db,
        "DELETE FROM room_guest_sessions WHERE secret IN (SELECT secret FROM room_guest_sessions WHERE last_used < $1 LIMIT $2)",
        t - crate::api::visitors::SESSION_TTL,
    )
    .await?;
    let stale_grants = delete_batched(
        db,
        "DELETE FROM guest_grants WHERE \"grant\" IN (SELECT \"grant\" FROM guest_grants WHERE last_used_at < $1 AND (last_used_at > 0 OR created_at < $1) LIMIT $2)",
        t - limits.guest_grant_ttl(),
    )
    .await?;
    let ended_grants = delete_batched(
        db,
        "DELETE FROM guest_grants WHERE \"grant\" IN (SELECT g.\"grant\" FROM guest_grants g WHERE g.password_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM server_passwords p WHERE p.id = g.password_id AND p.revoked_at IS NULL AND (p.expires_at IS NULL OR p.expires_at > $1)) LIMIT $2)",
        t,
    )
    .await?;
    Ok(Swept {
        sso_pending: delete_batched(db,"DELETE FROM sso_pending WHERE id IN (SELECT id FROM sso_pending WHERE expires_at < $1 LIMIT $2)",t).await?,
        guest_grants: stale_grants + ended_grants,
        server_passwords: delete_batched(
            db,
            "UPDATE server_passwords SET code = NULL, link_code = '', link_code_sealed = NULL WHERE id IN (SELECT id FROM server_passwords WHERE (code IS NOT NULL OR link_code <> '' OR link_code_sealed IS NOT NULL) AND (revoked_at IS NOT NULL OR expires_at <= $1 OR used_up_at IS NOT NULL OR uses >= max_uses) LIMIT $2) AND (revoked_at IS NOT NULL OR expires_at <= $1 OR used_up_at IS NOT NULL OR uses >= max_uses)",
            t,
        )
        .await?,
        login_attempts: delete_batched(
            db,
            "DELETE FROM login_attempts WHERE username IN (SELECT username FROM login_attempts WHERE last_at < $1 LIMIT $2)",
            t - 2 * 86400,
        )
        .await?,
        password_attempts: delete_batched(
            db,
            "DELETE FROM change_attempts WHERE session IN (SELECT session FROM change_attempts WHERE last_at < $1 LIMIT $2)",
            t - 2 * 86400,
        )
        .await?,
        embeds: delete_batched(
            db,
            "DELETE FROM embeds WHERE url IN (SELECT e.url FROM embeds e WHERE e.fetched_at < $1 AND NOT EXISTS(SELECT 1 FROM message_embeds me WHERE me.url = e.url) LIMIT $2)",
            t - limits.embed_cache_ttl(),
        )
        .await?
            + delete_batched(
                db,
                "DELETE FROM preview_images WHERE key IN (SELECT key FROM preview_images WHERE fetched_at < $1 LIMIT $2)",
                t - limits.preview_cache_secs(),
            )
            .await?,
        pings: delete_batched(
            db,
            "DELETE FROM pings WHERE id IN (SELECT id FROM pings WHERE created_at < $1 LIMIT $2)",
            t - limits.ping_keep_secs(),
        )
        .await?
            + trim_kept_pings(db).await?
            + delete_batched(
                db,
                "DELETE FROM group_pings WHERE id IN (SELECT id FROM group_pings WHERE created_at < $1 LIMIT $2)",
                t - limits.ping_keep_secs(),
            )
            .await?
            + delete_batched(
                db,
                "DELETE FROM group_pings_read WHERE (username, message_id) IN (SELECT username, message_id FROM group_pings_read WHERE created_at < $1 LIMIT $2)",
                t - limits.ping_keep_secs(),
            )
            .await?
            + delete_batched(
                db,
                "DELETE FROM room_event_pings WHERE id IN (SELECT id FROM room_event_pings WHERE created_at < $1 LIMIT $2)",
                t - limits.ping_keep_secs(),
            )
            .await?
            + delete_batched(
                db,
                "DELETE FROM room_events WHERE id IN (SELECT id FROM room_events WHERE status IN ('ended', 'cancelled') AND notice IS NULL AND COALESCE(notice_at, starts_at) < $1 AND NOT EXISTS (SELECT 1 FROM room_event_pings p WHERE p.event_id = room_events.id) LIMIT $2)",
                t - limits.ping_keep_secs(),
            )
            .await?
            + delete_batched(
                db,
                "DELETE FROM friend_pings WHERE id IN (SELECT id FROM friend_pings WHERE created_at < $1 LIMIT $2)",
                t - limits.ping_keep_secs(),
            )
            .await?,
        config_shares: delete_batched(
            db,
            "DELETE FROM config_shares WHERE id IN (SELECT id FROM config_shares WHERE expires_at <= $1 LIMIT $2)",
            t,
        )
        .await?,
        move_grants: delete_batched(
            db,
            "DELETE FROM move_grants WHERE id IN (SELECT id FROM move_grants WHERE expires_at <= $1 - 86400 LIMIT $2)",
            t,
        )
        .await?,
        audit_log: delete_batched(
            db,
            "DELETE FROM audit_log WHERE id IN (SELECT id FROM audit_log WHERE created_at < $1 LIMIT $2)",
            t - limits.audit_keep_secs(),
        )
        .await?,
        member_timeouts: delete_batched(
            db,
            "DELETE FROM member_timeouts WHERE (server, username) IN (SELECT server, username FROM member_timeouts WHERE until < $1 LIMIT $2)",
            t - TIMEOUT_KEEP,
        )
        .await?,
        server_bans: crate::api::bans::sweep_expired(db, t).await?,
        bulk_delete_jobs: delete_batched(
            db,
            "DELETE FROM bulk_delete_jobs WHERE id IN (SELECT id FROM bulk_delete_jobs WHERE status <> 'running' AND finished_at < $1 LIMIT $2)",
            t - crate::api::bulk_delete::JOB_KEEP,
        )
        .await?,
        scheduled_messages: delete_batched(
            db,
            "DELETE FROM scheduled_messages WHERE id IN (SELECT id FROM scheduled_messages WHERE status = 'sent' AND finished_at < $1 LIMIT $2)",
            t - crate::api::scheduled::SENT_KEEP,
        )
        .await?
            + delete_batched(
                db,
                "DELETE FROM scheduled_messages WHERE id IN (SELECT id FROM scheduled_messages WHERE status = 'failed' AND finished_at < $1 LIMIT $2)",
                t - crate::api::scheduled::FAILED_KEEP,
            )
            .await?,
        webhook_deliveries: delete_batched(
            db,
            "DELETE FROM webhook_deliveries WHERE id IN (SELECT id FROM webhook_deliveries WHERE created_at < $1 LIMIT $2)",
            t - limits.webhook_log_secs(),
        )
        .await?,
        recovery_challenges: delete_batched(
            db,
            "DELETE FROM recovery_challenges WHERE nonce IN (SELECT nonce FROM recovery_challenges WHERE expires_at < $1 LIMIT $2)",
            t,
        )
        .await?,
        reports: crate::api::reports::sweep(db, limits.report_retention_days, t).await?,
        p2p_backups: crate::api::p2p_backup::sweep(db, t).await?,
        p2p_listings: crate::api::p2p_listings::sweep(db, t).await?,
        p2p_hook_posts: crate::api::webhooks::p2p::sweep(db, t).await?,
        member_notes: delete_batched(
            db,
            "DELETE FROM member_notes WHERE id IN (SELECT id FROM member_notes WHERE left_at < $1 LIMIT $2)",
            t - ONBOARDING_LEFT_KEEP,
        )
        .await?,
        member_onboarding: delete_batched(
            db,
            "DELETE FROM member_onboarding WHERE (server, username) IN (SELECT server, username FROM member_onboarding WHERE left_at < $1 AND hold_kind IS NULL LIMIT $2)",
            t - ONBOARDING_LEFT_KEEP,
        )
        .await?,
        p2p_out_deliveries: crate::api::webhooks::p2p_out::sweep(db, t - limits.webhook_log_secs())
            .await?,
        member_counts: fix_member_counts(db, COUNT_BATCH).await?,
        avatar_images: crate::api::avatars::sweep(db, t).await?,
        e2ee_keypackages: delete_batched(
            db,
            "DELETE FROM e2ee_keypackages WHERE ref IN (SELECT k.ref FROM e2ee_devices d CROSS JOIN e2ee_keypackages k WHERE k.device_id = d.id AND k.last_resort IN (0, 1) AND k.expires_at < $1 LIMIT $2)",
            t,
        )
        .await?,
        e2ee_challenges: delete_batched(
            db,
            "DELETE FROM e2ee_challenges WHERE nonce IN (SELECT nonce FROM e2ee_challenges WHERE expires_at < $1 LIMIT $2)",
            t,
        )
        .await?,
        e2ee_handshakes: crate::e2ee::log::sweep(
            db,
            t - i64::from(limits.e2ee_key_retention_days) * 86_400,
        )
        .await?,
        e2ee_welcomes: crate::api::e2ee::welcomes::sweep(
            db,
            t - i64::from(limits.e2ee_key_retention_days) * 86_400,
        )
        .await?,
        e2ee_expired: crate::api::e2ee::send::sweep(db, t).await?,
        expired_messages: expire_messages(db, t).await?,
        automations: crate::automations::queue::sweep(db, limits, t).await?,
        automation_cards: delete_batched(
            db,
            "DELETE FROM automation_cards WHERE id IN (SELECT id FROM automation_cards WHERE updated_at < $1 LIMIT $2)",
            t - limits.automation_runs_keep_days * 86_400,
        )
        .await?,
        notices: delete_batched(
            db,
            "DELETE FROM notices WHERE id IN (SELECT id FROM notices WHERE created_at < $1 LIMIT $2)",
            t - limits.notices_keep_days * 86_400,
        )
        .await?,
        role_memory: delete_batched(
            db,
            "DELETE FROM role_memory WHERE (server, username) IN (SELECT server, username FROM role_memory WHERE left_at < $1 LIMIT $2)",
            t - crate::automations::memory::ROLE_MEMORY_DAYS * 86_400,
        )
        .await?,
        reminders: delete_batched(
            db,
            "DELETE FROM reminders WHERE id IN (SELECT id FROM reminders WHERE delivered_at < $1 LIMIT $2)",
            t - REMINDERS_KEEP_DAYS * 86_400,
        )
        .await?,
    })
}

pub const PURGE_BATCH: i64 = 500;

/// Days a delivered reminder is kept.
pub const REMINDERS_KEEP_DAYS: i64 = 30;

/// Recipients with more than `PINGS_KEPT` seen pings handled per sweep.
const KEPT_USERS_MAX: i64 = 1000;

/// Recipients above the seen-ping cap. `seen IN (1, 2)` keeps it on the covering
/// `idx_pings_user (username, seen, id)`, so no ping row is looked up.
pub(crate) const KEPT_USERS_SQL: &str = "SELECT username FROM pings WHERE seen IN (1, 2) GROUP BY username HAVING COUNT(*) > $1 LIMIT $2";

/// Keeps the newest `PINGS_KEPT` seen and retracted pings of each recipient. One pass over the
/// covering per-user index finds the recipients above the cap; only their pings are looked at.
async fn trim_kept_pings(db: &Db) -> sqlx::Result<u64> {
    let users = sqlx::query(KEPT_USERS_SQL)
        .bind(PINGS_KEPT)
        .bind(KEPT_USERS_MAX)
        .fetch_all(db)
        .await?;
    let mut total = 0;
    for row in &users {
        let username: String = row.try_get(0)?;
        let Some(cut) = sqlx::query("SELECT id FROM pings WHERE username = $1 AND seen <> 0 ORDER BY id DESC LIMIT 1 OFFSET $2")
            .bind(&username)
            .bind(PINGS_KEPT)
            .fetch_optional(db)
            .await?
        else {
            continue;
        };
        let cut: i64 = cut.try_get(0)?;
        loop {
            let n = sqlx::query("DELETE FROM pings WHERE id IN (SELECT id FROM pings WHERE username = $1 AND seen <> 0 AND id <= $2 LIMIT $3)")
                .bind(&username)
                .bind(cut)
                .bind(PURGE_BATCH)
                .execute(db)
                .await?
                .rows_affected();
            total += n;
            if n < PURGE_BATCH as u64 {
                break;
            }
            tokio::task::yield_now().await;
        }
    }
    Ok(total)
}

pub async fn purge_messages(db: &Db, cond: &'static str, key: &str) -> sqlx::Result<u64> {
    let sql = format!(
        "DELETE FROM messages WHERE id IN (SELECT id FROM messages WHERE {cond} LIMIT {PURGE_BATCH})"
    );
    let mut total = 0;
    loop {
        let mut tx = db.begin().await?;
        no_statement_limit(&mut tx).await?;
        let n = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
            .bind(key)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        total += n;
        if n == 0 {
            return Ok(total);
        }
        tokio::task::yield_now().await;
    }
}
