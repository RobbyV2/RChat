use crate::api::PublicSettingsExt as _;
use rchat_pow::service::Keys;

use super::{Turn, load, rotate_due, turn};
use crate::api::test_util::{done, temp_state};
use crate::db::Db;

const T: u64 = 1_800_000_000;
const DAY: u64 = 86_400;
const WEEK: Turn = Turn::Due { days: 7 };

/// Each key as (kid, created, sealing) at `now`.
fn shown(keys: &Keys, now: u64) -> Vec<(String, u64, bool)> {
    keys.metadata(now)
        .map(|(kid, created, sealing)| (kid.to_string(), created, sealing))
        .collect()
}

async fn stored(db: &Db) -> Vec<(String, String)> {
    use sqlx::Row;
    sqlx::query("SELECT key, value FROM settings WHERE key LIKE 'trust%' ORDER BY key")
        .fetch_all(db)
        .await
        .expect("rows")
        .iter()
        .map(|r| (r.try_get(0).expect("key"), r.try_get(1).expect("value")))
        .collect()
}

/// The rows with their values opened.
async fn opened(db: &Db) -> Vec<(String, String)> {
    let rows = stored(db).await;
    let ring = crate::db::ring(db);
    let mut conn = db.acquire().await.expect("conn");
    let mut out = Vec::new();
    for (name, value) in rows {
        let plain = crate::crypt::secrets::open_trust_key(&ring, &mut conn, &name, &value)
            .await
            .expect("opens");
        out.push((name, plain.to_string()));
    }
    out
}

#[tokio::test]
async fn the_first_key_seals_at_once_and_is_made_once() {
    let (state, path) = temp_state("trust_keys_first").await;
    assert_eq!(stored(&state.db).await, []);
    let keys = load(&state.db, T).await.expect("first");
    assert_eq!(shown(&keys, T), [("1".to_string(), T - 120, true)]);
    let rows = stored(&state.db).await;
    assert_eq!(rows.len(), 1);
    let (name, value) = &opened(&state.db).await[0];
    let (hex, created) = value.split_once(':').expect("key and time");
    assert_eq!(name, "trust_key_1");
    assert!(hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(created, (T - 120).to_string());
    let again = load(&state.db, T + 500).await.expect("again");
    assert_eq!(shown(&again, T + 500), shown(&keys, T));
    assert_eq!(stored(&state.db).await, rows);
    done(state, path).await;
}

#[tokio::test]
async fn copies_that_start_together_keep_one_first_key() {
    let (state, path) = temp_state("trust_keys_race").await;
    let (a, b) = tokio::join!(load(&state.db, T), load(&state.db, T));
    let rows = opened(&state.db).await;
    assert_eq!(rows.len(), 1);
    for keys in [a.expect("a"), b.expect("b")] {
        let kept: Vec<(String, String)> = keys
            .storage_rows()
            .map(|(name, value)| (name, value.to_string()))
            .collect();
        assert_eq!(kept, rows);
    }
    done(state, path).await;
}

#[tokio::test]
async fn a_rotated_key_waits_two_minutes_before_it_seals() {
    let (state, path) = temp_state("trust_keys_rotate").await;
    let db = &state.db;
    load(db, T).await.expect("first");
    let early = T - 120 + 7 * DAY - 1;
    assert!(!turn(db, early, WEEK).await.expect("not due"));
    assert_eq!(stored(db).await.len(), 1);
    let due = early + 1;
    assert!(turn(db, due, WEEK).await.expect("due"));
    let keys = load(db, due).await.expect("both");
    assert_eq!(
        shown(&keys, due),
        [
            ("1".to_string(), T - 120, true),
            ("2".to_string(), due, false)
        ]
    );
    assert_eq!(
        shown(&keys, due + 119)
            .iter()
            .map(|k| k.2)
            .collect::<Vec<_>>(),
        [true, false]
    );
    assert_eq!(
        shown(&keys, due + 120)
            .iter()
            .map(|k| k.2)
            .collect::<Vec<_>>(),
        [false, true]
    );
    assert!(!turn(db, due + 3600, WEEK).await.expect("young"));
    done(state, path).await;
}

#[tokio::test]
async fn copies_that_rotate_together_store_one_new_key() {
    let (state, path) = temp_state("trust_keys_rotate_race").await;
    let db = &state.db;
    load(db, T).await.expect("first");
    let due = T + 7 * DAY;
    let (a, b) = tokio::join!(turn(db, due, WEEK), turn(db, due, WEEK));
    a.expect("a");
    b.expect("b");
    let rows = stored(db).await;
    assert_eq!(
        rows.iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["trust_key_1", "trust_key_2"]
    );
    let keys = load(db, due).await.expect("read");
    let kept: Vec<(String, String)> = keys
        .storage_rows()
        .map(|(name, value)| (name, value.to_string()))
        .collect();
    assert_eq!(kept, opened(db).await);
    done(state, path).await;
}

#[tokio::test]
async fn a_key_row_goes_after_its_days_and_a_month_and_not_before() {
    let (state, path) = temp_state("trust_keys_delete").await;
    let db = &state.db;
    load(db, T).await.expect("first");
    let made = T - 120;
    assert!(turn(db, made + 7 * DAY, WEEK).await.expect("second"));
    assert!(turn(db, made + 14 * DAY, WEEK).await.expect("third"));
    let names = |rows: Vec<(String, String)>| -> Vec<String> {
        rows.into_iter().map(|(name, _)| name).collect()
    };
    assert_eq!(names(stored(db).await).len(), 3);
    let last_day = made + 38 * DAY;
    turn(db, last_day, WEEK).await.expect("kept");
    assert!(names(stored(db).await).contains(&"trust_key_1".to_string()));
    turn(db, last_day + 1, WEEK).await.expect("gone");
    let left = names(stored(db).await);
    assert!(!left.contains(&"trust_key_1".to_string()), "{left:?}");
    assert!(left.contains(&"trust_key_2".to_string()));
    done(state, path).await;
}

#[tokio::test]
async fn ending_all_tokens_leaves_one_new_key_that_seals_at_once() {
    let (state, path) = temp_state("trust_keys_end").await;
    let db = &state.db;
    load(db, T).await.expect("first");
    assert!(turn(db, T + 7 * DAY, WEEK).await.expect("second"));
    let now = T + 8 * DAY;
    assert!(turn(db, now, Turn::EndAll).await.expect("end"));
    let keys = load(db, now).await.expect("read");
    assert_eq!(shown(&keys, now), [("3".to_string(), now - 120, true)]);
    assert_eq!(stored(db).await.len(), 1);
    done(state, path).await;
}

#[tokio::test]
async fn the_settings_never_show_a_key() {
    let (state, path) = temp_state("trust_keys_private").await;
    load(&state.db, T).await.expect("first");
    assert!(!crate::api::controls::ROWS_SQL.contains("trust"));
    let public = serde_json::to_string(&crate::api::PublicSettings::load(&state.db).await)
        .expect("settings");
    assert!(!public.contains("trust_key"));
    let (_, value) = opened(&state.db).await.remove(0);
    let secret = value.split_once(':').expect("key").0.to_string();
    assert!(!public.contains(&secret));
    done(state, path).await;
}

#[tokio::test]
async fn the_hourly_job_rotates_after_the_configured_days_and_never_makes_the_first_key() {
    use crate::run::Jobs;
    let (state, path) = temp_state("trust_keys_job").await;
    let limits = std::sync::Arc::new(crate::limits::Limits {
        pow_key_days: 2,
        ..crate::limits::Limits::default()
    });
    let state = state
        .with_limits(limits)
        .with_clock(crate::clock::Clock::fixed(T as i64));
    assert!(
        !rotate_due(Jobs::for_tests(&state))
            .await
            .expect("no key yet")
    );
    assert_eq!(stored(&state.db).await, []);
    load(&state.db, T).await.expect("first");
    state.clock.advance(2 * DAY as i64 - 121);
    assert!(!rotate_due(Jobs::for_tests(&state)).await.expect("young"));
    state.clock.advance(1);
    assert!(rotate_due(Jobs::for_tests(&state)).await.expect("due"));
    assert_eq!(stored(&state.db).await.len(), 2);
    assert!(!rotate_due(Jobs::for_tests(&state)).await.expect("done"));
    done(state, path).await;
}

#[tokio::test]
async fn keys_are_sealed_at_rest_and_a_plain_row_from_before_is_sealed_at_the_next_start() {
    let (state, path) = temp_state("trust_keys_sealed").await;
    let db = &state.db;
    assert!(crate::crypt::secrets::Sealer::of(db).await.unwrap().seals());
    let made = load(db, T).await.expect("first");
    let (name, value) = stored(db).await.remove(0);
    assert_eq!(name, "trust_key_1");
    assert!(value.starts_with("s:"), "sealed at rest");
    let plain: Vec<(String, String)> = made
        .storage_rows()
        .map(|(n, v)| (n, v.to_string()))
        .collect();
    assert!(
        !value.contains(&plain[0].1[..64]),
        "the key is not readable at rest"
    );

    sqlx::query("UPDATE settings SET value = $1 WHERE key = 'trust_key_1'")
        .bind(&plain[0].1)
        .execute(db)
        .await
        .expect("a row from before sealing");
    let again = load(db, T + 10).await.expect("opens");
    let kept: Vec<(String, String)> = again
        .storage_rows()
        .map(|(n, v)| (n, v.to_string()))
        .collect();
    assert_eq!(kept, plain, "the same key");
    let (_, resealed) = stored(db).await.remove(0);
    assert!(resealed.starts_with("s:"));

    assert!(turn(db, T + 7 * DAY, WEEK).await.expect("rotated"));
    let rows = stored(db).await;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter().all(|(_, v)| v.starts_with("s:")),
        "new keys are sealed too"
    );
    sqlx::query("UPDATE settings SET value = 's:AAAA' WHERE key = 'trust_key_1'")
        .execute(db)
        .await
        .expect("a damaged row");
    assert!(
        load(db, T + 7 * DAY).await.is_err(),
        "a row that doesn't open is an error"
    );
    done(state, path).await;
}
