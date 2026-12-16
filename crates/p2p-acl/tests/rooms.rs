//! Recorded evaluator traffic (`assets/p2p/rooms.json`: requests and replies of the client's
//! hosts while the room suites ran) replayed through the rooms: every reply must be the
//! client's. `ROOMS_FILE` replays a whole recording made with
//! `apps/web/app/lib/__tests__/helpers/room_record.ts` instead.

use rchat_p2p_acl::room_host::Rooms;
use serde_json::Value;

/// The first place two replies differ, numbers compared by value.
fn differ(a: &Value, b: &Value, at: &str) -> Option<String> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            (x.as_f64() != y.as_f64()).then(|| format!("{at}: {a} vs {b}"))
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Some(format!("{at}: {} items vs {}", x.len(), y.len()));
            }
            x.iter()
                .zip(y)
                .enumerate()
                .find_map(|(i, (p, q))| differ(p, q, &format!("{at}[{i}]")))
        }
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let (p, q) = (
                    x.get(k).unwrap_or(&Value::Null),
                    y.get(k).unwrap_or(&Value::Null),
                );
                if let Some(d) = differ(p, q, &format!("{at}.{k}")) {
                    return Some(d);
                }
            }
            None
        }
        _ => (a != b).then(|| format!("{at}: {a} vs {b}")),
    }
}

fn replay(sessions: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for (n, s) in sessions.iter().enumerate() {
        let mut rooms = Rooms::default();
        for (k, pair) in s.as_array().expect("a session").iter().enumerate() {
            let (asked, want) = (&pair[0], &pair[1]);
            let got = match rooms.run(asked) {
                Ok(v) => v,
                Err(e) => {
                    out.push(format!("session {n} request {k} ({}): {e}", asked["op"]));
                    break;
                }
            };
            if let Some(d) = differ(&got, want, "") {
                out.push(format!("session {n} request {k} ({}): {d}", asked["op"]));
                break;
            }
        }
    }
    out
}

const ROOMS: &str = include_str!("../../../assets/p2p/rooms.json");

#[test]
fn recorded_traffic_replays_as_the_client_answered() {
    let sessions: Vec<Value> = match std::env::var("ROOMS_FILE") {
        Ok(path) => serde_json::from_str(&std::fs::read_to_string(path).expect("the recording"))
            .expect("json"),
        Err(_) => {
            let file: Value = serde_json::from_str(ROOMS).expect("rooms.json");
            file["sessions"]
                .as_array()
                .expect("sessions")
                .iter()
                .map(|s| s["requests"].clone())
                .collect()
        }
    };
    assert!(!sessions.is_empty());
    let bad = replay(&sessions);
    for b in bad.iter().take(20) {
        eprintln!("{b}");
    }
    assert!(
        bad.is_empty(),
        "{} of {} sessions differ",
        bad.len(),
        sessions.len()
    );
}
