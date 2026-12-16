use super::KeyShown;
use crate::api::test_util::{done, temp_state};
use crate::api::trust::keys::{Turn, turn};
use crate::state::AppState;

const T: i64 = 1_800_000_000;

fn at(state: &AppState) -> u64 {
    state.clock.unix() as u64
}

async fn kids(state: &AppState) -> Vec<String> {
    state
        .trust
        .keys(state)
        .await
        .expect("keys")
        .into_iter()
        .map(|key| key.kid)
        .collect()
}

/// A sealed string that names the key `kid`.
fn naming(kid: &str) -> String {
    rchat_pow::seal(&[7; 32], "t1", kid, b"{}")
}

#[tokio::test]
async fn the_first_use_makes_the_first_key() {
    let (state, path) = temp_state("trust_state_first").await;
    let state = state.with_clock(crate::clock::Clock::fixed(T));
    assert_eq!(
        state.trust.keys(&state).await.expect("keys"),
        [KeyShown {
            kid: "1".to_string(),
            created_at: T as u64 - 120,
            sealing: true
        }]
    );
    done(state, path).await;
}

#[tokio::test]
async fn the_keys_are_read_again_every_minute() {
    let (state, path) = temp_state("trust_state_minute").await;
    let state = state.with_clock(crate::clock::Clock::fixed(T));
    assert_eq!(kids(&state).await, ["1"]);
    assert!(
        turn(&state.db, at(&state), Turn::EndAll)
            .await
            .expect("another copy")
    );
    state.clock.advance(59);
    assert_eq!(kids(&state).await, ["1"], "not yet");
    state.clock.advance(1);
    assert_eq!(kids(&state).await, ["2"]);
    done(state, path).await;
}

#[tokio::test]
async fn an_unknown_key_reads_them_again_at_most_every_five_seconds() {
    let (state, path) = temp_state("trust_state_unknown").await;
    let state = state.with_clock(crate::clock::Clock::fixed(T));
    assert_eq!(kids(&state).await, ["1"]);
    state.clock.advance(10);
    assert!(
        turn(&state.db, at(&state), Turn::EndAll)
            .await
            .expect("another copy")
    );
    let seen = |sealed: String| {
        let state = state.clone();
        async move {
            state
                .trust
                .run(&state, &[&sealed], |trust, _| trust.unknown_key(&sealed))
                .await
                .expect("run")
        }
    };
    assert!(!seen(naming("1")).await, "a key it holds reads nothing");
    assert_eq!(kids(&state).await, ["1"]);
    assert!(!seen(naming("2")).await, "read again at once");
    assert_eq!(kids(&state).await, ["2"]);
    assert!(
        turn(&state.db, at(&state), Turn::EndAll)
            .await
            .expect("again")
    );
    state.clock.advance(4);
    assert!(seen(naming("3")).await, "too soon");
    state.clock.advance(1);
    assert!(!seen(naming("3")).await);
    assert_eq!(kids(&state).await, ["3"]);
    assert!(seen(naming("9")).await, "a key nobody stored stays unknown");
    assert!(!seen("not sealed".to_string()).await);
    done(state, path).await;
}

#[tokio::test]
async fn changed_settings_reach_the_service() {
    use crate::api::trust::settings::PowSettings;
    let (state, path) = temp_state("trust_state_settings").await;
    let work = |state: AppState| async move {
        state
            .trust
            .run(&state, &[], |trust, _| trust.settings().work_general)
            .await
            .expect("run")
    };
    assert_eq!(work(state.clone()).await, 1 << 20);
    sqlx::query("UPDATE settings SET value = '4096' WHERE key = 'pow_work_general'")
        .execute(&state.db)
        .await
        .expect("stored");
    PowSettings::forget(&state.db);
    assert_eq!(work(state.clone()).await, 4096);
    done(state, path).await;
}
