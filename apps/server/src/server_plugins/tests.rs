use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rchat_server_api::points::message::{Create1, Edit1};
use rchat_server_api::{Answer, OnFail, Refusal, Step};
use serde_json::json;

use super::*;
use crate::api::messages::{EditReq, SendReq, SendTo, edit_message, load_broadcast, send_to};
use crate::api::test_util::{add_member, done, temp_state};
use crate::api::{ApiError, Authed, Message};
use crate::db::{NewUser, User, get_user};

#[derive(Debug, PartialEq)]
enum Notice {
    Added(i64, String, String, String),
    Deleted(i64, rchat_server_api::DeletedBy),
}

struct Activity {
    events: tokio::sync::mpsc::Sender<Notice>,
    inspected: Arc<AtomicUsize>,
}

impl Plugin for Activity {
    fn about(&self) -> About {
        About::feature(
            "Activity",
            "Checks reactions and records successful changes.",
        )
    }

    fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
        use rchat_server_api::points::{message::Deleted1, reaction::Add1};
        let inspected = self.inspected.clone();
        r.before::<Add1, _, _>(move |ctx, message| {
            inspected.fetch_add(1, Ordering::Relaxed);
            async move {
                let emoji = message.reaction().unwrap().emoji();
                assert!(message.text().is_none());
                if ctx
                    .domain_setting(ctx.domain().unwrap(), "blocked")
                    .as_deref()
                    == Some(emoji)
                {
                    return Step::Refuse(Refusal::rule("Choose a different reaction."));
                }
                Step::Go(message)
            }
        })
        .on_fail(OnFail::Refuse);
        let events = self.events.clone();
        r.event::<Add1, _, _>(move |_, message| {
            let events = events.clone();
            async move {
                let metadata = message.reaction().unwrap();
                let _ = events
                    .send(Notice::Added(
                        message.id(),
                        message.author().username().to_owned(),
                        metadata.actor().username().to_owned(),
                        metadata.emoji().to_owned(),
                    ))
                    .await;
            }
        });
        let events = self.events.clone();
        r.event::<Deleted1, _, _>(move |_, deleted| {
            let events = events.clone();
            async move {
                let _ = events
                    .send(Notice::Deleted(deleted.id(), deleted.by()))
                    .await;
            }
        });
        Ok(())
    }
}

async fn notice(rx: &mut tokio::sync::mpsc::Receiver<Notice>) -> Notice {
    tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("plugin event")
        .expect("live plugin")
}

#[tokio::test]
async fn authorized_reactions_and_deletes_report_only_committed_changes() {
    use crate::api::{messages::delete_message, reactions::add_reaction};
    use rchat_server_api::DeletedBy;
    let (mut state, path) = temp_state("plugin_reactions").await;
    let alice = user(&state, "alice", false).await;
    let bob = user(&state, "bob", false).await;
    let channel: i64 = sqlx::query_scalar("SELECT id FROM channels WHERE server='rchat' LIMIT 1")
        .fetch_one(&state.db)
        .await
        .unwrap();
    add_member(&state.db, "rchat", "alice", 0, 0, 1).await;
    let (events, mut rx) = tokio::sync::mpsc::channel(8);
    let plugin: &'static Activity = Box::leak(Box::new(Activity {
        events,
        inspected: Arc::default(),
    }));
    let entries = describe(&[("check", plugin)], &[BUILD]).unwrap().leak();
    sqlx::query("INSERT INTO settings(key,value) VALUES('plugin.check.settings',$1)")
        .bind(json!([{"key":"blocked","domain":0,"value":"\u{2764}\u{fe0f}"}]).to_string())
        .execute(&state.db)
        .await
        .unwrap();
    state.server_plugins = Some(Runtime::start(&state, entries).await.unwrap());
    let posted = send_to(
        &state,
        &alice,
        SendTo::Channel(channel),
        SendReq::text("hello".into(), None),
        None,
    )
    .await
    .unwrap();
    let react = |emoji: &str| {
        add_reaction(
            State(state.clone()),
            Path((posted.id, emoji.to_owned())),
            Authed(bob.clone()),
        )
    };
    // A DM takes the ordinary DM gate even when a handler would reject
    // this emoji in a channel. There is no plugin account for that request.
    let dm: i64 =
        sqlx::query_scalar("INSERT INTO dms(user_a,user_b) VALUES('alice','bob') RETURNING id")
            .fetch_one(&state.db)
            .await
            .unwrap();
    let direct: i64 = sqlx::query_scalar("INSERT INTO messages(dm_id,author,content,created_at) VALUES($1,'alice','direct',1) RETURNING id")
        .bind(dm).fetch_one(&state.db).await.unwrap();
    let _ = add_reaction(
        State(state.clone()),
        Path((direct, "\u{2764}".into())),
        Authed(bob.clone()),
    )
    .await
    .unwrap();
    let _ = delete_message(State(state.clone()), Path(direct), Authed(alice.clone()))
        .await
        .unwrap();
    assert!(react("\u{1f44d}").await.is_err());
    assert_eq!(plugin.inspected.load(Ordering::Relaxed), 0);
    add_member(&state.db, "rchat", "bob", 0, 0, 1).await;
    let refusal = react("\u{2764}").await.err().unwrap();
    assert_eq!(
        refusal.reason().unwrap().kind,
        crate::api::ReasonKind::Blocked
    );
    for _ in 0..2 {
        let _ = react("\u{1f44d}").await.unwrap();
    }
    assert_eq!(
        notice(&mut rx).await,
        Notice::Added(posted.id, "alice".into(), "bob".into(), "\u{1f44d}".into())
    );
    let saved: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reactions WHERE message_id=$1")
        .bind(posted.id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(saved, 1);
    {
        use crate::api::access::{Proof, resolve_message};
        let message = resolve_message(&state.db, posted.id, Some(&alice), &Proof::none())
            .await
            .unwrap();
        let right = message.delete_right(&state.db).await.unwrap();
        let mut connection = state.db.acquire().await.unwrap();
        let staff = crate::api::audit::Actor::test_staff();
        assert!(
            actions::deletion(&state, &mut connection, &alice, &right, Some(&staff))
                .await
                .unwrap()
                .is_none()
        );
    }
    assert!(
        delete_message(State(state.clone()), Path(posted.id), Authed(bob))
            .await
            .is_err()
    );
    let _ = delete_message(State(state.clone()), Path(posted.id), Authed(alice))
        .await
        .unwrap();
    assert_eq!(
        notice(&mut rx).await,
        Notice::Deleted(posted.id, DeletedBy::Author)
    );
    assert!(rx.try_recv().is_err());
    done(state, path).await;
}

#[derive(Default)]
struct Check {
    creates: Arc<AtomicUsize>,
    edits: Arc<AtomicUsize>,
    stored: Arc<AtomicUsize>,
}

impl Plugin for Check {
    fn about(&self) -> About {
        assert!(Authority::claim().is_none());
        About::feature("Check", "Checks the text of a post.")
    }

    fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
        let calls = self.creates.clone();
        r.before::<Create1, _, _>(move |ctx, mut draft| {
            calls.fetch_add(1, Ordering::Relaxed);
            async move {
                assert_eq!(ctx.setting("password_hash"), None);
                assert_eq!(ctx.setting("on").as_deref(), Some("1"));
                assert_eq!(draft.author().username(), "alice");
                assert_eq!(ctx.account_key(draft.author()).len(), 32);
                match draft.text() {
                    Some("refuse") => return Step::Refuse(Refusal::rule("Post refused.")),
                    Some("panic") => panic!("test a failed check"),
                    Some("too long") => draft.set_text("x".repeat(100_000)),
                    Some("rewrite") => draft.set_text("accepted"),
                    _ => {}
                }
                Step::Go(draft)
            }
        })
        .on_fail(OnFail::Refuse);
        let stored = self.stored.clone();
        let retained = Arc::new(std::sync::Mutex::new(None));
        r.around::<Create1, _, _>(move |_, draft, next| {
            let stored = stored.clone();
            let retained = retained.clone();
            async move {
                if draft.text() == Some("retain") {
                    *retained.lock().unwrap() = Some(next);
                    return Err(Refusal::conflict("No store."));
                }
                drop(retained.lock().unwrap().take());
                let row = next.run(draft).await?;
                stored.fetch_add(1, Ordering::Relaxed);
                Ok(Answer::pass(row))
            }
        });
        let edits = self.edits.clone();
        r.before::<Edit1, _, _>(move |_, mut draft| {
            edits.fetch_add(1, Ordering::Relaxed);
            async move {
                assert_eq!(draft.old_text(), Some("accepted"));
                if draft.text() == Some("refuse") {
                    return Step::Refuse(Refusal::rule("Edit refused."));
                }
                draft.set_text("updated");
                Step::Go(draft)
            }
        })
        .on_fail(OnFail::Refuse);
        Ok(())
    }
}

const BUILD: BuildInfo = BuildInfo {
    id: "check",
    version: "1.2.3",
    tier: "stable",
    source: "plugins/local/check",
    hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
};

#[test]
fn the_build_list_is_checked_and_has_no_health_or_source_information() {
    let check: &'static Check = Box::leak(Box::new(Check::default()));
    let plugins: &[Compiled] = &[("check", check)];
    let entries = describe(plugins, &[BUILD]).unwrap();
    assert_eq!(
        serde_json::to_value(entries[0].disclosure()).unwrap(),
        json!({
            "id": "check", "name": "Check", "version": "1.2.3",
            "tier": "stable", "kind": "feature", "hash": BUILD.hash
        })
    );
    assert_eq!(entries[0].setting.env, "PLUGIN_CHECK");
    assert_eq!(entries[0].options.env, "PLUGIN_CHECK_SETTINGS");
    assert!(!entries[0].options.public && entries[0].options.security);
    let inventory = [entries[0].disclosure()];
    let json: serde_json::Value = serde_json::from_str(&format_plugins(&inventory, true)).unwrap();
    assert_eq!(json, json!(inventory));
    let text = format_plugins(&inventory, false);
    assert!(text.contains(BUILD.id) && text.contains(BUILD.version) && text.contains(BUILD.hash));
    assert!(!text.contains(BUILD.source));
    assert!(!entries[0].setting.public);
    assert!(entries[0].setting.security);
    assert!(
        describe(
            plugins,
            &[BuildInfo {
                id: "other",
                ..BUILD
            }]
        )
        .is_err()
    );
    assert!(
        describe(
            plugins,
            &[BuildInfo {
                hash: "fake",
                ..BUILD
            }]
        )
        .is_err()
    );
    assert!(describe(&[("check", check), ("check", check)], &[]).is_err());
    assert!(describe(&[("check", check), ("check_more", check)], &[]).is_err());
}

#[test]
fn options_reject_ambiguous_or_unbounded_rows() {
    let entries = describe(
        &[("check", Box::leak(Box::new(Check::default())))],
        &[BUILD],
    )
    .unwrap();
    for rows in [
        json!([{"key":"limit","value":"a"},{"key":"limit","value":"b"}]),
        json!([{"key":"limit","value":"a","account":"alice","domain":4}]),
        json!([{"key":"limit","value":"a","account":"0".repeat(32)}]),
        json!([{"key":"limit","value":"a","domain":-1}]),
        json!([{"key":"limit","value":"a","user":42}]),
        json!([{"key":"on","value":"1"}]),
        json!([{"key":"secret_api","value":"bad"}]),
        json!([{"key":"limit","value":"a".repeat(257)}]),
        serde_json::Value::Array(
            (0..65)
                .map(|n| json!({"key":format!("key{n}"),"value":"1"}))
                .collect(),
        ),
    ] {
        let values = std::collections::HashMap::from([(
            "plugin.check.settings".to_owned(),
            rows.to_string(),
        )]);
        assert!(options::Options::parse(&entries, &values).is_err());
    }
}

#[test]
fn account_changes_notify_once_per_plugin_key_and_domain() {
    use rchat_server_api::SettingScope;
    let plugin: &'static Check = Box::leak(Box::new(Check::default()));
    let entries = describe(&[("check", plugin)], &[BUILD]).unwrap();
    let seal = authority().unwrap().seal();
    let rows = json!([
        {"key":"mode","domain":3,"account":"1".repeat(32),"value":"first"},
        {"key":"mode","domain":3,"account":"2".repeat(32),"value":"second"},
        {"key":"mode","domain":4,"account":"1".repeat(32),"value":"third"}
    ]);
    let values =
        std::collections::HashMap::from([("plugin.check.settings".into(), rows.to_string())]);
    let set = options::Options::parse(&entries, &values).unwrap();
    let empty = options::Options::default();
    let notices = [3, 4].map(|id| {
        (
            "check",
            "mode".to_owned(),
            SettingScope::Account(DomainId::issue(seal, id)),
        )
    });
    assert_eq!(empty.changes(&set, seal), notices);
    assert_eq!(set.changes(&empty, seal), notices);
    assert!(set.changes(&set, seal).is_empty());
}

#[test]
fn options_are_bound_to_the_plugin_domain_account_and_handler_call() {
    use rchat_server_api::{Ctx, seal::polling};
    let check: &'static Check = Box::leak(Box::new(Check::default()));
    let entries = describe(&[("check", check), ("notes", check)], &[])
        .unwrap()
        .leak();
    let (live, host) = register(entries, [7; 32]).unwrap();
    let seal = authority().unwrap().seal();
    let alice = AccountRef::issue(seal, 100, "alice", "Alice");
    let account = host.account_key("check", &alice);
    let values = std::collections::HashMap::from([
        (
            "plugin.check.settings".into(),
            json!([
                {"key":"mode","value":"site"},
                {"key":"mode","value":"domain","domain":7},
                {"key":"mode","value":"personal","domain":7,"account":account}
            ])
            .to_string(),
        ),
        (
            "plugin.notes.settings".into(),
            json!([{"key":"mode","value":"separate"}]).to_string(),
        ),
        ("password_hash".into(), "never".into()),
    ]);
    *host.options.write().unwrap() = options::Options::parse(entries, &values).unwrap();
    let domain = DomainId::issue(seal, 7);
    let other = DomainId::issue(seal, 9);
    let issue = |id, plugin, domain, account| {
        let viewer = Caller::issue(seal, account, false, domain);
        Ctx::__new(seal, plugin, host.clone()).__for_call(seal, id, Some(&viewer))
    };
    let a = live.next_call();
    let ctx = issue(a, "check", domain, Some(alice.clone()));
    assert_eq!(ctx.domain(), None);
    {
        let _active = polling(seal, a);
        assert_eq!(ctx.setting("mode").as_deref(), Some("site"));
        assert_eq!(
            ctx.domain_setting(domain, "mode").as_deref(),
            Some("personal")
        );
        assert_eq!(ctx.domain_setting(other, "mode"), None);
        assert_eq!(ctx.domain_setting(domain, "password_hash"), None);
        let other_plugin = issue(a, "notes", domain, Some(alice.clone()));
        assert_eq!(
            other_plugin.domain_setting(domain, "mode").as_deref(),
            Some("separate")
        );
    }
    let b = live.next_call();
    let _active = polling(seal, b);
    assert_eq!(ctx.setting("mode"), None);
    assert_eq!(ctx.domain_setting(domain, "mode"), None);
    let reused = AccountRef::issue(seal, 101, "alice", "Alice");
    let fresh = issue(b, "check", domain, Some(reused));
    assert_eq!(
        fresh.domain_setting(domain, "mode").as_deref(),
        Some("domain")
    );
    let moved = issue(b, "check", other, Some(alice));
    assert_eq!(moved.domain_setting(other, "mode").as_deref(), Some("site"));
    assert_eq!(moved.domain_setting(domain, "mode"), None);
    live.set_on("check", false);
    assert_eq!(fresh.domain_setting(domain, "mode"), None);
}

async fn user(state: &AppState, name: &str, admin: bool) -> User {
    NewUser::plain(name).admin(admin).add(&state.db).await;
    get_user(&state.db, name).await.unwrap().unwrap()
}

#[derive(Default)]
struct Lifecycle {
    checks: Arc<AtomicUsize>,
    events: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Plugin for Lifecycle {
    fn about(&self) -> About {
        About::feature("Topics", "Give new channels an initial topic.")
    }

    fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
        use rchat_server_api::points::{channel, instance, settings};
        let checks = self.checks.clone();
        r.before::<channel::Create1, _, _>(move |_, mut draft| {
            checks.fetch_add(1, Ordering::Relaxed);
            async move {
                match draft.name() {
                    "blocked" => return Step::Refuse(Refusal::rule("Choose another name.")),
                    "oversized" => draft.set_topic("x".repeat(crate::api::TOPIC_MAX + 1)),
                    _ => draft.set_topic("  Welcome\r\n  "),
                }
                Step::Go(draft)
            }
        })
        .on_fail(OnFail::Refuse);
        let events = self.events.clone();
        r.event::<channel::Create1, _, _>(move |_, created| {
            let events = events.clone();
            async move {
                let id = created.place().channel().unwrap();
                let topic = created.topic().unwrap();
                events.lock().unwrap().push(format!("created {id} {topic}"));
            }
        });
        let events = self.events.clone();
        r.event::<channel::Deleted1, _, _>(move |_, deleted| {
            let events = events.clone();
            async move {
                events.lock().unwrap().push(format!(
                    "deleted {} {}",
                    deleted.server(),
                    deleted.id()
                ));
            }
        });
        let events = self.events.clone();
        r.event::<settings::Changed1, _, _>(move |_, change| {
            let events = events.clone();
            async move {
                events.lock().unwrap().push(format!(
                    "changed {} {:?}",
                    change.key(),
                    change.scope()
                ));
            }
        });
        let events = self.events.clone();
        r.event::<instance::Started1, _, _>(move |ctx, _| {
            let events = events.clone();
            async move {
                let mode = ctx.setting("mode").unwrap_or_default();
                events.lock().unwrap().push(format!("started {mode}"));
            }
        });
        let events = self.events.clone();
        r.event::<instance::Stopping1, _, _>(move |_, _| {
            let events = events.clone();
            async move {
                events.lock().unwrap().push("stopping".into());
            }
        });
        Ok(())
    }
}

#[tokio::test]
async fn channel_hooks_only_report_public_committed_member_actions() {
    use crate::api::servers::{create_channel, delete_channel};
    let (mut state, path) = temp_state("plugin_channels").await;
    let alice = user(&state, "alice", false).await;
    let bob = user(&state, "bob", false).await;
    let staff = user(&state, "operator", true).await;
    add_member(&state.db, "rchat", "alice", 1, 0, 1).await;
    add_member(&state.db, "rchat", "bob", 0, 0, 1).await;
    let plugin: &'static Lifecycle = Box::leak(Box::new(Lifecycle::default()));
    let entries = describe(&[("check", plugin)], &[BUILD]).unwrap().leak();
    state.server_plugins = Some(Runtime::start(&state, entries).await.unwrap());
    started(&state);
    let create = |who: &User, name: &str, private: bool| {
        let req = serde_json::from_value(json!({"name":name, "restrict_view":private})).unwrap();
        create_channel(
            State(state.clone()),
            Authed(who.clone()),
            Path("rchat".into()),
            Json(req),
        )
    };
    let remove =
        |who: &User, id| delete_channel(State(state.clone()), Authed(who.clone()), Path(id));

    assert!(create(&bob, "forbidden", false).await.is_err());
    let private = create(&alice, "private", true).await.unwrap().0;
    assert_eq!(private.topic, None);
    let _ = remove(&alice, private.id).await.unwrap();
    let admin = create(&staff, "by-staff", false).await.unwrap().0;
    assert_eq!(admin.topic, None);
    let _ = remove(&staff, admin.id).await.unwrap();
    assert_eq!(plugin.checks.load(Ordering::Relaxed), 0);

    let blocked = create(&alice, "blocked", false).await.err().unwrap();
    assert_eq!(blocked.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        blocked.reason().unwrap().kind,
        crate::api::ReasonKind::Blocked
    );
    assert!(create(&alice, "oversized", false).await.is_err());
    let new = create(&alice, "plans", false).await.unwrap().0;
    assert_eq!(new.topic.as_deref(), Some("Welcome"));
    let saved: String = sqlx::query_scalar("SELECT topic FROM channels WHERE id=$1")
        .bind(new.id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(saved, "Welcome");
    assert!(create(&alice, "plans", false).await.is_err());
    assert!(remove(&bob, new.id).await.is_err());
    {
        use crate::api::access::{Proof, resolve_channel};
        // A grant obtained before the layout lock must not hide a membership
        // removal that is visible only on the channel writer's connection.
        let channel = resolve_channel(&state.db, new.id, Some(&alice), &Proof::none())
            .await
            .unwrap();
        let managed = channel.manage(&state.db).await.unwrap();
        let mut tx = state.db.begin().await.unwrap();
        crate::db::lock_server(&mut tx, "rchat").await.unwrap();
        assert!(
            channels::deleting(&state, &mut tx, &managed)
                .await
                .unwrap()
                .is_some()
        );
        sqlx::query("DELETE FROM members WHERE server = 'rchat' AND username = 'alice'")
            .execute(&mut *tx)
            .await
            .unwrap();
        assert!(
            channels::deleting(&state, &mut tx, &managed)
                .await
                .unwrap()
                .is_none()
        );
        tx.rollback().await.unwrap();
    }
    let _ = remove(&alice, new.id).await.unwrap();
    assert!(remove(&alice, new.id).await.is_err());
    let before = plugin.checks.load(Ordering::Relaxed);
    sqlx::query("INSERT INTO e2ee_spaces(id,server,generation,state,created_by,created_at,updated_at) VALUES('space','rchat',1,'on','alice',1,1)")
        .execute(&state.db).await.unwrap();
    let encrypted = create(&alice, "encrypted", false).await.unwrap().0;
    assert_eq!(encrypted.topic, None);
    let _ = remove(&alice, encrypted.id).await.unwrap();
    assert_eq!(plugin.checks.load(Ordering::Relaxed), before);
    stopping(&state, None).await;
    assert_eq!(
        *plugin.events.lock().unwrap(),
        [
            "started ".to_owned(),
            format!("created {} Welcome", new.id),
            format!("deleted rchat {}", new.id),
            "stopping".to_owned()
        ]
    );
    done(state, path).await;
}

#[tokio::test]
async fn applied_controls_invalidate_keys_once_and_malformed_reloads_keep_the_prior_snapshot() {
    let (mut state, path) = temp_state("plugin_lifecycle").await;
    let plugin: &'static Lifecycle = Box::leak(Box::new(Lifecycle::default()));
    let entries = describe(&[("check", plugin)], &[BUILD]).unwrap().leak();
    let put = |rows: serde_json::Value| {
        sqlx::query(
            "INSERT INTO settings(key,value) VALUES('plugin.check.settings',$1)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        )
        .bind(rows.to_string())
        .execute(&state.db)
    };
    put(json!([{"key":"mode","value":"initial"}]))
        .await
        .unwrap();
    state.server_plugins = Some(Runtime::start(&state, entries).await.unwrap());
    started(&state);
    stopping(&state, None).await;
    state.server_plugins = Some(Runtime::start(&state, entries).await.unwrap());
    started(&state);
    let runtime = state.server_plugins.as_ref().unwrap();
    let initial = runtime.live.generation();
    put(json!([{"key":"mode","value":"initial"}, {"key":"style","domain":42,"value":"round"}]))
        .await
        .unwrap();
    reloaded(&state).await;
    let changed = runtime.live.generation();
    assert!(changed > initial);
    put(json!([{"key":"style","domain":42,"value":"round"}, {"key":"mode","value":"initial"}]))
        .await
        .unwrap();
    reloaded(&state).await;
    assert_eq!(runtime.live.generation(), changed);
    put(json!([{"key":"secret_key","value":"invalid"}]))
        .await
        .unwrap();
    assert!(runtime.refresh(&state.db).await.is_err());
    assert_eq!(runtime.live.generation(), changed);
    assert_eq!(
        runtime.host.setting("check", "mode").as_deref(),
        Some("initial")
    );
    put(json!([{"key":"mode","value":"initial"}]))
        .await
        .unwrap();
    reloaded(&state).await;
    stopping(&state, None).await;
    assert_eq!(
        *plugin.events.lock().unwrap(),
        [
            "started initial",
            "stopping",
            "started initial",
            "changed style Domain(DomainId(42))",
            "changed style Domain(DomainId(42))",
            "stopping"
        ]
    );
    done(state, path).await;
}

async fn change(state: &AppState, user: &User, id: i64, text: &str) -> Result<Message, ApiError> {
    let edit: EditReq = serde_json::from_value(json!({"content": text})).unwrap();
    edit_message(
        State(state.clone()),
        Path(id),
        Authed(user.clone()),
        Json(edit),
    )
    .await
    .map(|m| m.0)
}

#[tokio::test]
async fn checks_wrap_the_authorized_store_and_the_switch_survives_a_restart() {
    let (mut state, path) = temp_state("server_plugin_messages").await;
    let check: &'static Check = Box::leak(Box::new(Check::default()));
    let entries: &'static [Entry] = describe(&[("check", check)], &[BUILD]).unwrap().leak();
    let alice = user(&state, "alice", true).await;
    let bob = user(&state, "bob", false).await;
    let cid: i64 = sqlx::query_scalar("SELECT id FROM channels WHERE server = 'rchat' LIMIT 1")
        .fetch_one(&state.db)
        .await
        .unwrap();
    add_member(&state.db, "rchat", "alice", 0, 0, 1).await;
    state.server_plugins = Some(Runtime::start(&state, entries).await.unwrap());
    let send = |user: &User, text: &str| {
        let user = user.clone();
        let state = state.clone();
        let req = SendReq::text(text.to_owned(), None);
        async move { send_to(&state, &user, SendTo::Channel(cid), req, None).await }
    };
    assert!(send(&bob, "rewrite").await.is_err());
    assert_eq!(check.creates.load(Ordering::Relaxed), 0);
    let refused = send(&alice, "refuse").await.err().unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.reason().unwrap().kind,
        crate::api::ReasonKind::Blocked
    );
    assert_eq!(
        refused.reason().unwrap().rule_message.as_deref(),
        Some("Post refused.")
    );
    let retained = tokio::time::timeout(std::time::Duration::from_secs(5), send(&alice, "retain"))
        .await
        .expect("an expired Next must not keep the caller waiting");
    let conflict = retained.err().unwrap();
    assert_eq!(conflict.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        conflict.reason().unwrap().kind,
        crate::api::ReasonKind::Blocked
    );
    assert_eq!(
        send(&alice, "panic").await.err().unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(send(&alice, "too long").await.is_err());
    let posted = send(&alice, "rewrite").await.unwrap();
    assert_eq!(posted.content, "accepted");
    assert_eq!(check.stored.load(Ordering::Relaxed), 1);
    add_member(&state.db, "rchat", "bob", 0, 0, 1).await;
    assert!(change(&state, &bob, posted.id, "other").await.is_err());
    assert_eq!(check.edits.load(Ordering::Relaxed), 0);
    assert!(change(&state, &alice, posted.id, "refuse").await.is_err());
    let edited = change(&state, &alice, posted.id, "edit").await.unwrap();
    assert_eq!(edited.content, "updated");
    assert_eq!(check.edits.load(Ordering::Relaxed), 2);
    let stored: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM messages WHERE author = 'alice' AND kind = 'user'")
            .fetch_all(&state.db)
            .await
            .unwrap();
    assert_eq!(stored, [posted.id]);
    let read_back = load_broadcast(&state.db, posted.id).await.unwrap().unwrap();
    assert_eq!(read_back.content, "updated");

    assert!(
        admin_list(State(state.clone()), Authed(bob.clone()))
            .await
            .is_err()
    );
    let off = |user: &User| {
        admin_switch(
            State(state.clone()),
            Path("check".into()),
            Authed(user.clone()),
            Json(Switch { on: false }),
        )
    };
    assert!(off(&bob).await.is_err());
    sqlx::query("INSERT INTO settings(key, value) VALUES('env:pinned', 'plugin.check') ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .execute(&state.db).await.unwrap();
    assert_eq!(
        off(&alice).await.err().unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    assert!(state.server_plugins.as_ref().unwrap().live.is_on("check"));
    // The operator may restart a failing check without changing its pinned
    // switch. A routine refresh must leave the alert up until that action.
    let runtime = state.server_plugins.as_ref().unwrap();
    for _ in 0..rchat_server_plugin_host::live::STRIKES_OFF {
        runtime.live.late("check", "message.create");
    }
    runtime.refresh(&state.db).await.unwrap();
    assert!(runtime.live.alerting("check"));
    let before = crate::db::instance::setting(&state.db, "plugin.check")
        .await
        .unwrap();
    let recovered = admin_switch(
        State(state.clone()),
        Path("check".into()),
        Authed(alice.clone()),
        Json(Switch { on: true }),
    )
    .await
    .unwrap()
    .0;
    assert!(recovered.on && recovered.pinned && !recovered.alerting);
    assert_eq!((recovered.strikes, recovered.late), (0, 0));
    assert_eq!(
        crate::db::instance::setting(&state.db, "plugin.check")
            .await
            .unwrap(),
        before
    );
    sqlx::query("UPDATE settings SET value = '' WHERE key = 'env:pinned'")
        .execute(&state.db)
        .await
        .unwrap();
    let row = off(&alice).await.unwrap().0;
    assert_eq!(row.state, "off");
    assert!(row.fails_closed);
    assert_eq!(send(&alice, "refuse").await.unwrap().content, "refuse");
    let restarted = Runtime::start(&state, entries).await.unwrap();
    assert!(!restarted.live.is_on("check"));
    let edits: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM instance_audit WHERE action = 'settings.change' AND target = 'plugin.check'")
        .fetch_one(&state.db).await.unwrap();
    assert_eq!(edits, 2);
    done(state, path).await;
}
