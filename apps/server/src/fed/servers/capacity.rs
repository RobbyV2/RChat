//! Limits charged after federation authentication. The core meters the
//! issuing host. These counters protect individual members, joins and rooms.

use std::{sync::LazyLock, time::Duration};

use axum::http::StatusCode;
use rchat_fed::{call::Origin, registry::budget_domain};
use rchat_settings::items;
use sqlx::AnyConnection;

use crate::{
    api::ApiError,
    db::{self, Db},
    limits::{bucket::Policy, shared::Rate},
    state::AppState,
};

static RELAY: LazyLock<Rate> = LazyLock::new(|| Rate::new("fed_server_relay", 100_000));
static JOINS: LazyLock<Rate> = LazyLock::new(|| Rate::new("fed_server_joins", 100_000));
static EVENTS: LazyLock<Rate> = LazyLock::new(|| Rate::new("fed_room_events", 50_000));
static PAGES: LazyLock<Rate> = LazyLock::new(|| Rate::new("fed_room_pages", 50_000));

fn minute(limit: u32) -> Policy {
    Policy::Window {
        limit,
        window: Duration::from_secs(60),
    }
}

fn retry(wait: Duration) -> u64 {
    wait.as_secs()
        .saturating_add(u64::from(wait.subsec_nanos() > 0))
        .max(1)
}

fn limited(wait: Duration) -> ApiError {
    ApiError::rate("Too many requests. Try again later.", Some(retry(wait)))
}

/// Both file and message calls spend the same remote member's allowance.
/// The caller supplies the qualified member key or the local account uid key.
pub(super) async fn relay(state: &AppState, key: String) -> Result<(), ApiError> {
    RELAY
        .take(
            state,
            &key,
            minute(state.limits.fed_relay_calls_per_account_minute),
            1.0,
        )
        .await
        .map_err(limited)
}

/// Charge attempts across copies. A full domain is a shared refusal and
/// must never tell a peer that it exhausted its own allowance.
pub(super) async fn join(state: &AppState, host: &str, server: &str) -> Result<(), ApiError> {
    let hour = |limit| Policy::Window {
        limit,
        window: Duration::from_secs(3600),
    };
    let max = state.limits.fed_server_joins_per_host_hour;
    JOINS
        .take(state, &format!("host\n{host}"), hour(max), 1.0)
        .await
        .map_err(limited)?;
    let cold = budget_domain(host, true) == budget_domain(host, false)
        || crate::fed::lookup::cold_host(state, host).await?;
    let domain = budget_domain(host, cold);
    JOINS
        .take(
            state,
            &format!("domain\n{domain}"),
            hour(max.saturating_mul(4)),
            1.0,
        )
        .await
        .map_err(|wait| super::refusal("busy", Some(retry(wait))))?;
    JOINS
        .take(
            state,
            &format!("server\n{host}\n{server}"),
            hour(state.limits.fed_server_joins_per_server_host_hour),
            1.0,
        )
        .await
        .map_err(limited)
}

fn partner(peer: &Origin, room: &[u8]) -> String {
    format!("{}\n{}", peer.authority(), hex::encode(room))
}

/// Push and Want share one event budget. Even an empty batch costs one.
pub(crate) async fn room_events(
    state: &AppState,
    peer: &Origin,
    room: &[u8],
    count: usize,
) -> Result<(), ApiError> {
    let limit = state.limits.fed_room_events_per_minute;
    let cost = u32::try_from(count).unwrap_or(u32::MAX).max(1);
    if cost > limit {
        return Err(ApiError::rate(
            "Too many room events in one request.",
            Some(60),
        ));
    }
    EVENTS
        .take(state, &partner(peer, room), minute(limit), f64::from(cost))
        .await
        .map_err(limited)
}

/// A history page consumes one page even when it contains no messages.
pub(crate) async fn room_page(
    state: &AppState,
    peer: &Origin,
    room: &[u8],
) -> Result<(), ApiError> {
    PAGES
        .take(
            state,
            &partner(peer, room),
            minute(state.limits.fed_room_content_pages_per_minute),
            1.0,
        )
        .await
        .map_err(limited)
}

/// Check the instance-wide shared content quota inside the caller's write
/// transaction. Pass the bytes about to be inserted, or zero after binding a
/// file. A parked event keeps its file while its message is absent. Charge
/// each stored file once until it expires or loses its last event binding.
pub(crate) async fn room_store(
    state: &AppState,
    tx: &mut AnyConnection,
    extra_bytes: usize,
) -> Result<(), ApiError> {
    let max = u64::from(state.limits.fed_shared_store_gib) << 30;
    if max == 0 {
        return Ok(());
    }
    let full = || {
        ApiError::capacity(
            StatusCode::SERVICE_UNAVAILABLE,
            "Shared server storage is full.",
            &items::FED_SHARED_STORE_GIB,
            None,
        )
    };
    let remaining = max.checked_sub(extra_bytes as u64).ok_or_else(full)?;
    // SQLite's begin_write reserves the writer up front. Different servers
    // can write concurrently on Postgres, so a server lock alone won't do.
    if tx.backend_name() == "PostgreSQL" {
        db::media::lock_budget(tx, "fed shared content and files").await?;
    }
    let used: i64 = sqlx::query_scalar(
        "SELECT CAST(
            (SELECT COALESCE(SUM(CAST(LENGTH(wire) AS BIGINT) + COALESCE(LENGTH(record),0)),0)
             FROM fed_room_log WHERE layer='c')
            + (SELECT COALESCE(SUM(f.size),0) FROM media f WHERE EXISTS(
                SELECT 1 FROM fed_room_files a WHERE a.media=f.id))
         AS BIGINT)",
    )
    .fetch_one(tx)
    .await?;
    if u64::try_from(used).map_err(ApiError::internal)? > remaining {
        return Err(full());
    }
    Ok(())
}

const DAY: i64 = 86_400;

/// Retain bans until dismissal or an unban. A former member's holder tag
/// may still be needed to send the unban to the right admission.
pub(super) async fn sweep(db: &Db, now: i64) -> sqlx::Result<()> {
    db::delete_batched(
        db,
        "DELETE FROM fed_joined WHERE state IN ('left','removed','refused') AND updated_at<$1
         AND (username,host,server) IN (
            SELECT username,host,server FROM fed_joined
            WHERE state IN ('left','removed','refused') AND updated_at<$1 LIMIT $2)",
        now.saturating_sub(30 * DAY),
    )
    .await?;
    // Only a read position from the same admission and thread covers a ping.
    db::delete_batched(
        db,
        "DELETE FROM fed_channel_activity WHERE (username,host,channel,generation,message) IN (
            SELECT a.username,a.host,a.channel,a.generation,a.message FROM fed_channel_activity a
            WHERE a.mention<>0 AND a.received_at<$1 AND (
                (a.thread_root_id IS NULL AND EXISTS(
                  SELECT 1 FROM fed_channel_reads r WHERE r.username=a.username AND r.host=a.host
                    AND r.channel=a.channel AND r.generation=a.generation AND r.through>=a.message))
                OR EXISTS(
                  SELECT 1 FROM fed_thread_reads t WHERE t.username=a.username AND t.host=a.host
                    AND t.channel=a.channel AND t.generation=a.generation AND t.root=a.thread_root_id
                    AND t.through>=a.message))
            LIMIT $2)",
        now.saturating_sub(90 * DAY),
    )
    .await?;
    // A concurrent join refreshes last_seen in the membership transaction.
    // Skip this second's arrivals and match the selected timestamp again
    // when Postgres waits for a join that already owns the person row.
    db::delete_batched(
        db,
        "DELETE FROM fed_people WHERE (name,last_seen) IN (
            SELECT p.name,p.last_seen FROM fed_people p
            WHERE p.last_seen<$1
              AND NOT EXISTS(SELECT 1 FROM members m WHERE m.username=p.name)
              AND NOT EXISTS(SELECT 1 FROM messages m WHERE m.author=p.name AND m.created_at>=$1-180*86400)
              AND NOT EXISTS(SELECT 1 FROM messages m WHERE m.fwd_author=p.name AND m.created_at>=$1-180*86400)
              AND p.name NOT IN (SELECT member FROM fed_room_identities)
              AND p.name NOT IN (SELECT username FROM server_bans)
            LIMIT $2)",
        now,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, each_db, skip, temp_state};
    use crate::fed::peers;
    use crate::limits::Limits;
    use rchat_wire::ReasonKind;
    use std::sync::Arc;

    fn rate(err: ApiError) {
        assert_eq!(err.status(), StatusCode::TOO_MANY_REQUESTS);
        let reason = err.reason().unwrap();
        assert_eq!(reason.kind, ReasonKind::Rate);
        assert!(reason.retry_after.is_some_and(|seconds| seconds > 0));
    }

    #[tokio::test]
    async fn partner_budgets_count_items_and_pages_separately() {
        let (state, path) = temp_state("fed_room_rates").await;
        let state = state.with_limits(Arc::new(Limits {
            fed_room_events_per_minute: 100,
            fed_room_content_pages_per_minute: 1,
            ..Limits::default()
        }));
        let a = peers::origin("partner.example").unwrap();
        let b = peers::origin("partner.example:8443").unwrap();
        rate(room_events(&state, &a, b"r", 101).await.unwrap_err());
        room_events(&state, &a, b"r", 99).await.unwrap();
        room_events(&state, &a, b"r", 0).await.unwrap();
        rate(room_events(&state, &a, b"r", 1).await.unwrap_err());
        room_page(&state, &a, b"r").await.unwrap();
        rate(room_page(&state, &a, b"r").await.unwrap_err());
        for (peer, room) in [(&a, b"s"), (&b, b"r")] {
            room_events(&state, peer, room, 100).await.unwrap();
            room_page(&state, peer, room).await.unwrap();
        }
        skip(Duration::from_secs(60)).await;
        room_events(&state, &a, b"r", 100).await.unwrap();
        room_page(&state, &a, b"r").await.unwrap();
        done(state, path).await;
    }

    #[tokio::test]
    async fn relays_isolate_members_and_shared_join_exhaustion_returns_busy() {
        let (state, path) = temp_state("fed_join_rates").await;
        let state = state.with_limits(Arc::new(Limits {
            fed_server_joins_per_host_hour: 2,
            fed_server_joins_per_server_host_hour: 1,
            fed_relay_calls_per_account_minute: 10,
            ..Limits::default()
        }));
        let key = "member\nalice@a.example.org";
        for _ in 0..10 {
            relay(&state, key.into()).await.unwrap();
        }
        rate(relay(&state, key.into()).await.unwrap_err());
        relay(&state, "member\nalice@b.example.org".into())
            .await
            .unwrap();
        relay(&state, "account\n17".into()).await.unwrap();

        join(&state, "a.example.org", "one").await.unwrap();
        rate(join(&state, "a.example.org", "one").await.unwrap_err());
        rate(join(&state, "a.example.org", "two").await.unwrap_err());
        for host in ["b.example.org", "c.example.org", "d.example.org"] {
            join(&state, host, "one").await.unwrap();
            join(&state, host, "two").await.unwrap();
        }
        let err = join(&state, "e.example.org", "one").await.unwrap_err();
        assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.reason().unwrap().kind, ReasonKind::Busy);
        assert!(err.reason().unwrap().retry_after.is_some());
        join(&state, "a.example.net", "one").await.unwrap();
        done(state, path).await;
    }

    async fn room(db: &Db) {
        sqlx::query(
            "INSERT INTO fed_rooms(room,server,home,original,host,owner_ik,state,checkpoint,created_at)
             VALUES('r','rchat','home.example','rchat','peer.example','owner','live',$1,1)",
        )
        .bind(Vec::<u8>::new())
        .execute(db)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn shared_bytes_count_log_records_and_each_attached_file_once_in_the_write() {
        for (state, temp) in each_db("fed_shared_store").await {
            let db = &state.db;
            room(db).await;
            let capped = state.clone().with_limits(Arc::new(Limits {
                fed_shared_store_gib: 1,
                ..Limits::default()
            }));
            let mut tx = db::begin_write(db).await.unwrap();
            let gib = 1_i64 << 30;
            sqlx::query(
                "INSERT INTO media(id,filename,mime,size,uploaded_at)
                VALUES('m','test.txt','text/plain',$1,1)",
            )
            .bind(gib - 8)
            .execute(&mut *tx)
            .await
            .unwrap();
            for seq in [1_i64, 2] {
                let message: i64 = sqlx::query_scalar(
                    "INSERT INTO messages(author,content,media_id,created_at)
                     VALUES('a','text','m',1) RETURNING id",
                )
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                let event = format!("e{seq}");
                sqlx::query("INSERT INTO fed_room_log(room,event,layer,record,wire,author,dev,seq,message,local_event)
                    VALUES('r',$1,'c',$2,$3,'a','d',$4,$5,1)")
                    .bind(&event).bind(vec![1_u8]).bind(vec![2_u8;3]).bind(seq).bind(message)
                    .execute(&mut *tx).await.unwrap();
                sqlx::query(
                    "INSERT INTO fed_room_files(room,event,message,sha256,media)
                    VALUES('r',$1,$2,'digest','m')",
                )
                .bind(&event)
                .bind(message)
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            room_store(&capped, &mut tx, 0).await.unwrap();
            let err = room_store(&capped, &mut tx, 1).await.unwrap_err();
            let reason = err.reason().unwrap();
            assert_eq!(reason.kind, ReasonKind::Capacity);
            assert_eq!(reason.control.as_deref(), Some("fed_shared_store_gib"));
            room_store(&state, &mut tx, usize::MAX).await.unwrap();
            // Check an already bound file even when no extra bytes are
            // requested. Hiding and parking its messages free no storage.
            sqlx::query("UPDATE media SET size=size+1 WHERE id='m'")
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("UPDATE messages SET media_removed=1 WHERE media_id='m'")
                .execute(&mut *tx)
                .await
                .unwrap();
            let hidden = room_store(&capped, &mut tx, 0).await.unwrap_err();
            assert_eq!(hidden.reason().unwrap().kind, ReasonKind::Capacity);
            sqlx::query("DELETE FROM messages WHERE media_id='m'")
                .execute(&mut *tx)
                .await
                .unwrap();
            let parked = room_store(&capped, &mut tx, 0).await.unwrap_err();
            assert_eq!(parked.reason().unwrap().kind, ReasonKind::Capacity);
            sqlx::query("DELETE FROM media WHERE id='m'")
                .execute(&mut *tx)
                .await
                .unwrap();
            room_store(&capped, &mut tx, (gib - 8) as usize)
                .await
                .unwrap();
            tx.rollback().await.unwrap();
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn sweep_keeps_bans_unread_mentions_and_referenced_people() {
        for (state, temp) in each_db("fed_capacity_sweep").await {
            let db = &state.db;
            let now = 200 * DAY;
            db::NewUser::plain("alice").add(db).await;
            room(db).await;
            for status in ["active", "joining", "banned", "left", "removed", "refused"] {
                sqlx::query("INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at,generation)
                    VALUES('alice','peer.example',$1,$1,1,1,1)")
                    .bind(status).execute(db).await.unwrap();
            }
            sqlx::query(
                "INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at)
                 VALUES('alice','peer.example','at-edge','left',1,$1)",
            )
            .bind(now - 30 * DAY)
            .execute(db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO fed_joined_channels(username,host,server,channel)
                VALUES('alice','peer.example','active',7)",
            )
            .execute(db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO fed_channel_reads(username,host,channel,generation,through)
                VALUES('alice','peer.example',7,1,7)",
            )
            .execute(db)
            .await
            .unwrap();
            sqlx::query("INSERT INTO fed_thread_reads(username,host,channel,generation,root,through,touched_at)
                VALUES('alice','peer.example',7,1,10,14,1)").execute(db).await.unwrap();
            sqlx::query("INSERT INTO fed_channel_activity(username,host,channel,generation,message,mention,received_at,thread_root_id)
                VALUES('alice','peer.example',7,1,1,1,1,NULL),('alice','peer.example',7,1,2,1,$1,NULL),
                      ('alice','peer.example',7,2,3,1,1,NULL),('alice','peer.example',7,1,8,1,1,NULL),
                      ('alice','peer.example',7,1,11,1,1,9),('alice','peer.example',7,1,12,1,1,10),
                      ('alice','peer.example',7,1,15,1,1,10)")
                .bind(now-90*DAY).execute(db).await.unwrap();
            for name in [
                "gone", "old", "recent", "forward", "member", "room", "ban", "new",
            ] {
                sqlx::query("INSERT INTO fed_people(name,host,username,display_name,profile_at,first_seen,last_seen)
                    VALUES($1,'peer.example',$2,$2,1,1,1)")
                    .bind(format!("{name}@peer.example")).bind(name).execute(db).await.unwrap();
            }
            sqlx::query("UPDATE fed_people SET last_seen=$1 WHERE username='new'")
                .bind(now)
                .execute(db)
                .await
                .unwrap();
            sqlx::query("INSERT INTO members(server,username,joined_at) VALUES('rchat','member@peer.example',1)")
                .execute(db).await.unwrap();
            sqlx::query("INSERT INTO server_bans(server,username,created_at) VALUES('rchat','ban@peer.example',1)")
                .execute(db).await.unwrap();
            sqlx::query(
                "INSERT INTO fed_room_identities(room,ik,dk,member,door)
                VALUES('r','i','d','room@peer.example','peer.example')",
            )
            .execute(db)
            .await
            .unwrap();
            sqlx::query("INSERT INTO messages(author,content,created_at,fwd_author)
                VALUES('old@peer.example','old',1,NULL),('recent@peer.example','present',$1,'forward@peer.example')")
                .bind(now-180*DAY).execute(db).await.unwrap();
            for _ in 0..2 {
                sweep(db, now).await.unwrap();
            }
            let seats: Vec<String> =
                sqlx::query_scalar("SELECT state FROM fed_joined ORDER BY state")
                    .fetch_all(db)
                    .await
                    .unwrap();
            assert_eq!(seats, ["active", "banned", "joining", "left"]);
            let activity: Vec<i64> =
                sqlx::query_scalar("SELECT message FROM fed_channel_activity ORDER BY message")
                    .fetch_all(db)
                    .await
                    .unwrap();
            assert_eq!(activity, [2, 3, 8, 11, 15]);
            let people: Vec<String> =
                sqlx::query_scalar("SELECT username FROM fed_people ORDER BY username")
                    .fetch_all(db)
                    .await
                    .unwrap();
            assert_eq!(
                people,
                ["ban", "forward", "member", "new", "recent", "room"]
            );
            temp.done(state).await;
        }
    }
}
