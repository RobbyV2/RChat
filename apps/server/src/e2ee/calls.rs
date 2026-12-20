//! Device verification and end-to-end encrypted calls over the realtime connection: the server
//! relays signed frames it can't read, keeps what a joiner of a call needs, and paces both.

use crate::api::SettingsExt as _;
use std::sync::LazyLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::Instant;

use crate::limits::bucket::Policy;
use crate::limits::shared::Rate;
use crate::state::AppState;
use crate::ws::WsEvent;

/// Verification frames one connection relays a minute.
pub const VERIFY_PER_MINUTE: u32 = 30;
/// Call frames one connection relays a minute.
pub const CALL_PER_MINUTE: u32 = 120;
/// Call frames kept for joiners per call.
pub const KEPT_MAX: usize = 64;
/// Largest relayed payload, in bytes of JSON.
pub const PAYLOAD_MAX: usize = 20 * 1024;
/// Longest verification transaction id.
pub const TXN_MAX: usize = 64;

static STARTS: LazyLock<Rate> = LazyLock::new(|| Rate::new("e2ee_verify_starts", 100_000));

/// A call frame kept for joiners, as it was relayed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub from: String,
    pub device: String,
    pub payload: Value,
}

/// Frames one connection sent in the current minute.
#[derive(Debug, Default)]
pub struct Minute {
    start: Option<Instant>,
    count: u32,
}

impl Minute {
    /// Counts one frame at `now`: false past `max` in the minute.
    pub fn take(&mut self, now: Instant, max: u32) -> bool {
        match self.start {
            Some(start) if now.duration_since(start) < Duration::from_secs(60) => {}
            Some(_) | None => {
                self.start = Some(now);
                self.count = 0;
            }
        }
        if self.count >= max {
            return false;
        }
        self.count += 1;
        true
    }
}

/// The DM of a call scope `d:<dm id>`.
pub fn dm_of(scope: &str) -> Option<i64> {
    scope
        .strip_prefix("d:")?
        .parse()
        .ok()
        .filter(|dm: &i64| *dm > 0)
}

fn body<'a>(payload: &'a Value, field: &str) -> Option<&'a str> {
    payload.get("body")?.get(field)?.as_str()
}

fn kind(frame: &Kept) -> Option<&str> {
    body(&frame.payload, "kind")
}

/// Keeps `frame` for joiners: the first `start`, `offer` and `answer`, every `encrypted`,
/// `rekey`, `plain` and `ack_plain`, and each sender device's newest `heartbeat`; at most
/// `KEPT_MAX`, dropping the oldest heartbeats first, then the oldest frames after the first.
pub fn keep(kept: &mut Vec<Kept>, frame: Kept) {
    match kind(&frame) {
        Some(first @ ("start" | "offer" | "answer")) => {
            if kept.iter().any(|k| kind(k) == Some(first)) {
                return;
            }
        }
        Some("encrypted" | "rekey" | "plain" | "ack_plain") => {}
        Some("heartbeat") => {
            kept.retain(|k| {
                !(kind(k) == Some("heartbeat") && k.from == frame.from && k.device == frame.device)
            });
        }
        Some(_) | None => return,
    }
    kept.push(frame);
    while kept.len() > KEPT_MAX {
        let at = kept
            .iter()
            .position(|k| kind(k) == Some("heartbeat"))
            .unwrap_or(1.min(kept.len() - 1));
        kept.remove(at);
    }
}

/// Whether the kept frames offer the call end-to-end encrypted.
pub fn encrypted(kept: &[Kept]) -> bool {
    kept.iter().any(|k| {
        matches!(kind(k), Some("start" | "offer")) && body(&k.payload, "mode") == Some("e2ee")
    })
}

/// The kept frames of the call in DM `dm`, for `joiner`.
pub fn replay(dm: i64, kept: &[Kept], joiner: &str) -> Vec<WsEvent> {
    kept.iter()
        .map(|k| WsEvent::E2eeCall {
            scope: format!("d:{dm}"),
            from: k.from.clone(),
            device: k.device.clone(),
            payload: k.payload.clone(),
            to: vec![joiner.to_string()],
        })
        .collect()
}

/// The live device the session `token` of `user` is bound to.
async fn device_of(state: &AppState, user: &str, token: &str) -> Option<String> {
    let on = crate::api::e2ee::E2eeOn::of(&state.db).await.ok()?;
    crate::api::e2ee::bound_device(&state.db, on, token)
        .await
        .ok()
        .flatten()
        .filter(|d| d.username == user)
        .map(|d| d.id)
}

fn fits(payload: &Value) -> bool {
    serde_json::to_string(payload).is_ok_and(|p| p.len() <= PAYLOAD_MAX)
}

/// Whether `a` and `b` share a DM or a server, or are one account.
async fn share(state: &AppState, a: &str, b: &str) -> bool {
    let settings = crate::api::Settings::cached(&state.db).await;
    a == b
        || sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!("SELECT CASE WHEN EXISTS(SELECT 1 FROM dms WHERE (user_a = $1 AND user_b = $2) OR (user_a = $2 AND user_b = $1)) OR EXISTS(SELECT 1 FROM members a JOIN members b ON b.server = a.server WHERE a.username = $1 AND b.username = $2 AND {both}) THEN 1 ELSE 0 END", both = crate::api::access::joining::Joined::shared_sql(&settings))))
            .bind(a)
            .bind(b)
            .fetch_one(&state.db)
            .await
            .is_ok_and(|n| n == 1)
}

/// A verification frame for `to`'s devices.
pub struct VerifyFrame {
    pub to: String,
    pub device: Option<String>,
    pub txn: String,
    pub payload: Value,
}

/// Relays `frame` from `user`'s device bound to `token` as `e2ee_verify`, when the two share
/// a DM or a server, within `pace` and, for a `start`, the account's
/// `E2EE_VERIFY_STARTS_PER_DAY`. Anything else is dropped. Whether it was relayed.
pub async fn verify(
    state: &AppState,
    (user, token): (&str, &str),
    pace: &mut Minute,
    frame: VerifyFrame,
) -> bool {
    let VerifyFrame {
        to,
        device,
        txn,
        payload,
    } = frame;
    let to = to.to_lowercase();
    if txn.is_empty() || txn.len() > TXN_MAX || !fits(&payload) {
        return false;
    }
    if !pace.take(Instant::now(), VERIFY_PER_MINUTE) {
        return false;
    }
    let Some(from_device) = device_of(state, user, token).await else {
        return false;
    };
    if !share(state, user, &to).await {
        return false;
    }
    if payload.get("kind").and_then(Value::as_str) == Some("start") {
        let n = f64::from(state.limits.e2ee_verify_starts_per_day);
        let policy = Policy::Tokens {
            burst: n,
            per_sec: n / 86_400.0,
        };
        if STARTS.take(state, user, policy, 1.0).await.is_err() {
            return false;
        }
    }
    state.hub.broadcast(WsEvent::E2eeVerify {
        from: user.to_string(),
        device: from_device,
        to_device: device,
        txn,
        payload,
        username: to,
    });
    true
}

/// Relays a signed frame from `user`'s device bound to `token` in the call of `scope` to the
/// call's other participants, within `pace`, and keeps it for joiners. Only DM calls the sender
/// is in take frames, relayed also to the people it rings; anything else is dropped. Whether
/// it was relayed.
pub async fn call(
    state: &AppState,
    (user, token): (&str, &str),
    pace: &mut Minute,
    (scope, payload): (String, Value),
) -> bool {
    let Some(dm) = dm_of(&scope) else {
        return false;
    };
    if body(&payload, "kind").is_none() || !fits(&payload) {
        return false;
    }
    if !pace.take(Instant::now(), CALL_PER_MINUTE) {
        return false;
    }
    let Some(device) = device_of(state, user, token).await else {
        return false;
    };
    let Some(others) = state.hub.call_others(dm, user) else {
        return false;
    };
    state.hub.broadcast(WsEvent::E2eeCall {
        scope,
        from: user.to_string(),
        device,
        payload,
        to: others,
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{add_member, done, temp_state};
    use crate::db::{NewUser, secret_key};
    use crate::ws::CallKind;
    use serde_json::json;

    /// Alice, Bob and Carol with a device each on sessions `ta`, `tb` and `tc`, and a DM
    /// between Alice and Bob.
    async fn world(tag: &str, starts: u32) -> (AppState, std::path::PathBuf, i64) {
        let (state, path) = temp_state(tag).await;
        let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
            e2ee_verify_starts_per_day: starts,
            ..Default::default()
        }));
        sqlx::query(
            "INSERT INTO settings(key, value) VALUES('e2ee', '1') ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
            .execute(&state.db)
            .await
            .expect("switch");
        crate::api::Settings::forget(&state.db);
        for (n, name) in ["alice", "bob", "carol"].iter().enumerate() {
            NewUser::plain(name).hash("!").at(1).add(&state.db).await;
            sqlx::query("INSERT INTO e2ee_devices(id, username, session, signature_pub, history_pub, state, created_at, last_seen_at) VALUES($1, $2, $3, $4, $4, 'active', 0, 0)")
                .bind(format!("d{name}"))
                .bind(name)
                .bind(secret_key(&format!("t{}", &name[..1])))
                .bind(format!("key{n}"))
                .execute(&state.db)
                .await
                .expect("device");
        }
        let dm: i64 = sqlx::query_scalar(
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id",
        )
        .fetch_one(&state.db)
        .await
        .expect("dm");
        (state, path, dm)
    }

    fn step(to: &str, kind: &str) -> VerifyFrame {
        VerifyFrame {
            to: to.to_string(),
            device: None,
            txn: "t1".to_string(),
            payload: json!({"kind": kind}),
        }
    }

    fn heard(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> Vec<WsEvent> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[tokio::test]
    async fn verify_relayed_only_between_people_sharing_a_space() {
        let (state, path, _dm) = world("e2ee_verify_share", 20).await;
        let mut rx = state.hub.subscribe();
        let mut pace = Minute::default();
        assert!(verify(&state, ("alice", "ta"), &mut pace, step("Bob", "request")).await);
        assert!(!verify(&state, ("alice", "ta"), &mut pace, step("carol", "request")).await);
        assert!(
            !verify(&state, ("alice", "tx"), &mut pace, step("bob", "request")).await,
            "no device on that session"
        );
        add_member(&state.db, "rchat", "alice", 0, 0, 0).await;
        add_member(&state.db, "rchat", "carol", 0, 0, 0).await;
        assert!(verify(&state, ("alice", "ta"), &mut pace, step("carol", "request")).await);
        let relayed: Vec<(String, String, String)> = heard(&mut rx)
            .into_iter()
            .filter_map(|ev| match ev {
                WsEvent::E2eeVerify {
                    from,
                    device,
                    username,
                    ..
                } => Some((from, device, username)),
                _ => None,
            })
            .collect();
        assert_eq!(
            relayed,
            [
                ("alice".to_string(), "dalice".to_string(), "bob".to_string()),
                (
                    "alice".to_string(),
                    "dalice".to_string(),
                    "carol".to_string()
                )
            ]
        );
        let mut fresh = Minute::default();
        let mut sent = 0;
        for _ in 0..40 {
            if verify(&state, ("alice", "ta"), &mut fresh, step("bob", "ready")).await {
                sent += 1;
            }
        }
        assert_eq!(sent, 30, "a connection relays 30 a minute");
        done(state, path).await;
    }

    #[tokio::test]
    async fn verify_starts_paced() {
        let (state, path, _dm) = world("e2ee_verify_starts", 2).await;
        let mut pace = Minute::default();
        for _ in 0..2 {
            assert!(verify(&state, ("alice", "ta"), &mut pace, step("bob", "start")).await);
        }
        assert!(!verify(&state, ("alice", "ta"), &mut pace, step("bob", "start")).await);
        assert!(
            verify(&state, ("alice", "ta"), &mut pace, step("bob", "ready")).await,
            "only starts count"
        );
        done(state, path).await;
    }

    fn signed(kind: &str) -> (String, Value) {
        (
            String::new(),
            json!({"body": {"kind": kind, "mode": "e2ee", "call_id": "c", "seq": 1}, "sig": "s"}),
        )
    }

    async fn say(
        state: &AppState,
        who: (&str, &str),
        pace: &mut Minute,
        dm: i64,
        kind: &str,
    ) -> bool {
        let (_, payload) = signed(kind);
        call(state, who, pace, (format!("d:{dm}"), payload)).await
    }

    #[tokio::test]
    async fn call_frames_relayed_to_participants_only() {
        let (state, path, dm) = world("e2ee_call_relay", 20).await;
        let users = vec!["alice".to_string(), "bob".to_string()];
        state
            .hub
            .call_start("alice", 1, dm, users, CallKind::Rtc, false, 70, None)
            .await
            .expect("ringing");
        let mut rx = state.hub.subscribe();
        let mut pace = Minute::default();
        assert!(say(&state, ("alice", "ta"), &mut pace, dm, "start").await);
        assert!(
            !say(&state, ("bob", "tb"), &mut pace, dm, "answer").await,
            "not in it yet"
        );
        assert!(!say(&state, ("carol", "tc"), &mut pace, dm, "start").await);
        assert!(
            !call(
                &state,
                ("alice", "ta"),
                &mut pace,
                ("c:1".to_string(), signed("start").1)
            )
            .await,
            "channel calls take no frames here"
        );
        state
            .hub
            .call_accept("bob", 2, dm, None)
            .await
            .expect("answered");
        assert!(say(&state, ("alice", "ta"), &mut pace, dm, "rekey").await);
        let frames: Vec<(String, Vec<String>)> = heard(&mut rx)
            .into_iter()
            .filter_map(|ev| match ev {
                WsEvent::E2eeCall { payload, to, .. } => Some((
                    payload["body"]["kind"].as_str().unwrap_or("").to_string(),
                    to,
                )),
                _ => None,
            })
            .collect();
        let bob = vec!["bob".to_string()];
        assert_eq!(
            frames,
            [
                ("start".to_string(), bob.clone()),
                ("start".to_string(), bob.clone()),
                ("rekey".to_string(), bob)
            ],
            "the callee gets frames while it rings, the kept start again on accept, then the live frames"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn call_frames_paced() {
        let (state, path, dm) = world("e2ee_call_pace", 20).await;
        let users = vec!["alice".to_string(), "bob".to_string()];
        state
            .hub
            .call_start("alice", 1, dm, users, CallKind::Rtc, false, 70, None)
            .await
            .expect("ringing");
        let mut pace = Minute::default();
        let mut sent = 0;
        for _ in 0..130 {
            if say(&state, ("alice", "ta"), &mut pace, dm, "heartbeat").await {
                sent += 1;
            }
        }
        assert_eq!(sent, CALL_PER_MINUTE);
        done(state, path).await;
    }

    fn frame(kind: &str, device: &str) -> Kept {
        Kept {
            from: "alice".to_string(),
            device: device.to_string(),
            payload: json!({"body": {"kind": kind, "mode": "e2ee", "call_id": "c", "seq": 1}, "sig": "s"}),
        }
    }

    #[test]
    fn kept_state_keeps_first_start_and_every_rekey() {
        let mut kept = Vec::new();
        keep(&mut kept, frame("start", "a"));
        keep(&mut kept, frame("start", "b"));
        for _ in 0..3 {
            keep(&mut kept, frame("rekey", "a"));
            keep(&mut kept, frame("heartbeat", "a"));
        }
        keep(&mut kept, frame("chatter", "a"));
        let kinds: Vec<(&str, &str)> = kept
            .iter()
            .map(|k| (kind(k).unwrap_or(""), k.device.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("start", "a"),
                ("rekey", "a"),
                ("rekey", "a"),
                ("rekey", "a"),
                ("heartbeat", "a")
            ]
        );
        assert!(encrypted(&kept));
        for n in 0..100 {
            keep(&mut kept, frame("heartbeat", &format!("d{n}")));
        }
        keep(&mut kept, frame("encrypted", "a"));
        assert_eq!(kept.len(), KEPT_MAX);
        assert_eq!(kind(&kept[0]), Some("start"));
        assert_eq!(
            kept.iter().filter(|k| kind(k) == Some("rekey")).count(),
            3,
            "heartbeats go first"
        );
    }

    #[test]
    fn a_minute_holds_its_frames() {
        let mut minute = Minute::default();
        let t = Instant::now();
        assert!((0..3).all(|_| minute.take(t, 3)));
        assert!(!minute.take(t, 3));
        assert!(minute.take(t + Duration::from_secs(61), 3));
    }
}
