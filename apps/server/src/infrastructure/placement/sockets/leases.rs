//! A short-lived receipt proves that the session and tab opened a real socket
//! and were offered the named servers. Only hashes, ids and stream positions
//! cross Redis. Receipts convey no permission to read any server.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use super::{Id, MAX_SERVERS, OWN_STREAMS_MAX};
use crate::db::secret_key;
use crate::state::AppState;

const TIMEOUT: Duration = Duration::from_secs(2);
const TTL: u64 = 90;

#[derive(Clone)]
pub(crate) struct Binding {
    uid: i64,
    session: String,
}

impl Binding {
    pub(crate) fn new(uid: i64, token: &str, tab: &str) -> Self {
        let session = secret_key(&format!(
            "rchat-groups-v1:{uid}:{tab}:{}",
            secret_key(token)
        ));
        Self { uid, session }
    }

    fn key(&self, prefix: &str, group: &str) -> String {
        format!("{prefix}:group_socket:{}:{group}", self.session)
    }

    pub(super) async fn verifies(
        &self,
        state: &AppState,
        key: &str,
        servers: &[String],
        from: Id,
    ) -> bool {
        let Some(bus) = &state.bus else { return false };
        let (conn, prefix) = bus.placement_connection();
        let mut conn = conn.clone();
        let mut cmd = redis::cmd("GET");
        cmd.arg(self.key(prefix, key));
        let Ok(Ok(Some(raw))) =
            tokio::time::timeout(TIMEOUT, cmd.query_async::<Option<String>>(&mut conn)).await
        else {
            return false;
        };
        serde_json::from_str::<Receipt>(&raw).is_ok_and(|r| r.covers(servers, from))
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    owner: String,
    servers: BTreeMap<String, Id>,
}

impl Receipt {
    fn covers(&self, servers: &[String], from: Id) -> bool {
        !servers.is_empty()
            && servers.len() <= MAX_SERVERS
            && servers.iter().all(|s| {
                self.servers
                    .get(&secret_key(s))
                    .is_some_and(|low| *low <= from)
            })
    }
}

struct Open {
    tab: String,
    group: String,
    replaced: oneshot::Sender<()>,
}

/// Key the outer map by immutable account number. Tab ids are untrusted and
/// cannot increase the per-account limit for a group.
#[derive(Default)]
pub(crate) struct Registry(Mutex<HashMap<i64, BTreeMap<u64, Open>>>);

pub(crate) struct Seat {
    registry: Arc<Registry>,
    binding: Binding,
    conn: u64,
    group: String,
    receipt: Receipt,
    previous: Option<String>,
    pub(crate) replaced: oneshot::Receiver<()>,
}

impl Registry {
    pub(crate) fn take(
        self: &Arc<Self>,
        binding: Binding,
        conn: u64,
        group: &str,
        limit: usize,
    ) -> Option<Seat> {
        let mut users = self.0.lock().unwrap();
        let seats = users.entry(binding.uid).or_default();
        let mut remove = Vec::new();
        let mut count = 0;
        let mut first = None;
        let mut tab_count = 0;
        for (&id, active) in seats.iter() {
            if active.tab == binding.session && active.group == group {
                remove.push(id);
                continue;
            }
            tab_count += usize::from(active.tab == binding.session);
            if active.group == group {
                count += 1;
                first.get_or_insert(id);
            }
        }
        if tab_count >= OWN_STREAMS_MAX {
            return None;
        }
        if limit > 0
            && count >= limit
            && let Some(id) = first
        {
            remove.push(id);
        }
        for id in remove {
            if let Some(old) = seats.remove(&id) {
                let _ = old.replaced.send(());
            }
        }
        let (tx, rx) = oneshot::channel();
        seats.insert(
            conn,
            Open {
                tab: binding.session.clone(),
                group: group.to_owned(),
                replaced: tx,
            },
        );
        Some(Seat {
            registry: self.clone(),
            binding,
            conn,
            group: group.to_owned(),
            receipt: Receipt {
                owner: crate::identity::random_id(),
                servers: BTreeMap::new(),
            },
            previous: None,
            replaced: rx,
        })
    }
}

// A delayed heartbeat or shutdown must never renew or remove a replacement.
const CHANGE: &str = "
if redis.call('GET',KEYS[1]) ~= ARGV[1] then return 0 end
if ARGV[2] == '' then return redis.call('DEL',KEYS[1]) end
redis.call('SET',KEYS[1],ARGV[2],'EX',ARGV[3])
return 1
";

async fn change(mut conn: ConnectionManager, key: String, old: &str, new: &str) -> bool {
    let mut cmd = redis::cmd("EVAL");
    cmd.arg(CHANGE).arg(1).arg(key).arg(old).arg(new).arg(TTL);
    matches!(
        tokio::time::timeout(TIMEOUT, cmd.query_async::<i64>(&mut conn)).await,
        Ok(Ok(1))
    )
}

impl Seat {
    pub(crate) async fn publish(&mut self, state: &AppState, held: &BTreeMap<String, Id>) -> bool {
        let Some(bus) = &state.bus else { return false };
        let (conn, prefix) = bus.placement_connection();
        let key = self.binding.key(prefix, &self.group);
        self.receipt.servers = held.iter().map(|(s, pos)| (secret_key(s), *pos)).collect();
        let Ok(raw) = serde_json::to_string(&self.receipt) else {
            return false;
        };
        if let Some(old) = &self.previous {
            if !change(conn.clone(), key, old, &raw).await {
                return false;
            }
        } else {
            let mut cmd = redis::cmd("SET");
            cmd.arg(key).arg(&raw).arg("EX").arg(TTL);
            if !matches!(
                tokio::time::timeout(TIMEOUT, cmd.query_async::<()>(&mut conn.clone())).await,
                Ok(Ok(()))
            ) {
                return false;
            }
        }
        self.previous = Some(raw);
        true
    }

    pub(crate) async fn finish(&self, state: &AppState) {
        if let (Some(bus), Some(old)) = (&state.bus, &self.previous) {
            let (conn, prefix) = bus.placement_connection();
            change(conn.clone(), self.binding.key(prefix, &self.group), old, "").await;
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut users = self.registry.0.lock().unwrap();
        if let Some(seats) = users.get_mut(&self.binding.uid) {
            seats.remove(&self.conn);
            if seats.is_empty() {
                users.remove(&self.binding.uid);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_receipt_cannot_authorize_another_member_session_tab_group_or_earlier_position() {
        let user = Binding::new(1, "example-session", "a");
        let expected = user.key("site", "east");
        assert!(!expected.contains("example-session"));
        assert_ne!(expected, user.key("site", "west"));
        assert_ne!(
            expected,
            Binding::new(1, "example-session", "b").key("site", "east")
        );
        assert_ne!(
            expected,
            Binding::new(1, "different", "a").key("site", "east")
        );
        assert_ne!(
            expected,
            Binding::new(2, "example-session", "a").key("site", "east")
        );
        let receipt = Receipt {
            owner: "owner".into(),
            servers: [(secret_key("club"), Id::parse("9-1").unwrap())].into(),
        };
        assert!(receipt.covers(&["club".into()], Id::parse("10-0").unwrap()));
        assert!(!receipt.covers(&["club".into(), "other".into()], Id::parse("10-0").unwrap()));
        assert!(!receipt.covers(&["club".into()], Id::parse("9-0").unwrap()));
    }
}
