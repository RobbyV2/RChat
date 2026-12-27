//! Holder presence never turns on the account-wide visibility friends use.
//! The hub shares a scope across tabs, so combine only the servers reached
//! through this user's live, authorized virtual connections.
use super::*;
use crate::hub::{Hub, Scope as PresenceScope};

/// A count and a local-only fingerprint let us collapse identical updates.
/// The member list endpoint supplies names after checking roster access.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Snapshot {
    pub(super) count: Option<usize>,
    fingerprint: u64,
}

impl Snapshot {
    pub(super) fn visible(hub: &Hub, server: &str) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};
        // Never materialize an unbounded roster per virtual socket. For a
        // larger room send a refresh hint without a misleading partial total.
        let mut names = hub.online_after(server, None, 257);
        if names.len() > 256 {
            return Self {
                count: None,
                fingerprint: 0,
            };
        }
        names.retain(|name| {
            !crate::ws::is_guest(name) && (name.contains('@') || hub.shown_anywhere(name))
        });
        let mut digest = DefaultHasher::new();
        names.hash(&mut digest);
        Self {
            count: Some(names.len()),
            fingerprint: digest.finish(),
        }
    }
}

pub(super) async fn snapshot(
    state: &AppState,
    channel: &access::ResolvedChannel,
) -> Result<Option<Snapshot>, ApiError> {
    use access::members::Roster;
    let settings = Settings::cached(&state.db).await;
    if !settings.member_lists || channel.kind() == db::ChannelKind::Voice {
        return Ok(None);
    }
    let Roster::Shown(server) = channel.server().member_list(&state.db, &settings).await? else {
        return Ok(None);
    };
    let Roster::Shown(_) = channel.member_list(&state.db, &settings).await? else {
        return Ok(None);
    };
    Ok(Some(Snapshot::visible(&state.hub, server.server())))
}

#[derive(Default)]
struct UserPresence {
    connections: HashMap<u64, String>,
    revision: i64,
    visible: bool,
}

#[derive(Default)]
pub(super) struct Presence(Mutex<HashMap<String, UserPresence>>);

impl Presence {
    /// Typing is visible only on a currently visible subscription. A delayed
    /// command from an older tab must respect a newer account-wide choice.
    pub(super) fn visible(&self, user: &str, conn: u64, server: &str) -> bool {
        self.0.lock().unwrap().get(user).is_some_and(|entry| {
            entry.visible && entry.connections.get(&conn).is_some_and(|s| s == server)
        })
    }

    pub(super) fn update(&self, hub: &Hub, user: &str, conn: u64, server: &str, frame: &Value) {
        let mut map = self.0.lock().unwrap();
        let entry = map.entry(user.to_owned()).or_default();
        let revision = frame["revision"].as_i64().unwrap_or(0);
        if revision >= entry.revision {
            entry.revision = revision;
            entry.visible = frame["visible"] == true;
        }
        entry.connections.insert(conn, server.to_owned());
        entry.apply(hub, user, conn, true);
    }

    pub(super) fn remove(&self, hub: &Hub, user: &str, conn: u64) {
        let mut map = self.0.lock().unwrap();
        let Some(entry) = map.get_mut(user) else {
            return;
        };
        if entry.connections.remove(&conn).is_none() {
            return;
        }
        entry.apply(hub, user, conn, false);
        if entry.connections.is_empty() {
            map.remove(user);
        }
    }
}

impl UserPresence {
    fn apply(&self, hub: &Hub, user: &str, conn: u64, lit: bool) {
        let servers = if self.visible {
            self.connections.values().cloned().collect()
        } else {
            Vec::new()
        };
        hub.announce(
            user,
            conn,
            lit,
            Some(PresenceScope {
                hidden: true,
                always: servers.clone(),
                servers,
                ..Default::default()
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roster_excludes_forced_site_hidden_names_and_other_servers() {
        let hub = Hub::new();
        let a = hub.next_conn();
        hub.set_online("alice", a, &["one"]);
        let b = hub.next_conn();
        hub.announce(
            "bob",
            b,
            true,
            Some(PresenceScope {
                servers: vec!["one".into()],
                always: vec!["one".into()],
                hidden: true,
                ..Default::default()
            }),
        );
        let c = hub.next_conn();
        hub.set_online("chris", c, &["two"]);
        assert!(hub.is_online("one", "bob"));
        assert_eq!(Snapshot::visible(&hub, "one").count, Some(1));
        let before = Snapshot::visible(&hub, "one");
        let remote = Presence::default();
        let d = hub.next_conn();
        remote.update(
            &hub,
            "dana@member.example",
            d,
            "one",
            &json!({"revision":1,"visible":true}),
        );
        assert_eq!(Snapshot::visible(&hub, "one").count, Some(2));
        remote.update(
            &hub,
            "dana@member.example",
            d,
            "one",
            &json!({"revision":2,"visible":false}),
        );
        assert_eq!(Snapshot::visible(&hub, "one"), before);
        for (name, id) in [
            ("alice", a),
            ("bob", b),
            ("chris", c),
            ("dana@member.example", d),
        ] {
            let _ = hub.drop_conn(name, id).await;
        }
    }

    #[tokio::test]
    async fn only_live_servers_see_presence_and_old_keep_cannot_override_hiding() {
        let hub = Hub::new();
        let state = Presence::default();
        let user = "alice@door.example";
        let a = hub.next_conn();
        let b = hub.next_conn();
        let visible = json!({"visible":true,"revision":1});
        state.update(&hub, user, a, "one", &visible);
        assert!(hub.is_online("one", user));
        assert!(state.visible(user, a, "one"));
        assert!(!state.visible(user, b, "one") && !state.visible(user, a, "two"));
        assert!(!hub.is_online("two", user));
        assert!(!hub.shown_anywhere(user));
        state.update(&hub, user, b, "two", &visible);
        assert!(hub.is_online("one", user) && hub.is_online("two", user));
        state.update(&hub, user, b, "two", &json!({"visible":false,"revision":2}));
        state.update(&hub, user, a, "one", &visible);
        assert!(!hub.is_online("one", user) && !hub.is_online("two", user));
        assert!(!state.visible(user, a, "one") && !state.visible(user, b, "two"));
        state.update(&hub, user, a, "one", &json!({"visible":true,"revision":3}));
        state.remove(&hub, user, a);
        let _ = hub.drop_conn(user, a).await;
        assert!(!hub.is_online("one", user) && hub.is_online("two", user));
        assert!(!hub.shown_anywhere(user));
        state.remove(&hub, user, b);
        let _ = hub.drop_conn(user, b).await;
        assert!(!hub.is_online("two", user));
        assert!(state.0.lock().unwrap().is_empty());
    }
}
