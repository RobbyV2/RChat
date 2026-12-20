//! Application leaves belong to a live application grant and its signed selection.

use sqlx::{AnyConnection, Row};

use crate::db::Db;

// The device and grant point to one another. The token checks also intersect
// these permissions with the permissions of the individual credential.
const ACTIVE: &str = "d.state='active' AND d.kind='device' AND d.app_id IS NOT NULL
    AND d.cert_version=2 AND d.session IS NULL AND d.cert IS NOT NULL
    AND EXISTS (SELECT 1 FROM grants g
        JOIN users u ON u.uid=g.uid
        JOIN applications a ON a.id=g.app_id
        JOIN e2ee_app_chats c ON c.grant_id=g.id AND c.device_id=g.e2ee_device_id
        WHERE g.id=d.app_grant AND g.e2ee_device_id=d.id AND g.app_id=d.app_id
          AND u.username=d.username AND u.suspended_at IS NULL AND u.password_hash <> '!purging'
          AND g.kind='application' AND g.revoked_at IS NULL AND (g.expires_at IS NULL OR g.expires_at>$1)
          AND COALESCE(g.last_used_at,g.created_at)>$2
          AND (' ' || g.scopes || ' ') LIKE '% encrypted.read %'
          AND a.client_type='confidential' AND a.kind='oauth' AND a.deleted_at IS NULL AND a.paused_at IS NULL
          AND (a.source<>'cimd' OR EXISTS (SELECT 1 FROM settings WHERE key='application_metadata_documents' AND value='1'))
          AND a.scopes_off NOT LIKE '%\"encrypted.read\"%'
          AND COALESCE((SELECT value FROM settings WHERE key='e2ee'),'0')='1'
          AND COALESCE((SELECT value FROM settings WHERE key='oauth_provider'),'1')='1'
          AND COALESCE((SELECT value FROM settings WHERE key='application_encrypted_access'),'0')='1'
          AND EXISTS (SELECT 1 FROM e2ee_app_device_groups pick WHERE pick.device_id=d.id AND pick.state='listed'))";

fn cutoff(now: i64) -> i64 {
    now.saturating_sub(rchat_identity::application_device::UNUSED_GRANT_DAYS * 86400)
}

/// Record activity only after retiring an idle device. A fresh consent
/// must never be affected by a concurrent request on the older grant.
pub(crate) async fn retire_idle(
    conn: &mut AnyConnection,
    grant: i64,
    now: i64,
) -> sqlx::Result<Option<(String, String)>> {
    let owner: Option<(String, String)> = sqlx::query_as(
        "SELECT u.username, a.name FROM grants g
         JOIN users u ON u.uid=g.uid JOIN applications a ON a.id=g.app_id
         WHERE g.id=$1 AND g.e2ee_device_id IS NOT NULL",
    )
    .bind(grant)
    .fetch_optional(&mut *conn)
    .await?;
    let held = sqlx::query(
        "UPDATE grants SET updated_at=$1 WHERE id=$2 AND e2ee_device_id IS NOT NULL
        AND COALESCE(last_used_at,created_at)<=$3",
    )
    .bind(now)
    .bind(grant)
    .bind(cutoff(now))
    .execute(&mut *conn)
    .await?;
    if held.rows_affected() == 1 {
        disable(conn, None, Some(grant), now).await?;
        return Ok(owner);
    }
    Ok(None)
}

/// Active applications of either account listing this DM, never a channel selection.
pub(super) async fn dm_devices(
    conn: &mut AnyConnection,
    gid: &str,
    now: i64,
) -> sqlx::Result<Vec<String>> {
    let sql=format!("SELECT d.id FROM e2ee_app_device_groups p
        JOIN e2ee_devices d ON d.id=p.device_id
        JOIN e2ee_groups g ON g.id=p.group_id
        JOIN e2ee_spaces s ON s.id=g.space_id
        JOIN dms m ON m.id=s.dm_id
        WHERE p.group_id=$3 AND p.state='listed' AND g.audience='dm' AND s.state='on'
          AND d.username IN (m.user_a,m.user_b)
          AND NOT EXISTS (SELECT 1 FROM e2ee_left l WHERE l.device_id=d.id AND l.group_id=p.group_id)
          AND NOT EXISTS (SELECT 1 FROM e2ee_app_device_channels c WHERE c.device_id=d.id AND c.group_id=p.group_id)
          AND {ACTIVE}");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(now)
        .bind(cutoff(now))
        .bind(gid)
        .fetch_all(conn)
        .await
}

/// Retire in the same statement that checks the grant so a renewed grant stays live.
pub(super) async fn retire_ended(
    db: &Db,
    now: i64,
    limit: i64,
) -> sqlx::Result<Vec<(String, String, String)>> {
    let sql=format!("UPDATE e2ee_devices SET state='revoked',revoked_reason='retired',revoked_at=$1,
        label=NULL,session=NULL,approval=NULL,share=NULL
        WHERE id IN (SELECT d.id FROM e2ee_devices d WHERE d.app_id IS NOT NULL AND d.state<>'revoked'
          AND NOT ({ACTIVE}) LIMIT $3)
        AND state<>'revoked' RETURNING username,id,app_grant");
    let mut tx = crate::db::begin_write(db).await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(now)
        .bind(cutoff(now))
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get(1)?;
        let grant: i64 = row.try_get(2)?;
        let name: String = sqlx::query_scalar(
            "SELECT a.name FROM grants g JOIN applications a ON a.id=g.app_id WHERE g.id=$1",
        )
        .bind(grant)
        .fetch_one(&mut *tx)
        .await?;
        unbind(&mut tx, &id, grant, now).await?;
        out.push((row.try_get(0)?, id, name));
    }
    tx.commit().await?;
    Ok(out)
}

/// A live application device for one request. Resolve on the primary, even
/// when the message page itself is read from a replica.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Access {
    device: String,
    chats: std::collections::BTreeMap<String, (i64, Option<i64>)>,
}

impl Access {
    pub(crate) fn device(&self) -> &str {
        &self.device
    }

    pub(crate) fn lists(&self, gid: &str) -> bool {
        self.chats.contains_key(gid)
    }

    pub(crate) fn group_for(&self, dm: i64) -> Option<&str> {
        self.chats
            .iter()
            .find_map(|(gid, (id, _))| (*id == dm).then_some(gid.as_str()))
    }

    pub(crate) fn signal(&self, event: &crate::ws::WsEvent) -> bool {
        use crate::ws::WsEvent;
        match event {
            WsEvent::E2eeWelcome {
                group,
                epoch,
                device_id,
                ..
            } => {
                device_id == &self.device
                    && self
                        .chats
                        .get(group)
                        .is_some_and(|(_, start)| *start == Some(*epoch))
            }
            WsEvent::E2eeHandshake { group, epoch, .. } => self
                .chats
                .get(group)
                .is_some_and(|(_, start)| start.is_some_and(|first| *epoch >= first)),
            WsEvent::E2eeKeypackagesLow { device_id, .. }
            | WsEvent::E2eeDevice { device_id, .. } => device_id == &self.device,
            _ => false,
        }
    }

    /// Only messages since this leaf was added. Leaving and rejoining starts a new interval.
    pub(crate) fn reads(&self, gid: &str, epoch: i64, dm: Option<i64>) -> bool {
        matches!(self.chats.get(gid), Some((id, Some(start))) if Some(*id) == dm && epoch >= *start)
    }
}

pub(crate) async fn resolve(db: &Db, grant: i64, now: i64) -> sqlx::Result<Option<Access>> {
    let sql = format!("SELECT d.id, p.group_id, m.id, l.added_epoch
        FROM e2ee_devices d
        JOIN e2ee_app_device_groups p ON p.device_id=d.id
        JOIN e2ee_groups g ON g.id=p.group_id
        JOIN e2ee_spaces s ON s.id=g.space_id
        JOIN dms m ON m.id=s.dm_id
        LEFT JOIN e2ee_leaves l ON l.device_id=d.id AND l.group_id=p.group_id
          AND NOT EXISTS (SELECT 1 FROM e2ee_left gone WHERE gone.device_id=d.id AND gone.group_id=p.group_id)
        WHERE d.app_grant=$3 AND p.state='listed' AND g.audience='dm' AND g.state='live'
          AND s.state='on' AND d.username IN (m.user_a,m.user_b)
          AND NOT EXISTS (SELECT 1 FROM e2ee_app_device_channels c WHERE c.device_id=d.id AND c.group_id=p.group_id)
          AND {ACTIVE}");
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(now)
        .bind(cutoff(now))
        .bind(grant)
        .fetch_all(db)
        .await?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let device: String = first.try_get(0)?;
    let mut chats = std::collections::BTreeMap::new();
    for row in rows {
        chats.insert(row.try_get(1)?, (row.try_get(2)?, row.try_get(3)?));
    }
    sqlx::query("UPDATE e2ee_devices SET last_seen_at=$1 WHERE id=$2 AND last_seen_at<$3 AND state='active'")
        .bind(now).bind(&device).bind(now.saturating_sub(300)).execute(db).await?;
    Ok(Some(Access { device, chats }))
}

/// Remove encrypted permissions from both halves of the authorization. Restoring
/// a switch or approving another device must never reactivate an old credential.
pub(crate) async fn disable(
    conn: &mut AnyConnection,
    app: Option<&str>,
    grant: Option<i64>,
    now: i64,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM auth_pending WHERE kind='e2ee_access_review'
        AND (app_id=$1 OR $1 IS NULL) AND (lookup='e2ee:' || CAST(CAST($2 AS BIGINT) AS TEXT) OR CAST($2 AS BIGINT) IS NULL)")
        .bind(app).bind(grant).execute(&mut *conn).await?;
    let devices: Vec<String> = sqlx::query_scalar(
        "UPDATE e2ee_devices SET state='revoked',
        revoked_reason='retired', revoked_at=$1, label=NULL, session=NULL, approval=NULL, share=NULL
        WHERE app_id IS NOT NULL AND (app_id=$2 OR $2 IS NULL) AND (app_grant=$3 OR $3 IS NULL)
        AND state<>'revoked' RETURNING id",
    )
    .bind(now)
    .bind(app)
    .bind(grant)
    .fetch_all(&mut *conn)
    .await?;
    for device in devices {
        remove_leaf(conn, &device, now).await?;
    }
    sqlx::query("UPDATE grant_tokens SET scopes=TRIM(REPLACE(REPLACE(' ' || scopes || ' ', ' encrypted.read ', ' '), ' encrypted.send ', ' ')), successor=NULL
        WHERE revoked_at IS NULL AND (' ' || scopes || ' ' LIKE '% encrypted.read %' OR ' ' || scopes || ' ' LIKE '% encrypted.send %')
        AND grant_id IN (SELECT id FROM grants WHERE kind='application' AND (app_id=$1 OR $1 IS NULL) AND (id=$2 OR $2 IS NULL))")
        .bind(app).bind(grant).execute(&mut *conn).await?;
    sqlx::query("UPDATE grants SET e2ee_device_id=NULL, updated_at=$1,
        scopes=TRIM(REPLACE(REPLACE(' ' || scopes || ' ', ' encrypted.read ', ' '), ' encrypted.send ', ' '))
        WHERE kind='application' AND (app_id=$2 OR $2 IS NULL) AND (id=$3 OR $3 IS NULL)
        AND (e2ee_device_id IS NOT NULL OR ' ' || scopes || ' ' LIKE '% encrypted.read %' OR ' ' || scopes || ' ' LIKE '% encrypted.send %')")
        .bind(now).bind(app).bind(grant).execute(conn).await?;
    Ok(())
}

/// Withdraw invitations and queue security removals in the same transaction
/// that changes the signed selection. Keep stock and welcomes for retained chats.
pub(crate) async fn remove_unlisted(
    conn: &mut AnyConnection,
    device: &str,
    now: i64,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM e2ee_pending WHERE device_id=$1 AND op='add'
        AND group_id NOT IN (SELECT group_id FROM e2ee_app_device_groups WHERE device_id=$1 AND state='listed')")
        .bind(device)
        .execute(&mut *conn)
        .await?;
    sqlx::query("INSERT INTO e2ee_pending(group_id, device_id, op, urgent, reason, due_at, created_at)
        SELECT group_id, device_id, 'remove', 1, 'retired', $2, $2 FROM e2ee_leaves WHERE device_id=$1
        AND group_id NOT IN (SELECT group_id FROM e2ee_app_device_groups WHERE device_id=$1 AND state='listed')
        ON CONFLICT(group_id,device_id) DO UPDATE SET urgent=1, reason='retired', due_at=excluded.due_at")
        .bind(device).bind(now).execute(&mut *conn).await?;
    sqlx::query("DELETE FROM e2ee_welcomes WHERE device_id=$1
        AND group_id NOT IN (SELECT group_id FROM e2ee_app_device_groups WHERE device_id=$1 AND state='listed')")
        .bind(device)
        .execute(conn)
        .await?;
    Ok(())
}

async fn remove_leaf(conn: &mut AnyConnection, device: &str, now: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM e2ee_app_device_groups WHERE device_id=$1")
        .bind(device)
        .execute(&mut *conn)
        .await?;
    remove_unlisted(conn, device, now).await?;
    sqlx::query("DELETE FROM e2ee_keypackages WHERE device_id=$1")
        .bind(device)
        .execute(conn)
        .await?;
    Ok(())
}

pub(super) async fn unbind(
    conn: &mut AnyConnection,
    device: &str,
    grant: i64,
    now: i64,
) -> sqlx::Result<()> {
    remove_leaf(conn, device, now).await?;
    let held =
        sqlx::query("UPDATE grants SET e2ee_device_id=NULL WHERE id=$1 AND e2ee_device_id=$2")
            .bind(grant)
            .bind(device)
            .execute(&mut *conn)
            .await?;
    if held.rows_affected() == 1 {
        disable(conn, None, Some(grant), now).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ws::WsEvent;
    #[test]
    fn device_signals_require_a_selected_chat_and_the_current_membership() {
        let access = Access {
            device: "app".into(),
            chats: [("live".into(), (1, Some(3))), ("waiting".into(), (2, None))].into(),
        };
        let welcome = |group: &str, device: &str, epoch| WsEvent::E2eeWelcome {
            id: 5,
            group: group.into(),
            device_id: device.into(),
            username: "a".into(),
            epoch,
        };
        assert!(access.signal(&welcome("live", "app", 3)));
        assert!(!access.signal(&welcome("live", "other", 3)));
        assert!(!access.signal(&welcome("live", "app", 1)));
        assert!(!access.signal(&welcome("other", "app", 3)));
        assert!(!access.signal(&welcome("waiting", "app", 3)));
        let handshake = |group: &str, epoch| WsEvent::E2eeHandshake {
            group: group.into(),
            epoch,
            id: 2,
            kind: "commit".into(),
            bytes: 1,
            data: None,
            users: vec![],
        };
        assert!(access.signal(&handshake("live", 4)));
        assert!(!access.signal(&handshake("live", 2)));
        assert!(!access.signal(&handshake("waiting", 4)));
        assert!(!access.signal(&handshake("other", 4)));
        for device in ["app", "second"] {
            assert_eq!(
                access.signal(&WsEvent::E2eeKeypackagesLow {
                    device_id: device.into(),
                    count: 1,
                    username: "a".into()
                }),
                device == "app"
            );
        }
        assert!(!access.signal(&WsEvent::E2eeIdentity {
            username: "a".into(),
            identity_seq: 7,
            peers: vec![]
        }));
    }
}
