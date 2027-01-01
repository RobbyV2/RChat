//! Membership changes survive an outage. Keep the latest change per seat
//! and separate activity jobs per message. Workers claim them before I/O.
use super::*;
use pb::{NoticeKind, NoticeRequest, NoticeResponse};

pub(super) async fn cancel(
    conn: &mut AnyConnection,
    host: &str,
    user: &str,
    server: &str,
    method: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM fed_server_outbox WHERE host=$1 AND username=$2 AND server=$3 AND method=$4",
    )
    .bind(host)
    .bind(user)
    .bind(server)
    .bind(method)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn enqueue(
    conn: &mut AnyConnection,
    host: &str,
    user: &str,
    server: &str,
    method: &str,
    body: Vec<u8>,
    now: i64,
) -> sqlx::Result<i64> {
    // A replacement gets its own id so an earlier worker cannot acknowledge it.
    cancel(conn, host, user, server, method).await?;
    sqlx::query_scalar(
        "INSERT INTO fed_server_outbox(host,username,server,method,body,next_at,expires_at)
         VALUES($1,$2,$3,$4,$5,$6,$7) RETURNING id",
    )
    .bind(host)
    .bind(user)
    .bind(server)
    .bind(method)
    .bind(body)
    .bind(now)
    .bind(now + 7 * 86400)
    .fetch_one(conn)
    .await
}

pub(crate) async fn changed(
    conn: &mut AnyConnection,
    server: &str,
    name: &str,
    kind: NoticeKind,
    now: i64,
) -> sqlx::Result<()> {
    if matches!(kind, NoticeKind::Unspecified | NoticeKind::Ping) {
        return Ok(());
    }
    // An unban dismisses a departed seat. Do not notify a replacement
    // membership, even while the new member is waiting to join.
    let person: Option<(String, String)> = sqlx::query_as(
        "SELECT host,username FROM fed_people WHERE name=$1 AND gone_at IS NULL
         AND NOT EXISTS(SELECT 1 FROM users WHERE username=$1)
         AND NOT EXISTS(SELECT 1 FROM fed_rooms WHERE server=$3 AND home=host)
         AND ($2=0 OR NOT EXISTS(SELECT 1 FROM members WHERE server=$3 AND username=$1))",
    )
    .bind(name)
    .bind(i64::from(kind == NoticeKind::Unbanned))
    .bind(server)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((host, username)) = person {
        // Freeze the tag in the same transaction as the removal. Looking
        // it up during a retry could address the member's next admission.
        let tag = notices::holder_tag(conn, server, name).await?;
        let notice = NoticeRequest {
            username: username.clone(),
            server: server.into(),
            kind: kind as i32,
            detail: tag.unwrap_or_default().into_bytes(),
        };
        enqueue(
            conn,
            &host,
            &username,
            server,
            NOTICE,
            notice.encode_to_vec(),
            now,
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn server_deleted(
    conn: &mut AnyConnection,
    server: &str,
    now: i64,
) -> sqlx::Result<()> {
    let mut after = String::new();
    loop {
        let names:Vec<String>=sqlx::query_scalar("SELECT m.username FROM members m JOIN fed_people p ON m.username=p.name WHERE m.server=$1 AND m.username>$2 ORDER BY m.username LIMIT 100")
            .bind(server).bind(&after).fetch_all(&mut *conn).await?;
        for name in &names {
            changed(conn, server, name, NoticeKind::ServerDeleted, now).await?;
        }
        if names.len() < 100 {
            break;
        }
        after = names.last().expect("full page").clone();
    }
    Ok(())
}

pub(crate) async fn account_deleted(
    conn: &mut AnyConnection,
    user: &str,
    now: i64,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM fed_server_outbox WHERE username=$1 AND method=$2")
        .bind(user)
        .bind(people::METHOD)
        .execute(&mut *conn)
        .await?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT host,server FROM fed_joined WHERE username=$1 AND state IN ('joining','active')",
    )
    .bind(user)
    .fetch_all(&mut *conn)
    .await?;
    for (host, server) in rows {
        crate::fed::rooms::detach(conn, &host, &server, user).await?;
        let leave = LeaveRequest {
            username: user.into(),
            server: server.clone(),
            deleted: true,
        };
        enqueue(
            conn,
            &host,
            user,
            &server,
            LEAVE,
            leave.encode_to_vec(),
            now,
        )
        .await?;
    }
    sqlx::query("DELETE FROM fed_joined WHERE username=$1")
        .bind(user)
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn deliver(state: &AppState, only: Option<i64>) -> sqlx::Result<bool> {
    let now = state.clock.unix();
    let distributed = if only.is_none() {
        super::activity::distribute(state).await?
    } else {
        false
    };
    let row=sqlx::query(
        "UPDATE fed_server_outbox SET attempts=attempts+1,next_at=$2
         WHERE next_at<=$1 AND id=(SELECT id FROM fed_server_outbox WHERE next_at<=$1 AND expires_at>$1
            AND ($3=0 OR id=$3) ORDER BY next_at,id LIMIT 1)
         RETURNING id,host,username,method,body,attempts",
    ).bind(now).bind(now+90).bind(only.unwrap_or(0)).fetch_optional(&state.db).await?;
    let Some(row) = row else {
        return Ok(distributed);
    };
    let host: String = row.try_get("host")?;
    let method: String = row.try_get("method")?;
    let id: i64 = row.try_get("id")?;
    let attempts: i64 = row.try_get("attempts")?;
    let mut next = now + (30_i64 << attempts.clamp(0, 7)).min(3600);
    let mut body: Vec<u8> = row.try_get("body")?;
    // Activity has its own queue namespace, but uses the same signed
    // method and directional policy as other holder-to-member notices.
    let activity = method == "activity";
    let wire = if activity { NOTICE } else { method.as_str() };
    let mut done = activity && !super::activity::pending(state, &host, &body).await?;
    if !done
        && matches!(wire, LEAVE | NOTICE | people::METHOD)
        && let Some(origin) = peers::origin(&host)
        && permitted(&state.db, &origin, wire, Dir::Out).await.is_ok()
    {
        if wire == people::METHOD {
            let username: String = row.try_get("username")?;
            let Some(update) = people::refresh(state, &username, &host, &body).await? else {
                sqlx::query("DELETE FROM fed_server_outbox WHERE id=$1")
                    .bind(id)
                    .execute(&state.db)
                    .await?;
                return Ok(true);
            };
            body = update;
        }
        match outgoing::call(state, &origin, wire, body, 1024).await {
            Ok(raw) => {
                done = match wire {
                    LEAVE => pb::decode::<LeaveResponse>(&raw, 1024).is_ok(),
                    people::METHOD => pb::decode::<pb::PeopleResponse>(&raw, 1024).is_ok(),
                    _ => pb::decode::<NoticeResponse>(&raw, 1024).is_ok(),
                }
            }
            Err(e) => next = next.max(e.until.unwrap_or(0)),
        }
    }
    if done {
        sqlx::query("DELETE FROM fed_server_outbox WHERE id=$1")
            .bind(id)
            .execute(&state.db)
            .await?;
    } else {
        sqlx::query("UPDATE fed_server_outbox SET next_at=$2 WHERE id=$1")
            .bind(id)
            .bind(next)
            .execute(&state.db)
            .await?;
    }
    Ok(true)
}

pub(crate) async fn sweep(state: &AppState) -> sqlx::Result<()> {
    let now = state.clock.unix();
    files::sweep(&state.db, now).await?;
    super::capacity::sweep(&state.db, now).await?;
    super::activity::sweep(&state.db, now).await?;
    for (sql, cutoff) in [
        ("DELETE FROM fed_server_outbox WHERE expires_at<=$1", now),
        ("DELETE FROM fed_relay_once WHERE expires_at<=$1", now),
        (
            "DELETE FROM fed_seen_messages WHERE seen_at<$1",
            now - 86400,
        ),
        (
            "UPDATE fed_joined SET state='refused',reason='unreachable' WHERE state='joining' AND updated_at<$1",
            now - 30,
        ),
    ] {
        sqlx::query(sql).bind(cutoff).execute(&state.db).await?;
    }
    Ok(())
}

async fn apply(state: &AppState, peer: &Peer, request: NoticeRequest) -> Result<(), ApiError> {
    permitted(&state.db, &peer.0, NOTICE, Dir::In).await?;
    let host = peer.0.authority();
    let change = match request.kind() {
        NoticeKind::Removed => Some(("removed", "removed")),
        NoticeKind::Banned => Some(("banned", "banned")),
        NoticeKind::HostBanned => Some(("banned", "host_banned")),
        NoticeKind::ServerDeleted => Some(("removed", "server_deleted")),
        NoticeKind::Unbanned => None,
        NoticeKind::Ping => return super::activity::notice(state, peer, request).await,
        NoticeKind::Unspecified => return Ok(()),
    };
    let mut tx = db::begin_write(&state.db).await?;
    let Some(generation) = notices::recipient(&mut tx, host, &request).await? else {
        return Ok(());
    };
    let changed = if let Some((new_state, reason)) = change {
        sqlx::query(
            "UPDATE fed_joined SET state=$5,reason=$6,updated_at=$7
             WHERE username=$1 AND host=$2 AND server=$3 AND generation=$4
               AND state IN ('active','removed','banned')
               AND (state<>$5 OR COALESCE(reason,'')<>$6)",
        )
        .bind(&request.username)
        .bind(host)
        .bind(&request.server)
        .bind(generation)
        .bind(new_state)
        .bind(reason)
        .bind(state.clock.unix())
        .execute(&mut *tx)
        .await?
    } else {
        // An unban can supersede a queued ban before the first delivery.
        // The same tagged seat has ended in that case too. Legacy notices
        // can only dismiss an already recorded ban.
        sqlx::query(
            "DELETE FROM fed_joined WHERE username=$1 AND host=$2 AND server=$3
             AND generation=$4 AND (state='banned' OR (state='active' AND $5=1))",
        )
        .bind(&request.username)
        .bind(host)
        .bind(&request.server)
        .bind(generation)
        .bind(i64::from(!request.detail.is_empty()))
        .execute(&mut *tx)
        .await?
    };
    let n = changed.rows_affected();
    if n != 0 {
        crate::fed::rooms::detach(&mut tx, host, &request.server, &request.username).await?;
        sqlx::query("DELETE FROM fed_joined_channels WHERE username=$1 AND host=$2 AND server=$3")
            .bind(&request.username)
            .bind(host)
            .bind(&request.server)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    if n != 0 {
        stream::membership_changed(state, host, &request.username);
    }
    Ok(())
}

pub(super) async fn notice(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (peer, request) = match authenticate::<NoticeRequest>(&state, &headers, &body, NOTICE).await
    {
        Ok(v) => v,
        Err(response) => return response,
    };
    match apply(&state, &peer, request).await {
        Ok(()) => proto(NoticeResponse {}),
        Err(e) => e.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, site_sets, temp_state};

    const HOST: &str = "holder.example";
    const OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const CURRENT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn notice_for(kind: NoticeKind, tag: &str) -> NoticeRequest {
        NoticeRequest {
            username: "alice".into(),
            server: "club".into(),
            kind: kind as i32,
            detail: tag.as_bytes().to_vec(),
        }
    }

    async fn seat(db: &Db, generation: i64, tag: Option<&str>) {
        let mut tx = db::begin_write(db).await.unwrap();
        sqlx::query(
            "INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at,generation)
            VALUES('alice',$1,'club','active',1,1,$2) ON CONFLICT(username,host,server)
            DO UPDATE SET state='active',generation=excluded.generation,reason=NULL",
        )
        .bind(HOST)
        .bind(generation)
        .execute(&mut *tx)
        .await
        .unwrap();
        notices::remember(&mut tx, "alice", HOST, "club", generation, tag)
            .await
            .unwrap();
        sqlx::query("INSERT INTO fed_joined_channels(username,host,server,channel) VALUES('alice',$1,'club',7)")
            .bind(HOST).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn current(db: &Db) -> Option<(String, i64)> {
        sqlx::query_as("SELECT state,(SELECT COUNT(*) FROM fed_joined_channels) FROM fed_joined WHERE username='alice'")
            .fetch_optional(db).await.unwrap()
    }

    #[tokio::test]
    async fn only_the_confirmed_generation_can_remove_ban_or_unban() {
        let (state, path) = temp_state("notice_generation").await;
        site_sets(
            &state,
            serde_json::json!({"fed":true,"fed_servers_out":"any"}),
        )
        .await;
        db::NewUser::plain("alice").add(&state.db).await;
        let peer = Peer(peers::origin(HOST).unwrap());
        sqlx::query(
            "INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at,generation)
            VALUES('alice',$1,'club','joining',1,1,12)",
        )
        .bind(HOST)
        .execute(&state.db)
        .await
        .unwrap();
        let e = apply(&state, &peer, notice_for(NoticeKind::Removed, OLD))
            .await
            .unwrap_err();
        assert_eq!(e.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(e.reason().unwrap().retry_after, Some(1));
        assert_eq!(current(&state.db).await, Some(("joining".into(), 0)));
        seat(&state.db, 12, Some(OLD)).await;
        apply(&state, &peer, notice_for(NoticeKind::Removed, OLD))
            .await
            .unwrap();
        assert_eq!(current(&state.db).await, Some(("removed".into(), 0)));
        seat(&state.db, 13, Some(CURRENT)).await;
        for kind in [
            NoticeKind::Removed,
            NoticeKind::Banned,
            NoticeKind::HostBanned,
            NoticeKind::ServerDeleted,
            NoticeKind::Unbanned,
        ] {
            for tag in [OLD, "", "malformed"] {
                apply(&state, &peer, notice_for(kind, tag)).await.unwrap();
            }
        }
        assert_eq!(current(&state.db).await, Some(("active".into(), 1)));
        apply(&state, &peer, notice_for(NoticeKind::HostBanned, CURRENT))
            .await
            .unwrap();
        apply(&state, &peer, notice_for(NoticeKind::Unbanned, OLD))
            .await
            .unwrap();
        assert_eq!(current(&state.db).await, Some(("banned".into(), 0)));
        apply(&state, &peer, notice_for(NoticeKind::Unbanned, CURRENT))
            .await
            .unwrap();
        assert_eq!(current(&state.db).await, None);
        // A legacy peer supplies no tag. Its old notices work only until
        // the next tagged admission, and cannot be used to send activity.
        seat(&state.db, 14, None).await;
        apply(&state, &peer, notice_for(NoticeKind::Banned, CURRENT))
            .await
            .unwrap();
        assert_eq!(current(&state.db).await, Some(("active".into(), 1)));
        apply(&state, &peer, notice_for(NoticeKind::ServerDeleted, ""))
            .await
            .unwrap();
        assert_eq!(current(&state.db).await, Some(("removed".into(), 0)));
        seat(&state.db, 15, Some(CURRENT)).await;
        // Unban can replace its pending ban while the member site is down.
        apply(&state, &peer, notice_for(NoticeKind::Unbanned, CURRENT))
            .await
            .unwrap();
        assert_eq!(current(&state.db).await, None);
        done(state, path).await;
    }

    #[tokio::test]
    async fn profile_delivery_retries_account_read_errors_and_discards_denials() {
        let (state, path) = temp_state("profile_delivery").await;
        let state = state.with_clock(crate::clock::Clock::fixed(1000));
        site_sets(
            &state,
            serde_json::json!({"fed":true,"fed_servers_out":"any"}),
        )
        .await;
        let db = &state.db;
        db::NewUser::plain("alice").add(db).await;
        seat(db, 1, Some(CURRENT)).await;
        people::changed(
            &mut db.acquire().await.unwrap(),
            "alice",
            state.clock.unix(),
        )
        .await
        .unwrap();
        let id: i64 = sqlx::query_scalar("SELECT id FROM fed_server_outbox WHERE method=$1")
            .bind(people::METHOD)
            .fetch_one(db)
            .await
            .unwrap();
        // SQLite returns a blob where the policy lookup expects text.
        sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,'join_remote_servers',X'FF',1 FROM users WHERE username='alice'")
            .execute(db).await.unwrap();
        assert!(Box::pin(deliver(&state, Some(id))).await.is_err());
        let retry: i64 = sqlx::query_scalar("SELECT next_at FROM fed_server_outbox WHERE id=$1")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap();
        assert!(retry > state.clock.unix());
        sqlx::query("UPDATE user_policy SET value='false' WHERE key='join_remote_servers'")
            .execute(db)
            .await
            .unwrap();
        state.clock.set(retry);
        assert!(Box::pin(deliver(&state, Some(id))).await.unwrap());
        assert!(
            sqlx::query("SELECT 1 FROM fed_server_outbox WHERE id=$1")
                .bind(id)
                .fetch_optional(db)
                .await
                .unwrap()
                .is_none()
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_targeted_delivery_prunes_invalid_activity_without_distributing_other_posts() {
        let (state, path) = temp_state("notice_delivery").await;
        let now = state.clock.unix();
        let mut tx = db::begin_write(&state.db).await.unwrap();
        sqlx::query("INSERT INTO fed_channel_posts(message,channel,server,expires_at) VALUES(999,2,'club',$1)")
            .bind(now+3600).execute(&mut *tx).await.unwrap();
        let id = enqueue(&mut tx, HOST, "alice", "2/777", "activity", vec![], now)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(Box::pin(deliver(&state, Some(id))).await.unwrap());
        assert!(
            sqlx::query("SELECT 1 FROM fed_server_outbox WHERE id=$1")
                .bind(id)
                .fetch_optional(&state.db)
                .await
                .unwrap()
                .is_none()
        );
        // Distribution alone counts as work even if the post was deleted
        // before any per-member jobs could be created.
        assert!(Box::pin(deliver(&state, None)).await.unwrap());
        assert!(!Box::pin(deliver(&state, None)).await.unwrap());
        done(state, path).await;
    }
}
