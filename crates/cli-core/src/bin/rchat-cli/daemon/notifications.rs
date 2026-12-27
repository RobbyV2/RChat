//! One independent gateway per selected account. Only a local account label
//! and fixed, content-free summaries ever reach the desktop notification bus.
use super::{Exit, Result, SessionAction, sessions::Worker};
use crate::{LocalAccount, discover, name};
use jiff::{Timestamp, tz::TimeZoneDatabase};
use rchat_client::{
    Client, Event, Subscriptions, api,
    wire::{CallPhase, WsEvent},
};
use rchat_notify::{Arrival, PingKind, Place, Rule, Thread, quiet_minute};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::{
    sync::watch::Sender,
    time::{MissedTickBehavior, interval, sleep, timeout},
};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Rules {
    v: Option<i64>,
    servers: BTreeMap<String, Rule>,
    channels: BTreeMap<String, Rule>,
    dms: BTreeMap<String, Rule>,
    threads: BTreeMap<String, bool>,
    kinds: Option<api::PushKinds>,
    quiet_hours: Option<api::QuietHours>,
}

impl Rules {
    async fn fetch(client: &Client) -> Option<Self> {
        let response = timeout(Duration::from_secs(10), client.api().push_rules().send())
            .await
            .ok()?
            .ok()?;
        let rules: Self =
            serde_json::from_value(serde_json::to_value(response.value.rules).ok()?).ok()?;
        (rules.v.unwrap_or(1) == 1).then_some(rules)
    }

    fn quiet(&self, now: Timestamp) -> bool {
        let Some(hours) = &self.quiet_hours else {
            return false;
        };
        static ZONES: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);
        let Ok(zone) = ZONES.get(&hours.zone) else {
            return true;
        };
        if !(0..1440).contains(&hours.start)
            || !(0..1440).contains(&hours.end)
            || hours.start == hours.end
        {
            return true;
        }
        let here = now.to_zoned(zone);
        quiet_minute(
            hours.start as u16,
            hours.end as u16,
            here.hour() as u16 * 60 + here.minute() as u16,
        )
    }

    fn alerts(
        &self,
        scope: &str,
        server: Option<&str>,
        root: Option<i64>,
        arrival: Arrival,
        now: Timestamp,
    ) -> bool {
        let (place, own, parent) = if let Some(id) = scope.strip_prefix('d') {
            (Place::Direct, self.dms.get(id), None)
        } else if let (Some(id), Some(server)) = (scope.strip_prefix('c'), server) {
            (
                Place::Server,
                self.channels.get(id),
                self.servers.get(server),
            )
        } else {
            return false;
        };
        let thread = match root {
            None => Thread::Main,
            Some(root) if self.threads.get(&format!("t{root}")) == Some(&true) => Thread::Followed,
            Some(_) => Thread::Unfollowed,
        };
        place
            .resolve(
                own.copied().unwrap_or_default(),
                parent.copied().unwrap_or_default(),
                now.as_millisecond() as f64,
            )
            .alerts(arrival, false, thread)
    }

    fn notice(&self, event: &WsEvent, user: &str, now: Timestamp) -> Option<Notice> {
        let enabled = |kind: fn(&api::PushKinds) -> Option<bool>| {
            self.kinds.as_ref().and_then(kind).unwrap_or(true)
        };
        let notice = match event {
            WsEvent::Message { at, message }
                if message.author.username != user
                    && matches!(message.kind.as_str(), "user" | "poll") =>
            {
                let (scope, body) = match (at.channel_id, at.dm_id) {
                    (None, Some(dm)) if enabled(|k| k.dms) => {
                        (format!("d{dm}"), "New direct message")
                    }
                    (Some(channel), None) => (format!("c{channel}"), "New channel message"),
                    _ => return None,
                };
                if !self.alerts(
                    &scope,
                    at.server.as_deref(),
                    message.thread_root_id,
                    Arrival::Message,
                    now,
                ) {
                    return None;
                }
                Notice {
                    key: Key::Message(message.id),
                    body,
                }
            }
            WsEvent::Ping { username, ping } if username == user && ping.actor.username != user => {
                match ping.kind {
                    PingKind::FriendRequest if enabled(|k| k.friend_requests) => Notice {
                        key: Key::Request(ping.id),
                        body: "New friend request",
                    },
                    PingKind::Mention | PingKind::Reply => {
                        let body = match ping.kind {
                            PingKind::Mention if enabled(|k| k.mentions) => "New mention",
                            PingKind::Reply if enabled(|k| k.replies) => "New reply",
                            _ => return None,
                        };
                        if !self.alerts(
                            &ping.scope,
                            ping.server.as_deref(),
                            ping.thread_root_id,
                            Arrival::Ping,
                            now,
                        ) {
                            return None;
                        }
                        Notice {
                            key: Key::Message(ping.message_id),
                            body,
                        }
                    }
                    _ => return None,
                }
            }
            WsEvent::CallState {
                dm_id,
                state: CallPhase::Ringing,
                from,
                dm_users,
                ..
            } if from != user
                && dm_users.iter().any(|u| u == user)
                && enabled(|k| k.calls)
                && self.alerts(&format!("d{dm_id}"), None, None, Arrival::Ping, now) =>
            {
                Notice {
                    key: Key::Call(*dm_id),
                    body: "Incoming call",
                }
            }
            _ => return None,
        };
        (!self.quiet(now)).then_some(notice)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Message(i64),
    Request(i64),
    Call(i64),
}
struct Notice {
    key: Key,
    body: &'static str,
}

#[derive(Default)]
struct Recent(VecDeque<(Key, Instant)>);
impl Recent {
    fn allow(&mut self, key: Key, now: Instant) -> bool {
        while self
            .0
            .front()
            .is_some_and(|(_, sent)| now.duration_since(*sent) >= Duration::from_secs(60))
        {
            self.0.pop_front();
        }
        if self.0.len() >= 6 || self.0.iter().any(|(seen, _)| *seen == key) {
            return false;
        }
        self.0.push_back((key, now));
        true
    }
}

fn summary(account: &str) -> String {
    let label = name(account)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!("RChat · {label}")
}

async fn display(account: &str, body: &'static str) -> bool {
    let title = summary(account);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        timeout(Duration::from_secs(3), async {
            notify_rust::Notification::new()
                .appname("RChat")
                .summary(&title)
                .body(body)
                .show_async()
                .await
                .is_ok()
        })
        .await
        .unwrap_or(false)
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        tokio::task::spawn_blocking(move || {
            notify_rust::Notification::new()
                .summary(&title)
                .body(body)
                .show()
                .is_ok()
        })
        .await
        .unwrap_or(false)
    }
}

fn failure(error: rchat_client::Error) -> Exit {
    match error {
        rchat_client::Error::Credential => Exit::SignIn,
        rchat_client::Error::Api(response) if response.api.status == 401 => Exit::SignIn,
        rchat_client::Error::Storage => Exit::Refused,
        _ => Exit::Unreachable,
    }
}

async fn subscriptions(client: &Client, user: &str) -> Result<Subscriptions> {
    let api::AccountView::Me(me) = client.api().me().send().await.map_err(failure)?.value else {
        return Err(Exit::Refused);
    };
    if me.username != user {
        return Err(Exit::Refused);
    }
    let mut subs = Subscriptions::default().encrypted_events();
    for server in me.servers {
        subs = subs.subscribe(server.name);
    }
    let mut cursor = me.servers_cursor.flatten();
    let mut seen = HashSet::new();
    while let Some(after) = cursor.take() {
        if seen.len() >= 40 || !seen.insert(after.clone()) {
            return Err(Exit::Limit);
        }
        let page = client
            .api()
            .list_my_servers(&api::ListMyServersParams {
                cursor: Some(after),
                ..Default::default()
            })
            .send()
            .await
            .map_err(failure)?;
        for server in page.value {
            subs = subs.subscribe(server.name);
        }
        cursor = page.next_cursor;
    }
    Ok(subs)
}

pub(super) struct Progress {
    pub connection: &'static str,
    pub identities: Vec<String>,
}

impl Progress {
    pub(super) fn connecting() -> Self {
        Self {
            connection: "connecting",
            identities: Vec::new(),
        }
    }
}

pub(super) struct Session {
    pub account: LocalAccount,
    pub base: Client,
    pub retention: crate::offline::Retention,
}

async fn connected(
    session: &Session,
    desktop: bool,
    state: &Sender<Progress>,
    recent: &mut Recent,
) -> Result<()> {
    let account = &session.account;
    let base = &session.base;
    let id = account.id.as_deref().ok_or(Exit::SignIn)?;
    let user = account.username.as_deref().ok_or(Exit::SignIn)?;
    discover(base, account.instance_id.as_deref()).await?;
    let client = base
        .restore_session()
        .await
        .map_err(failure)?
        .ok_or(Exit::SignIn)?;
    let subs = subscriptions(&client, user).await?;
    // Listing local slots does not activate a peer transport or choose an
    // interface on the user's behalf. Never present a slot as a live peer.
    let identities = rchat_client::Identity::list(&client)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|slot| rchat_identity::codes::secret_kind_of(slot).is_none())
        .take(8)
        .map(|slot| format!("{id}/{slot}"))
        .collect();
    state.send_modify(|p| p.identities = identities);
    let mut events = client.events(subs).await.map_err(failure)?;
    let (updates, worker) = session.retention.worker(&client);
    tokio::pin!(worker);
    let mut refresh = interval(Duration::from_secs(60));
    refresh.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut rules = None;
    let mut live = false;
    loop {
        tokio::select! {
            // A reconnect can deliver an event immediately after readiness.
            // Refresh the rules before consuming that first queued event.
            biased;
            _ = &mut worker => return Err(Exit::Error),
            _ = refresh.tick(), if desktop && live => {
                rules = Rules::fetch(&client).await;
                state.send_modify(|p| p.connection = if rules.is_some() {"connected"} else {"connected, notifications paused"});
            }
            next = events.next() => {
                let (raw, catch_up) = match next {
                    Some(Ok(Event::Ready | Event::Resumed{..})) => {
                        updates.reconnected();
                        live = true;
                        rules = None;
                        refresh.reset_immediately();
                        state.send_modify(|p| p.connection = "connected");
                        continue;
                    }
                    Some(Ok(Event::Disconnected{..})) => {
                        live = false;
                        rules = None;
                        state.send_modify(|p| p.connection = "disconnected");
                        continue;
                    }
                    Some(Ok(Event::Raw(raw))) => (raw, false),
                    Some(Ok(Event::Message{message,raw})) => (raw, message.catch_up()),
                    Some(Ok(_)) => continue,
                    Some(Err(error)) => {
                        if failure(error)==Exit::SignIn {return Err(Exit::SignIn);}
                        continue;
                    }
                    None => return Err(Exit::Unreachable),
                };
                if matches!(&*raw,WsEvent::TokensRevoked{username} if username==user) {return Err(Exit::SignIn);}
                // Catch-up messages still refresh local copies. They never
                // generate a burst of desktop notifications after reconnect.
                updates.event(&raw);
                if catch_up { continue; }
                if let Some(notice) = rules.as_ref().and_then(|r|r.notice(&raw,user,Timestamp::now()))
                    && recent.allow(notice.key,Instant::now()) && !display(id,notice.body).await {
                    state.send_modify(|p| p.connection = "connected, desktop unavailable");
                }
            }
        }
    }
}

trait Connection {
    fn run(&mut self, state: &Sender<Progress>) -> impl Future<Output = ()> + Send;
}

struct AccountConnection {
    session: Session,
    desktop: bool,
    recent: Recent,
}

impl Connection for AccountConnection {
    async fn run(&mut self, state: &Sender<Progress>) {
        monitor(&self.session, self.desktop, state, &mut self.recent).await;
    }
}

pub(super) async fn watch(session: Session, desktop: bool, worker: Worker) {
    supervise(
        worker,
        AccountConnection {
            session,
            desktop,
            recent: Recent::default(),
        },
    )
    .await;
}

// An explicit park or reconnect cancels the whole connection attempt, including
// a pending discovery request, retry sleep, notification or retention worker.
// Acknowledge only after dropping that future and its gateway receiver.
async fn supervise(mut worker: Worker, mut account: impl Connection) {
    let mut active = true;
    loop {
        let change = {
            let connection = account.run(&worker.state);
            tokio::pin!(connection);
            loop {
                tokio::select! {
                    biased;
                    command = worker.commands.recv() => {
                        let Some(command) = command else { return };
                        if command.reply.is_closed() { continue; }
                        if active && command.action == SessionAction::Start {
                            let _ = command.reply.send(worker.state.borrow().connection);
                            continue;
                        }
                        break command;
                    }
                    _ = &mut connection, if active => return,
                }
            }
        };
        active = change.action != SessionAction::Park;
        let connection = if active { "connecting" } else { "parked" };
        worker.state.send_modify(|p| p.connection = connection);
        let _ = change.reply.send(connection);
    }
}

async fn monitor(session: &Session, desktop: bool, state: &Sender<Progress>, recent: &mut Recent) {
    let mut backoff = Duration::from_secs(5);
    loop {
        let started = Instant::now();
        match connected(session, desktop, state, recent).await {
            Err(Exit::SignIn) => {
                state.send_modify(|p| {
                    p.connection = "sign in required";
                    p.identities.clear();
                });
                return;
            }
            Err(Exit::Refused) => {
                state.send_modify(|p| p.connection = "account verification failed");
                return;
            }
            Err(Exit::Limit) => {
                state.send_modify(|p| p.connection = "server subscription limit reached");
                return;
            }
            _ => {
                state.send_modify(|p| p.connection = "disconnected, retrying");
                if started.elapsed() >= Duration::from_secs(60) {
                    backoff = Duration::from_secs(5);
                }
                sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(300));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::sessions::{self, Handle, Target};
    use serde_json::json;

    #[tokio::test]
    async fn parking_cancels_the_live_gateway_before_reply_and_start_is_idempotent() {
        let (handle, worker) = Handle::new("ann@example".into(), "https://example".into());
        let (changes, mut changed) = tokio::sync::mpsc::unbounded_channel();
        struct Live<'a>(&'a tokio::sync::mpsc::UnboundedSender<&'static str>);
        impl Drop for Live<'_> {
            fn drop(&mut self) {
                let _ = self.0.send("released");
            }
        }
        struct TestConnection(tokio::sync::mpsc::UnboundedSender<&'static str>);
        impl Connection for TestConnection {
            async fn run(&mut self, state: &Sender<Progress>) {
                let _live = Live(&self.0);
                state.send_modify(|p| p.connection = "connected");
                self.0.send("connected").unwrap();
                std::future::pending::<()>().await;
            }
        }
        let run = supervise(worker, TestConnection(changes));
        let client = async move {
            let accounts = [handle];
            let session = |action| {
                sessions::apply(
                    &accounts,
                    Target {
                        account: "ann@example".into(),
                        instance: Some("https://example".into()),
                    },
                    action,
                )
            };
            assert_eq!(changed.recv().await, Some("connected"));
            assert_eq!(
                session(SessionAction::Start).await.unwrap().connection,
                "connected"
            );
            assert!(changed.try_recv().is_err());
            assert_eq!(
                session(SessionAction::Park).await.unwrap().connection,
                "parked"
            );
            assert_eq!(changed.try_recv().unwrap(), "released");
            assert_eq!(
                session(SessionAction::Show).await.unwrap().connection,
                "parked"
            );
            assert!(changed.try_recv().is_err());
            assert_eq!(
                session(SessionAction::Start).await.unwrap().connection,
                "connecting"
            );
            assert_eq!(changed.recv().await, Some("connected"));
            assert_eq!(
                session(SessionAction::Reconnect).await.unwrap().connection,
                "connecting"
            );
            assert_eq!(changed.recv().await, Some("released"));
            assert_eq!(changed.recv().await, Some("connected"));
        };
        timeout(Duration::from_secs(2), async {
            tokio::join!(run, client);
        })
        .await
        .unwrap();
    }

    #[test]
    fn rules_preserve_mutes_inheritance_and_thread_follows() {
        let rules: Rules = serde_json::from_value(json!({
            "servers":{"team":{"level":"all"},"sleep":{"muteUntil":"forever"}},
            "channels":{"5":{"level":"nothing"}},
            "dms":{"2":{"muteUntil":2000}},
            "threads":{"t12":true}
        }))
        .unwrap();
        let now = Timestamp::from_second(1).unwrap();
        assert!(!rules.alerts("d2", None, None, Arrival::Message, now));
        assert!(rules.alerts(
            "d2",
            None,
            None,
            Arrival::Message,
            Timestamp::from_second(2).unwrap()
        ));
        assert!(!rules.alerts("c5", Some("team"), None, Arrival::Ping, now));
        assert!(!rules.alerts("c3", Some("sleep"), None, Arrival::Ping, now));
        assert!(!rules.alerts("c3", Some("team"), Some(7), Arrival::Message, now));
        assert!(rules.alerts("c3", Some("team"), Some(12), Arrival::Message, now));
        assert!(rules.alerts("c3", Some("team"), None, Arrival::Message, now));
    }

    #[test]
    fn ping_is_private_and_checked_against_recipient_and_settings() {
        let ping: WsEvent = serde_json::from_value(json!({
            "type":"ping","username":"ann","ping":{
                "id":9,"scope":"c4","server":"team","kind":"mention","message_id":7,
                "actor":{"username":"someone","display_name":"Someone","avatar_kind":"identicon"},
                "excerpt":"confidential","created_at":0
            }
        }))
        .unwrap();
        let now = Timestamp::from_second(0).unwrap();
        let rules = Rules::default();
        assert!(rules.notice(&ping, "other", now).is_none());
        let notice = rules.notice(&ping, "ann", now).unwrap();
        assert_eq!(notice.body, "New mention");
        let muted: Rules = serde_json::from_value(json!({"kinds":{"mentions":false}})).unwrap();
        assert!(muted.notice(&ping, "ann", now).is_none());
        assert!(!summary("x\n<hi>&").contains(['<', '>', '\n']));
    }

    #[test]
    fn overnight_quiet_time_and_invalid_zone_suppress_notifications() {
        let mut rules: Rules =
            serde_json::from_value(json!({"quiet_hours":{"zone":"UTC","start":1380,"end":30}}))
                .unwrap();
        assert!(rules.quiet(Timestamp::from_second(0).unwrap()));
        assert!(!rules.quiet(Timestamp::from_second(30 * 60).unwrap()));
        rules.quiet_hours.as_mut().unwrap().zone = "unknown".into();
        assert!(rules.quiet(Timestamp::from_second(30 * 60).unwrap()));
    }

    #[test]
    fn notifications_are_deduplicated_and_limited_per_account() {
        let now = Instant::now();
        let mut account = Recent::default();
        assert!(account.allow(Key::Message(5), now));
        assert!(!account.allow(Key::Message(5), now));
        for id in 0..5 {
            assert!(account.allow(Key::Message(id), now));
        }
        assert!(!account.allow(Key::Message(6), now));
        assert!(Recent::default().allow(Key::Message(6), now));
        assert!(account.allow(Key::Message(5), now + Duration::from_secs(60)));
    }
}
