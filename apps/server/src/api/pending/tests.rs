use axum::http::StatusCode;

use super::*;
use crate::api::test_util::each_db;
use crate::db::Db;
use crate::state::AppState;

const T: i64 = 1_000_000;

async fn alice(db: &Db) -> i64 {
    crate::db::NewUser::plain("alice").add(db).await;
    crate::db::get_user(db, "alice")
        .await
        .expect("load")
        .expect("alice")
        .uid
}

async fn put_one(state: &AppState, kind: Kind, uid: i64, data: &str, now: i64) -> Made {
    let sealer = Sealer::of(&state.db).await.expect("sealer");
    let mut conn = state.db.acquire().await.expect("conn");
    end_all(&mut conn, kind, uid).await.expect("end");
    put(&mut conn, &sealer, kind, uid, data, now, 0)
        .await
        .expect("put")
}

async fn take_one(
    state: &AppState,
    kind: Kind,
    uid: i64,
    handle: &str,
    now: i64,
) -> Result<Taken, ApiError> {
    let ring = crate::db::ring(&state.db);
    let mut conn = state.db.acquire().await.expect("conn");
    take(&mut conn, &ring, kind, uid, handle, now).await
}

fn is_expired(answer: Result<Taken, ApiError>) -> bool {
    match answer {
        Ok(_) => false,
        Err(e) => {
            e.status() == StatusCode::BAD_REQUEST && e.error() == "Sign-in expired. Try again"
        }
    }
}

async fn rows(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM auth_pending")
        .fetch_one(db)
        .await
        .expect("count")
}

#[tokio::test]
async fn a_step_opens_once_for_its_own_account_and_kind() {
    for (state, temp) in each_db("pending_once").await {
        let uid = alice(&state.db).await;
        let made = put_one(&state, Kind::TotpEnrol, uid, "the first proof", T).await;
        assert!(made.handle.starts_with("rcs_"));
        assert_eq!(made.expires_at, T + 600);
        let stored: Vec<u8> = sqlx::query_scalar("SELECT data_sealed FROM auth_pending")
            .fetch_one(&state.db)
            .await
            .expect("row");
        assert!(
            !String::from_utf8_lossy(&stored).contains("the first proof"),
            "kept only sealed"
        );
        assert!(is_expired(
            take_one(&state, Kind::TotpEnrol, uid + 1, &made.handle, T).await
        ));
        assert!(is_expired(
            take_one(&state, Kind::TotpEnrol, uid, "rcs_nothing", T).await
        ));
        assert!(is_expired(
            take_one(&state, Kind::TotpEnrol, uid, &made.handle, T + 600).await
        ));
        let taken = take_one(&state, Kind::TotpEnrol, uid, &made.handle, T)
            .await
            .unwrap_or_else(|_| panic!("taken"));
        assert_eq!(taken.data.as_str(), "the first proof");
        assert_eq!(taken.tries, 0);
        assert!(
            is_expired(take_one(&state, Kind::TotpEnrol, uid, &made.handle, T).await),
            "taking it uses it up"
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn each_kept_try_counts_and_the_last_ends_the_step() {
    for (state, temp) in each_db("pending_tries").await {
        let uid = alice(&state.db).await;
        let made = put_one(&state, Kind::TotpEnrol, uid, "data", T).await;
        for left in (0..TRIES).rev() {
            let taken = take_one(&state, Kind::TotpEnrol, uid, &made.handle, T)
                .await
                .unwrap_or_else(|_| panic!("taken"));
            let mut conn = state.db.acquire().await.expect("conn");
            assert_eq!(taken.keep(&mut conn).await.expect("keep"), left);
        }
        assert_eq!(rows(&state.db).await, 0);
        assert!(is_expired(
            take_one(&state, Kind::TotpEnrol, uid, &made.handle, T).await
        ));
        temp.done(state).await;
    }
}

#[tokio::test]
async fn one_live_step_per_account_and_the_sweep_ends_old_ones() {
    for (state, temp) in each_db("pending_sweep").await {
        let uid = alice(&state.db).await;
        let first = put_one(&state, Kind::TotpEnrol, uid, "one", T).await;
        let second = put_one(&state, Kind::TotpEnrol, uid, "two", T + 1).await;
        assert!(is_expired(
            take_one(&state, Kind::TotpEnrol, uid, &first.handle, T + 2).await
        ));
        assert_eq!(rows(&state.db).await, 1);
        crate::db::sweep_stale_at(&state.db, &state.limits, second.expires_at - 1)
            .await
            .expect("sweep");
        assert_eq!(rows(&state.db).await, 1, "a live step stays");
        crate::db::sweep_stale_at(&state.db, &state.limits, second.expires_at)
            .await
            .expect("sweep");
        assert_eq!(rows(&state.db).await, 0);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_record_moved_to_another_step_or_under_a_missing_key_does_not_open() {
    for (state, temp) in each_db("pending_bound").await {
        let uid = alice(&state.db).await;
        let a = put_one(&state, Kind::TotpEnrol, uid, "a's data", T).await;
        crate::db::NewUser::plain("bob").add(&state.db).await;
        let bob = crate::db::get_user(&state.db, "bob")
            .await
            .expect("load")
            .expect("bob")
            .uid;
        let b = put_one(&state, Kind::TotpEnrol, bob, "b's data", T).await;
        sqlx::query("UPDATE auth_pending SET data_sealed = (SELECT data_sealed FROM auth_pending WHERE id = $1) WHERE id = $2")
            .bind(secret_key(&a.handle))
            .bind(secret_key(&b.handle))
            .execute(&state.db)
            .await
            .expect("swap");
        let moved = take_one(&state, Kind::TotpEnrol, bob, &b.handle, T).await;
        assert!(matches!(&moved, Err(e) if e.status() == StatusCode::SERVICE_UNAVAILABLE));
        let mut record: Vec<u8> =
            sqlx::query_scalar("SELECT data_sealed FROM auth_pending WHERE id = $1")
                .bind(secret_key(&a.handle))
                .fetch_one(&state.db)
                .await
                .expect("record");
        record[2..6].copy_from_slice(&999_999u32.to_be_bytes());
        sqlx::query("UPDATE auth_pending SET data_sealed = $1 WHERE id = $2")
            .bind(record)
            .bind(secret_key(&a.handle))
            .execute(&state.db)
            .await
            .expect("other key");
        let Err(missing) = take_one(&state, Kind::TotpEnrol, uid, &a.handle, T).await else {
            panic!("opened under a key this copy lacks");
        };
        assert_eq!(missing.status(), StatusCode::SERVICE_UNAVAILABLE);
        let reason = missing.reason().expect("reason");
        assert_eq!(reason.control.as_deref(), Some("ACCOUNT_SECRETS_KEY"));
        assert!(missing.error().contains("ACCOUNT_SECRETS_KEY"));
        temp.done(state).await;
    }
}
