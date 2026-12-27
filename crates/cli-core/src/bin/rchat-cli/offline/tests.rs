use super::*;
use axum::{
    Json, Router,
    extract::{Path, Query},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use clap::Parser;
use rchat_cli_core::output::Secret;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    args: Args,
}

#[test]
fn commands_require_a_conversation_and_bound_local_reads() {
    let parse = |words: &str| Cli::try_parse_from(words.split_whitespace());
    for command in [
        "offline download team#general --wait",
        "offline download dm:19",
        "offline channel team#general --automatic",
        "offline dm 19 --file-limit-mib 16",
        "offline p2p dm abc --identity own --interface 127.0.0.1",
        "offline p2p --interface 127.0.0.1 --relay-only channel abc xyz --wait",
        "offline server garden",
        "offline dms --wait",
        "offline list",
        "offline refresh",
        "offline refresh @alice",
        "offline read channel:4 --before 11 --limit 5 --thread 1",
        "offline release dm:42 --yes",
    ] {
        assert!(parse(command).is_ok(), "{command}");
    }
    for command in [
        "offline download",
        "offline release",
        "offline read 3 --before 0",
        "offline read 3 --limit 501",
        "offline read 3 --thread -1",
        "offline dm 19 --file-limit-mib 17",
        "offline channel 1 --file-limit-mib 0 --automatic",
        "offline p2p channel room",
    ] {
        assert!(parse(command).is_err(), "{command}");
    }
}

#[test]
fn download_links_select_only_their_saved_instance_before_unlocking() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(dir.path()).unwrap();
    for site in ["a.test", "b.test"] {
        let local = book.login(site, "ann").unwrap();
        book.remember(&local, site).unwrap();
    }
    book.select("ann@a.test").unwrap();
    for command in [
        "offline channel https://b.test/s/club/9/",
        "offline dm rchat://b.test/dm/2/",
        "offline keep https://b.test/dm/2/22/",
    ] {
        let action = Cli::try_parse_from(command.split_whitespace())
            .unwrap()
            .args
            .action;
        let selected = action.account(&book, None, None).unwrap();
        assert_eq!(selected.id.as_deref(), Some("ann@b.test"));
        assert!(matches!(
            action.account(&book, Some("a.test"), None),
            Err(Exit::Usage)
        ));
        assert!(matches!(
            action.account(&book, None, Some("ann@a.test")),
            Err(Exit::Usage)
        ));
    }
    let unknown = Cli::try_parse_from(["offline", "dm", "https://c.test/dm/2/"]).unwrap();
    assert!(matches!(
        unknown.args.action.account(&book, None, None),
        Err(Exit::Usage)
    ));
}

#[test]
fn download_aliases_are_linked_to_the_offline_command_tree() {
    for command in [
        "rchat-cli downloads",
        "rchat-cli download channel 9 --file-limit-mib 0",
        "rchat-cli download server team --automatic",
        "rchat-cli download dm @bea",
        "rchat-cli download dms --wait",
        "rchat-cli download p2p dms --interface 127.0.0.1",
    ] {
        assert!(
            crate::Options::try_parse_from(command.split_whitespace()).is_ok(),
            "{command}"
        );
    }
}

pub(super) fn message(id: i64) -> Value {
    json!({
        "id": id, "channel_id": 9, "dm_id": null, "thread_root_id": null,
        "content": format!("private note {id}"), "kind": "user", "embeds": [],
        "author": {"username":"ann", "display_name":"Ann", "avatar_kind":"identicon"},
        "created_at": id * 10, "reply_count": 0
    })
}

fn page(ids: &[i64], next: Option<i64>) -> api::BulkPage {
    serde_json::from_value(json!({
        "scope":"c:9", "messages":ids.iter().copied().map(message).collect::<Vec<_>>(), "next":next
    }))
    .unwrap()
}

#[test]
fn every_page_must_match_even_when_all_rows_are_omitted() {
    let validate = |page: &api::BulkPage| bulk::validate(Scope::Channel(9), Some(10), page);
    assert_eq!(validate(&page(&[1, 9], Some(1))), Ok(()));
    assert_eq!(validate(&page(&[], None)), Ok(()));
    for bad in [
        page(&[5, 5], None),
        page(&[1, 10], None),
        page(&[9, 1], None),
        page(&[1, 9], Some(9)),
        page(&[], Some(1)),
        page(&[0], None),
    ] {
        assert_eq!(validate(&bad), Err(Exit::Conflict));
    }
    let mut bad = page(&[4], None);
    bad.messages[0].unreadable = true;
    bad.messages[0].thread_root_id = Some(4);
    assert_eq!(validate(&bad), Err(Exit::Conflict));
    bad.messages[0].thread_root_id = None;
    bad.messages[0].dm_id = Some(9);
    assert_eq!(validate(&bad), Err(Exit::Conflict));
    bad.messages[0].channel_id = None;
    assert_eq!(validate(&bad), Err(Exit::Conflict));
    bad.scope = "d:9".into();
    assert_eq!(bulk::validate(Scope::Dm(9), None, &bad), Ok(()));
    assert_eq!(validate(&bad), Err(Exit::Conflict));
}

#[test]
fn exclusions_cover_expiry_encryption_blocks_and_quoted_text() {
    let mut data = page(&[1, 2, 3, 4, 5, 6], None);
    data.messages[0].expires_at = Some(199);
    data.messages[1].e2ee = Some(
        serde_json::from_value(json!({
            "group":"group", "device":"device", "epoch":1, "sender_leaf":1,
            "timer":0, "env":"ciphertext", "frank":"commitment"
        }))
        .unwrap(),
    );
    data.messages[2].author.username = "blocked".into();
    data.messages[3].unreadable = true;
    data.messages[4].author.username = "@auto:17".into();
    data.messages[5].reply_to = Some(
        serde_json::from_value(json!({
            "id":2, "content":"outside the copy", "has_media":false, "deleted":false, "mention":true
        }))
        .unwrap(),
    );
    let blocked = HashSet::from(["blocked".into()]);
    let rows = bulk::eligible(Scope::Channel(9), data, &blocked).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].message.id, 6);
    assert!(rows[0].message.reply_to.is_none());
}

#[test]
fn automatic_windows_cross_page_boundaries_and_keep_only_selected_threads() {
    let mut first = page(&[5, 6, 7], Some(5));
    first.messages[1].thread_root_id = Some(1);
    first.messages[2].thread_root_id = Some(4);
    let mut window = bulk::Window::new(2);
    let eligible = |data| bulk::eligible(Scope::Channel(9), data, &HashSet::new()).unwrap();
    assert!(!window.add(eligible(first)).unwrap());
    assert!(window.add(eligible(page(&[1, 2, 3, 4], None))).unwrap());
    let ids = window
        .finish()
        .into_iter()
        .map(|r| r.message.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, [7, 5, 4]);
}

pub(super) fn attachment() -> api::MediaRef {
    api::MediaRef::server("c".repeat(32), "../notes.txt".into(), 3, false, None)
}

#[test]
fn expiring_files_are_never_retained_and_media_must_verify() {
    let mut data = page(&[1, 2, 3, 4], None);
    for m in &mut data.messages {
        m.media = Some(attachment());
    }
    data.messages[0].media.as_mut().unwrap().expires_at = Some(i64::MAX);
    data.messages[1].media.as_mut().unwrap().removed_by_author = true;
    data.messages[2].media.as_mut().unwrap().removed = true;
    let mut rows = bulk::eligible(Scope::Channel(9), data, &HashSet::new()).unwrap();
    assert!(rows[1..].iter().all(|row| row.message.media.is_none()));
    let row = &mut rows[0];
    assert!(media::Attachment::new(row, b"abc", 0).is_ok());
    assert!(media::Attachment::new(row, b"ab", 0).is_err());
    row.message.media.as_mut().unwrap().sha256 = Some("0".repeat(64));
    assert!(media::Attachment::new(row, b"abc", 0).is_err());
    row.message.media = Some(attachment());
    row.message.expires_at = Some(i64::MAX);
    assert!(media::Attachment::new(row, b"abc", 0).is_err());
}

#[test]
fn forum_state_must_belong_to_a_message_in_the_page() {
    let make = |id| {
        let mut data = page(&[3], None);
        data.forum = Some(Some(
            serde_json::from_value(json!({
                "config":{"version":1}, "entries":[{"id":id, "vote":1}]
            }))
            .unwrap(),
        ));
        bulk::eligible(Scope::Channel(9), data, &HashSet::new())
    };
    assert!(matches!(make(4), Err(Exit::Conflict)));
    let saved = serde_json::to_value(make(3).unwrap()).unwrap();
    assert_eq!(saved[0]["forum"]["vote"], 1);
}

fn action() -> Action {
    Cli::try_parse_from(["offline", "download", "channel:9"])
        .unwrap()
        .args
        .action
}

pub(super) fn limits() -> api::BulkLimits {
    api::BulkLimits {
        burst: 1,
        gap_ms: 100,
        page_kib: 1024,
        page_messages: 4,
    }
}

pub(super) fn dm(id: i64, username: &str, closed: bool) -> Value {
    json!({
        "id":id, "closed":closed, "friend":false, "is_self":false,
        "other":{"username":username,"display_name":username,"avatar_kind":"identicon"},
        "seal":{"on":false,"forced":false}
    })
}

#[tokio::test]
async fn bulk_pages_survive_reopening_and_refresh_commits_only_complete_editions() {
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let files = Arc::new(AtomicUsize::new(0));
    let fetched = files.clone();
    let app = Router::new()
        .route("/api/v1/media/{id}", get(move |Path(id): Path<String>| {
            fetched.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(id, "c".repeat(32));
                b"abc".to_vec()
            }
        }))
        .route("/api/v1/blocks", get(|| async {
            Json(json!([{"user":dm(21, "blocked", false)["other"],"blocked_at":10}]))
        }))
        .route("/api/v1/dms", get(|Query(q): Query<HashMap<String, String>>| async move {
            if q.contains_key("cursor") {
                assert_eq!(q["cursor"], "next-page");
                return Json(json!([dm(23, "bea", false)])).into_response();
            }
            ([("x-next-cursor", "next-page")], Json(json!([dm(21,"blocked",false),dm(22,"closed",true)]))).into_response()
        }))
        .route("/api/v1/channels/9/location", get(|| async {
            Json(json!({"kind":"channel", "channel_id":9, "channel_name":"general",
                "sensitive":false, "server":{"name":"garden","display_name":"Garden","icon_kind":"letter"}}))
        }))
        .route("/api/v1/bulk/{scope}/messages", get(move |Path(scope): Path<String>, Query(q): Query<HashMap<String, i64>>| {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(q.get("limit"), Some(&4));
                if scope == "d:23" {
                    let mut row = message(7);
                    row["channel_id"] = Value::Null;
                    row["dm_id"] = 23.into();
                    return (StatusCode::OK, Json(json!({"scope":"d:23","messages":[row],"next":null})));
                }
                assert_eq!(scope, "c:9");
                assert_eq!(q.get("before").copied(), (n == 1).then_some(4));
                let mut data = match n {
                    0 => page(&[4, 5], Some(4)),
                    1 => page(&[1, 2, 3], None),
                    2 => page(&[6], Some(5)), // broken cursor
                    3 => page(&[4, 6], None), // edits and deletions
                    _ => return (StatusCode::NOT_FOUND, Json(json!({"error":"missing"}))),
                };
                if n == 0 {
                    data.messages[1].thread_root_id = Some(1);
                }
                if n == 0 || n == 3 {
                    data.messages[0].media = Some(attachment());
                }
                if n == 3 {
                    data.messages[0].content = "edited".into();
                }
                (StatusCode::OK, Json(serde_json::to_value(data).unwrap()))
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::builder(&origin).build().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(root.path()).unwrap();
    let login = book.login(&origin, "ann").unwrap();
    book.remember(&login, "site").unwrap();
    let local = book.resolve(Some(&origin), None, true).unwrap();
    let vault = book
        .unlock(&local, false, |_| {
            Ok(Secret::new("test offline passphrase".into()))
        })
        .unwrap();
    let open = || Store::open(&local, vault.as_ref()).unwrap();
    let mut store = open();
    assert!(matches!(
        Store::open(&local, vault.as_ref()),
        Err(Exit::Busy)
    ));
    let (saved, partial) = bulk::download(&client, &mut store, action(), Some(limits()))
        .await
        .unwrap();
    assert!(!partial);
    assert_eq!(saved[0].describe()["messages"], 5);
    assert_eq!(saved[0].describe()["label"], "garden#general");
    assert_eq!(saved[0].files, 1);
    assert_eq!(saved[0].file_bytes, 3);
    assert_eq!(saved[0].sensitive, Some(false));
    drop(store);
    let mut store = open();
    let ids = |store: &Store<'_>, before, thread| {
        let saved = find(&store.copies, "Garden/#General").unwrap();
        store
            .read(saved, before, thread, 3)
            .unwrap()
            .into_iter()
            .map(|r| r.message.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&store, None, None), [3, 4, 5]);
    assert_eq!(ids(&store, Some(4), None), [1, 2, 3]);
    assert_eq!(ids(&store, None, Some(1)), [1, 5]);
    let row = store
        .read(&saved[0], Some(5), None, 1)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        store.attachment(&saved[0], &row).unwrap().as_slice(),
        b"abc"
    );
    let automatic = Progress {
        automatic: true,
        ..Progress::default()
    };
    let result = bulk::Downloader::new(&client, Some(limits()), HashSet::new(), false)
        .unwrap()
        .copy(&mut store, Scope::Channel(9), None, Some(&automatic))
        .await;
    assert!(matches!(result, Err(Exit::Conflict)));
    let refresh = || Action::Refresh {
        place: None,
        wait: false,
        interface: None,
    };
    assert!(matches!(
        bulk::download(&client, &mut store, refresh(), Some(limits())).await,
        Err(Exit::Conflict)
    ));
    assert_eq!(ids(&store, None, None), [3, 4, 5]);
    bulk::download(&client, &mut store, refresh(), Some(limits()))
        .await
        .unwrap();
    assert_eq!(ids(&store, None, None), [4, 6]);
    assert_eq!(files.load(Ordering::SeqCst), 1);
    assert!(matches!(
        store.attachment(&saved[0], &row),
        Err(Exit::Refused)
    ));
    let edited = store
        .read(&store.copies[0], Some(5), None, 1)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        store
            .attachment(&store.copies[0], &edited)
            .unwrap()
            .as_slice(),
        b"abc"
    );
    assert_eq!(
        store.read(&store.copies[0], None, None, 3).unwrap()[0]
            .message
            .content,
        "edited"
    );
    assert!(matches!(
        bulk::download(&client, &mut store, refresh(), Some(limits())).await,
        Err(Exit::Missing)
    ));
    assert_eq!(count.load(Ordering::SeqCst), 5);
    assert!(matches!(
        store.attachment(&store.copies[0], &edited),
        Err(Exit::Refused)
    ));
    drop(store);
    let mut store = open();
    assert!(matches!(
        store.read(&store.copies[0], None, None, 1),
        Err(Exit::Refused)
    ));
    store.release(Scope::Channel(9)).unwrap();
    drop(store);
    assert!(open().copies.is_empty());
    let mut store = open();
    let (saved, partial) = bulk::download(
        &client,
        &mut store,
        Action::Set(Download::Dms(Progress::default())),
        Some(limits()),
    )
    .await
    .unwrap();
    server.abort();
    assert!(!partial);
    assert_eq!(saved.len(), 1);
    assert_eq!(
        find(&store.copies, "@bea").unwrap().target().scope,
        Scope::Dm(23)
    );
    assert_eq!(
        store.read(&saved[0], None, None, 1).unwrap()[0].message.id,
        7
    );
    assert_eq!(count.load(Ordering::SeqCst), 6);
    drop(store);
    purge(&local).unwrap();
}

#[test]
fn metadata_and_messages_are_sealed_and_bound_to_their_account() {
    let root = tempfile::tempdir().unwrap();
    let book = LocalBook::open(root.path()).unwrap();
    let mut local = book.login("site.test", "ann").unwrap();
    local.instance_id = Some("site".into());
    let vault = book
        .unlock(&local, false, |_| {
            Ok(Secret::new("offline vault fixture".into()))
        })
        .unwrap();
    let mut store = Store::open(&local, vault.as_ref()).unwrap();
    let scope = Scope::Channel(9);
    let mut pending = store
        .start(Target {
            scope,
            label: "private-room#notes".into(),
        })
        .unwrap();
    let mut ephemeral = page(&[2], None).messages.pop().unwrap();
    ephemeral.expires_at = Some(i64::MAX);
    assert!(matches!(
        store.append(&mut pending, &[bulk::Saved::text(ephemeral)], 0),
        Err(Exit::Refused)
    ));
    let rows = bulk::eligible(scope, page(&[1], None), &HashSet::new()).unwrap();
    store.append(&mut pending, &rows, 0).unwrap();
    store.commit(pending).unwrap();
    let dir = store::folder(&local).unwrap().0;
    let index = fs::read(dir.join("index")).unwrap();
    assert!(!String::from_utf8_lossy(&index).contains("private-room"));
    let data = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "copy"))
        .unwrap();
    let mut bytes = fs::read(&data).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("private note"));
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&data, bytes).unwrap();
    assert!(matches!(
        store.read(&store.copies[0], None, None, 1),
        Err(Exit::Refused)
    ));
    drop(store);
    let mut other = local.clone();
    other.id = Some("bea@site.test".into());
    other.username = Some("bea".into());
    assert!(
        Store::open(&other, vault.as_ref())
            .unwrap()
            .copies
            .is_empty()
    );
    let other_dir = store::folder(&other).unwrap().0;
    fs::write(other_dir.join("index"), index).unwrap();
    assert!(matches!(
        Store::open(&other, vault.as_ref()),
        Err(Exit::Refused)
    ));
    purge(&local).unwrap();
    assert!(!dir.exists());
    assert!(other_dir.is_dir());
}

pub(super) fn fixture() -> (
    tempfile::TempDir,
    LocalAccount,
    Arc<dyn rchat_client::StorageVault>,
) {
    let root = tempfile::tempdir().unwrap();
    let book = LocalBook::open(root.path()).unwrap();
    let mut local = book.login("site.test", "ann").unwrap();
    local.instance_id = Some("site".into());
    let vault = book
        .unlock(&local, false, |_| {
            Ok(Secret::new("test local offline vault".into()))
        })
        .unwrap();
    (root, local, vault)
}

#[test]
fn imports_are_atomic_and_only_automatic_windows_age_out() {
    let (_root, local, vault) = fixture();
    let open = || Store::open(&local, vault.as_ref()).unwrap();
    let mut store = open();
    let fresh = |store: &Store<'_>, id| {
        store
            .start(Target {
                scope: Scope::Channel(id),
                label: format!("garden#room{id}"),
            })
            .unwrap()
    };
    let mut rolling = fresh(&store, 1);
    rolling.info.automatic_since = Some(1);
    store.insert_all(vec![fresh(&store, 2), rolling]).unwrap();
    assert_eq!(store.copies.len(), 2);
    assert!(matches!(
        store.insert_all(vec![fresh(&store, 3), fresh(&store, 2)]),
        Err(Exit::Conflict)
    ));
    assert_eq!(store.copies.len(), 2);
    drop(store);
    let mut store = open();
    assert_eq!(store.copies.len(), 1);
    assert_eq!(store.copies[0].target().scope, Scope::Channel(2));
    let mut rolling = fresh(&store, 3);
    rolling.info.automatic_since = Some(store::now().unwrap());
    store.commit(rolling).unwrap();
    store.deny(Scope::Channel(3)).unwrap();
    assert_eq!(store.copies.len(), 1);
    let stale = store.copies[0].clone();
    store.deny(stale.target().scope).unwrap();
    assert!(store.copies[0].denied);
    assert!(matches!(
        store.read(&stale, None, None, 10),
        Err(Exit::Refused)
    ));
}

#[cfg(any(unix, windows))]
#[test]
fn live_withdrawals_suppress_replies_and_a_foreground_release_beats_background_work() {
    let (_root, local, vault) = fixture();
    let open = || Store::open(&local, vault.as_ref()).unwrap();
    let mut daemon = open();
    let scope = Scope::Channel(9);
    let target = Target {
        scope,
        label: "garden#chat".into(),
    };
    let mut pending = daemon.start(target.clone()).unwrap();
    let mut data = page(&[1, 2, 3], None);
    data.messages[2].thread_root_id = Some(1);
    data.messages[1].media = Some(attachment());
    let mut rows = bulk::eligible(scope, data, &HashSet::new()).unwrap();
    daemon.attach(&mut pending, &mut rows[1], b"abc").unwrap();
    daemon.append(&mut pending, &rows, 0).unwrap();
    let original = daemon.commit(pending).unwrap();
    daemon
        .update(|info| {
            info.withdrawn.insert(1);
            info.removed_files.insert(2);
        })
        .unwrap();
    assert!(matches!(
        daemon.attachment(&original, &rows[1]),
        Err(Exit::Refused)
    ));
    let visible = daemon.read(&daemon.copies[0], None, None, 10).unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].message.id, 2);
    assert!(visible[0].message.media.is_none());
    assert!(visible[0].offline_file.is_none());

    // An older replica can return the original rows after a gateway deletion.
    let mut stale = daemon.start(target.clone()).unwrap();
    bulk::reconcile(&daemon.copies[0], &mut stale.info, &mut rows);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].message.id, 2);
    assert!(rows[0].message.media.is_none());
    assert!(rows[0].offline_file.is_none());
    assert!(stale.info.withdrawn.contains(&1));
    assert!(stale.info.removed_files.contains(&2));
    drop(stale);

    daemon.background();
    let pending = daemon.start(target.clone()).unwrap();
    assert_eq!(open().copies.len(), 1); // another reader cannot unlink the active staging file
    daemon.commit(pending).unwrap();
    daemon.background();
    let pending = daemon.start(target).unwrap();
    open().release(scope).unwrap();
    assert!(matches!(daemon.commit(pending), Err(Exit::Busy)));
    assert!(open().copies.is_empty());
}

#[tokio::test]
async fn refresh_handles_empty_and_missing_copies_without_discovery() {
    let (_root, local, vault) = fixture();
    let mut store = Store::open(&local, vault.as_ref()).unwrap();
    let refresh = |place| Action::Refresh {
        place,
        wait: false,
        interface: None,
    };
    let mut offline = local.clone();
    offline.origin.clear(); // Building an HTTP client would fail.
    let (saved, partial) = sync(&offline, vault.clone(), &mut store, refresh(None))
        .await
        .unwrap();
    assert!(saved.is_empty() && !partial);
    for place in ["channel:42", "p2p:missing"] {
        assert!(matches!(
            sync(
                &offline,
                vault.clone(),
                &mut store,
                refresh(Some(place.into()))
            )
            .await,
            Err(Exit::Missing)
        ));
    }
}

#[test]
fn peer_snapshots_are_bound_to_the_original_slot_and_omitted_from_hosted_reads() {
    let (_root, local, vault) = fixture();
    let open = || Store::open(&local, vault.as_ref()).unwrap();
    let mut store = open();
    let origin = |slot: &str| {
        serde_json::from_value::<peer::Origin>(json!({
        "slot":slot, "identity":"device-owner", "room":"room1", "channel":"text", "relay_only":true
    })).unwrap()
    };
    let first = origin("a").scope().unwrap();
    let second = origin("b").scope().unwrap();
    assert_ne!(first, second);
    for slot in ["a", "b"] {
        let origin = origin(slot);
        let mut pending = store
            .start(Target {
                scope: origin.scope().unwrap(),
                label: "peer#text".into(),
            })
            .unwrap();
        pending.info.peer = Some(origin);
        let posts: Vec<peer::Post> = [3,2,1].into_iter().map(|seq|serde_json::from_value(json!({
            "id":format!("event{seq}"), "sequence":seq, "author":"ann","content":"private peer text",
            "created_at":500, "thread":(seq==3).then_some(1), "attachment_count":0
        })).unwrap()).collect();
        store.append(&mut pending, &posts, 0).unwrap();
        store.commit(pending).unwrap();
    }
    drop(store);
    remove_peer(&local, vault.as_ref(), "a").unwrap();
    let store = open();
    assert_eq!(store.copies.len(), 1);
    assert!(matches!(
        find(&store.copies, &first.place()),
        Err(Exit::Missing)
    ));
    let copy = find(&store.copies, &second.place()).unwrap();
    let posts = store.read_peer(copy, None, Some(1), 20).unwrap();
    let json = serde_json::to_value(posts).unwrap();
    assert_eq!(json[0]["sequence"], 1);
    assert_eq!(json[1]["sequence"], 3);
    assert!(store.read(copy, None, None, 20).is_err());
}
