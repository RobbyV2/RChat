//! Daily deadlines are checked with the normal database sweep. A separate
//! transaction per application keeps unrelated applications available to edit.
use super::*;
use crate::api::SettingsExt as _;
use rchat_identity::owners::Orphan;

pub(crate) async fn sweep(state: &AppState) -> Result<(), ApiError> {
    let now = state.clock.unix();
    let mut after = String::new();
    loop {
        let ids:Vec<String>=sqlx::query_scalar("SELECT a.id FROM applications a WHERE a.id>$1 AND a.kind='oauth' AND a.deleted_at IS NULL AND (
            (a.source='cimd' AND a.created_at<=$4 AND NOT EXISTS(SELECT 1 FROM grants g WHERE g.app_id=a.id AND (g.revoked_at IS NULL OR g.revoked_at>$4)))
            OR a.orphaned_at IS NOT NULL OR a.paused_by='orphan'
            OR NOT EXISTS(SELECT 1 FROM application_members m WHERE m.app_id=a.id AND m.role='owner' AND m.state='active')
            OR EXISTS(SELECT 1 FROM application_members m WHERE m.app_id=a.id AND ((m.state='inactive' AND m.inactive_since<=$2) OR (m.state='invited' AND m.expires_at<=$3)))
            OR EXISTS(SELECT 1 FROM application_proposals p WHERE p.app_id=a.id AND p.status='open'))
            ORDER BY a.id LIMIT 100")
            .bind(&after).bind(now-owners::LAPSE_SECS).bind(now).bind(now-rchat_identity::cimd::UNADOPTED_DAYS*86400).fetch_all(&state.db).await?;
        let Some(last) = ids.last() else { break };
        after.clone_from(last);
        for id in ids {
            tick(state, &id, now).await?;
        }
    }
    Ok(())
}

async fn tick(state: &AppState, id: &str, now: i64) -> Result<(), ApiError> {
    let settings = Settings::cached(&state.db).await;
    let mut tx = db::begin_write(&state.db).await?;
    let Some(row)=sqlx::query("UPDATE applications SET rev=rev WHERE id=$1 AND kind='oauth' AND deleted_at IS NULL RETURNING *")
        .bind(id).fetch_optional(&mut *tx).await? else {return Ok(());};
    let mut effects = Effects::default();
    let mut touched = sqlx::query(
        "DELETE FROM application_members WHERE app_id=$1 AND state='invited' AND expires_at<=$2",
    )
    .bind(id)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    let before = members::roster(&mut tx, id).await?;
    let people = owners::lapse(&before, now);
    if before != people {
        sqlx::query("UPDATE application_members SET state='lapsed' WHERE app_id=$1 AND state='inactive' AND inactive_since<=$2")
            .bind(id).bind(now-owners::LAPSE_SECS).execute(&mut *tx).await?;
        // Silence while an owner was suspended cannot start a time lock.
        sqlx::query("UPDATE applications SET owners_active_since=$1 WHERE id=$2")
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        touched = true;
    }
    let managers = servers::managers(&mut tx, &people, &settings).await?;
    let app = Application::with_managers(&people, &managers);
    let orphaned_at = row.try_get("orphaned_at")?;
    let paused_by: Option<String> = row.try_get("paused_by")?;
    let cutoff = now - rchat_identity::cimd::UNADOPTED_DAYS * 86400;
    let unused = row.try_get::<String, _>("source")? == "cimd"
        && row.try_get::<i64, _>("created_at")? <= cutoff
        && sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM grants WHERE app_id=$1 AND (revoked_at IS NULL OR revoked_at>$2)",
        )
        .bind(id)
        .bind(cutoff)
        .fetch_one(&mut *tx)
        .await?
            == 0;
    let state_of_app = if unused {
        Orphan::Delete
    } else {
        app.orphan_state(orphaned_at, now)
    };
    match state_of_app {
        Orphan::Managed if orphaned_at.is_some() || paused_by.as_deref() == Some("orphan") => {
            sqlx::query("UPDATE applications SET orphaned_at=NULL,paused_by=CASE WHEN paused_by='orphan' THEN NULL ELSE paused_by END,
                paused_at=CASE WHEN paused_by='orphan' THEN NULL ELSE paused_at END WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
            touched = true;
        }
        Orphan::Running if orphaned_at.is_none() => {
            sqlx::query("UPDATE applications SET orphaned_at=$1 WHERE id=$2")
                .bind(now)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            touched = true;
        }
        Orphan::Paused if paused_by.is_none() => {
            effects.recheck(&mut tx, id).await?;
            crate::e2ee::application::disable(&mut tx, Some(id), None, now).await?;
            sqlx::query("UPDATE applications SET paused_at=$1,paused_by='orphan' WHERE id=$2")
                .bind(now)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            touched = true;
        }
        Orphan::Delete => {
            effects.recheck(&mut tx, id).await?;
            changes::delete(&mut tx, id, now).await?;
            touched = true;
        }
        _ => {}
    }
    if touched {
        sqlx::query("UPDATE applications SET rev=rev+1,updated_at=$1 WHERE id=$2")
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO application_audit(app_id,at,action) VALUES($1,$2,'membership.expiry')",
        )
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        effects.finish(tx, state, id).await?;
    } else {
        tx.commit().await?;
    }
    let keys: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM application_proposals WHERE app_id=$1 AND status='open' ORDER BY id",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    for key in keys {
        let mut tx = db::begin_write(&state.db).await?;
        let Some(row) = sqlx::query(
            "UPDATE applications SET rev=rev WHERE id=$1 AND deleted_at IS NULL RETURNING *",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            break;
        };
        let Some(p) = votes::Pending::load(&mut tx, id, key).await? else {
            continue;
        };
        let mut effects = Effects::default();
        if p.settle(&mut tx, &row, now, None, &mut effects, &settings)
            .await?
            != Status::Open
        {
            effects.finish(tx, state, id).await?;
        } else {
            tx.commit().await?;
        }
    }
    Ok(())
}
