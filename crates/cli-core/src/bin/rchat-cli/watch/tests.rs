use super::*;
use crate::messages::test_support::{client, message};
use axum::{Json, Router, routing::get};
use clap::Parser;
use rchat_cli_core::output::{Fields, Reveal};
use rchat_client::wire::close;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Parser)]
struct Command {
    #[command(flatten)]
    args: Args,
}

fn parse(words: &[&str]) -> Result<Args> {
    let mut args = Command::try_parse_from(std::iter::once("watch").chain(words.iter().copied()))
        .map_err(|_| Exit::Usage)?
        .args;
    args.validate()?;
    Ok(args)
}

fn watch(client: Client, words: &[&str]) -> Watch {
    Watch {
        args: parse(words).unwrap(),
        client,
        me: "ada".into(),
        window: None,
        calls: BTreeMap::new(),
    }
}

fn event(value: Value) -> WsEvent {
    serde_json::from_value(value).unwrap()
}

#[test]
fn topic_scopes_are_checked_before_account_selection() {
    for words in [
        &["messages"][..],
        &["messages", "--channel", "0"],
        &["messages", "--limit", "51", "7"],
        &["messages", "--dm", "7", "--server", "garden"],
        &["messages", "@ada", "--server", "garden"],
        &["messages", "7", "--dm", "8"],
        &["friends", "--server", "garden"],
        &["unreads", "--channel", "5"],
        &["members", "--user", "bob", "garden"],
        &["server"],
        &["presence", "--user", "ada"],
        &["server", "a", "--server", "b"],
        &["unrecognized"],
    ] {
        assert!(matches!(parse(words), Err(Exit::Usage)), "{words:?}");
    }
    assert_eq!(
        parse(&["messages", "--dm", "5"]).unwrap().target.as_deref(),
        Some("dm:5")
    );
    let args = parse(&["presence", "Garden", "--user", "Ada", "--user", "ada"]).unwrap();
    assert_eq!(args.server.as_deref(), Some("garden"));
    assert_eq!(args.users, ["ada"]);
    assert_eq!(
        parse(&["messages", "#general", "--server", "Garden"])
            .unwrap()
            .target
            .as_deref(),
        Some("garden#general")
    );
}

#[tokio::test]
async fn thread_parent_and_both_message_destinations_must_match() {
    let window = Window {
        chat: Conversation {
            client: client(Router::new()).await,
            place: Place::Thread(8),
            device: None,
        },
        parent: Place::Channel(7),
    };
    let mut post = message(9);
    post["thread_root_id"] = json!(8);
    let mut row = json!({"type":"message", "server":"garden", "channel_id":7, "message":post});
    assert!(window.changed(&event(row.clone()), Some("garden")));
    assert!(!window.changed(&event(row.clone()), Some("other")));
    row["message"]["thread_root_id"] = json!(10);
    assert!(!window.changed(&event(row.clone()), Some("garden")));
    row["message"]["thread_root_id"] = json!(8);
    row["message"]["channel_id"] = json!(6);
    assert!(!window.changed(&event(row.clone()), Some("garden")));
    row["message"]["channel_id"] = json!(7);
    row["dm_id"] = json!(7);
    assert!(!window.changed(&event(row), Some("garden")));
    let mut dm = message(12);
    dm["channel_id"] = Value::Null;
    dm["dm_id"] = json!(7);
    let edit = event(json!({"type":"message_updated","message":dm}));
    assert!(!window.changed(&edit, Some("garden")));
    let dm = Window {
        chat: Conversation {
            place: Place::Dm(7),
            ..window.chat
        },
        parent: Place::Dm(7),
    };
    assert!(dm.changed(&edit, None));
}

#[tokio::test]
async fn named_presence_only_reads_and_emits_the_selected_accounts() {
    let client = client(Router::new().route(
        "/api/v1/servers/garden/members",
        get(
            |axum::extract::Query(q): axum::extract::Query<BTreeMap<String, String>>| async move {
                assert_eq!(q["usernames"], "ada");
                Json(["ada", "bob"].map(|username| {
                    json!({
                        "username":username, "display_name":"Private", "avatar_kind":"identicon",
                        "online":true, "is_admin":true, "is_creator":false, "role_ids":[], "perms":0
                    })
                }))
            },
        ),
    ))
    .await;
    let mut watch = watch(client, &["presence", "garden", "--user", "ada"]);
    assert_eq!(
        watch.snapshot().await.unwrap(),
        json!([{"username":"ada","online":true}])
    );
    let change = |server: &str, username: &str| WsEvent::PresenceChanged {
        server: server.into(),
        username: username.into(),
        online: false,
        online_count: 0,
    };
    assert!(watch.changed(&change("garden", "ada")));
    assert!(!watch.changed(&change("garden", "bob")));
    assert!(!watch.changed(&change("other", "ada")));
}

#[tokio::test]
async fn snapshots_and_patches_guard_the_entire_value_before_comparing() {
    let watch = watch(client(Router::new()).await, &["me"]);
    let mut output = stream::Output::new(&watch).unwrap();
    let mut records = Vec::new();
    let mut emit = |record: &Value| {
        let shown =
            Fields::default().render(&serde_json::to_vec(record).unwrap(), Reveal::Withhold)?;
        let line = shown.public_json().unwrap();
        assert!(!line.contains(['\n', '\r', '\u{1b}', '\u{85}', '\u{202e}', '\u{2028}']));
        records.push(serde_json::from_str::<Value>(line).unwrap());
        Ok(true)
    };
    let initial = json!({"bio":"x\n\r\u{1b}\u{85}\u{202e}\u{2028}"});
    output.publish(initial.clone(), &mut emit).unwrap();
    output.publish(initial.clone(), &mut emit).unwrap();
    output
        .publish(
            json!({"bio":"echo","nested":{"credential":"echo"}}),
            &mut emit,
        )
        .unwrap();
    output
        .publish(json!({"bio":"next","nested":{"token":"next"}}), &mut emit)
        .unwrap();
    output.publish(json!({"bio":"back"}), &mut emit).unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(
        records[0],
        json!({"type":"snapshot", "topic":"me", "value":initial})
    );
    assert_eq!(records[1]["type"], "patch");
    assert!(records[1].to_string().contains("withheld"));
    assert!(!records[1].to_string().contains("echo"));
    assert!(records[2].to_string().contains("back"));
}

#[tokio::test]
async fn subscribe_then_refresh_after_disconnect_deduplicates_and_stops_on_closed_pipe() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(Event::Ready).unwrap();
    let client = client(Router::new().route(
        "/api/v1/channels/7/messages",
        get(move || {
            let page = count.fetch_add(1, Ordering::SeqCst);
            let tx = tx.clone();
            async move {
                // Enqueue events during each HTTP read as the SDK does. The
                // overlapped event is already in the initial snapshot.
                Json(match page {
                    0 => {
                        tx.send(Event::Raw(Box::new(event(json!({
                            "type":"message", "server":"garden", "channel_id":7, "message":message(6)
                        }))))).unwrap();
                        vec![message(6), message(5)]
                    }
                    1 => {
                        tx.send(Event::Disconnected { code: close::RESTART.0 }).unwrap();
                        tx.send(Event::Resumed { gap:Duration::from_secs(1) }).unwrap();
                        vec![message(6), message(5)]
                    }
                    2 => vec![message(7), message(6)],
                    _ => panic!("read after stdout closed"),
                })
            }
        }),
    ))
    .await;
    let mut watch = watch(
        client.clone(),
        &["messages", "7", "--server", "garden", "--limit", "2"],
    );
    watch.window = Some(Window {
        chat: Conversation {
            client,
            place: Place::Channel(7),
            device: None,
        },
        parent: Place::Channel(7),
    });
    let mut output = stream::Output::new(&watch).unwrap();
    let mut records = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(3),
        watch.connection(
            &mut output,
            &mut |row| {
                records.push(row.clone());
                Ok(records.len() < 2)
            },
            async || rx.recv().await.ok_or(Exit::Unreachable),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(records[0]["value"][0]["id"], 5);
    assert_eq!(records[1]["patch"][0], json!({"op":"remove","path":"/0"}));
    assert_eq!(records[1]["patch"][1]["value"]["id"], 7);
}

#[tokio::test]
async fn calls_seed_before_ready_and_never_disclose_signaling_or_start_audio() {
    let mut watch = watch(client(Router::new()).await, &["calls"]);
    let mut output = stream::Output::new(&watch).unwrap();
    let call = event(json!({
        "type":"call_state","dm_id":9,"kind":"p2p","state":"active",
        "dm_users":["ada","bob"],"from":"ada","call_id":"private",
        "peers":[{"user":"bob","peer_id":"private-peer"}],
        "relays":[{"user":"bob","hosts":["private-host"]}]
    }));
    let mut events = [Event::Raw(Box::new(call)), Event::Ready].into_iter();
    let mut records = Vec::new();
    watch
        .connection(
            &mut output,
            &mut |row| {
                records.push(row.clone());
                Ok(false)
            },
            async || Ok(events.next().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(records[0]["value"][0]["dm_id"], 9);
    assert!(!records[0].to_string().contains("private"));
}

#[tokio::test]
async fn cancellation_drops_a_pending_read_and_authentication_is_terminal() {
    let mut watch = watch(client(Router::new()).await, &["me"]);
    let mut output = stream::Output::new(&watch).unwrap();
    let (send, recv) = tokio::sync::oneshot::channel::<()>();
    let mut send = Some(send);
    let mut emit = |_: &Value| -> Result<bool> { panic!("no snapshot before ready") };
    let read = watch.connection(&mut output, &mut emit, async || {
        send.take().unwrap().send(()).unwrap();
        std::future::pending().await
    });
    assert_eq!(
        events::until_stopped(async { recv.await.unwrap() }, read).await,
        Ok(None)
    );
    let refused = watch
        .connection(&mut output, &mut emit, async || {
            Ok(Event::Disconnected {
                code: close::CLOSE_NO_AUTH.0,
            })
        })
        .await;
    assert_eq!(refused, Err(Exit::SignIn));
}
