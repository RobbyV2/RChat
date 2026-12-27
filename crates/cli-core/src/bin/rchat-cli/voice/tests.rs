use super::*;
use clap::Parser;
use rchat_client::wire::WsEvent;

fn action(words: &[&str]) -> Action {
    let argv = ["rchat-cli", "voice"]
        .into_iter()
        .chain(words.iter().copied());
    let super::super::Command::Voice(args) =
        super::super::Options::try_parse_from(argv).unwrap().command
    else {
        panic!("expected a voice command");
    };
    args.action
}

fn lounge() -> Target {
    Target::Channel {
        can_speak: true,
        server: "club".into(),
        id: 4,
        name: "Lounge".into(),
    }
}

fn dm() -> Target {
    Target::Dm {
        id: 4,
        peer: "bob".into(),
    }
}

#[test]
fn call_and_join_require_the_right_kind_of_place() {
    for id in ["4", "dm:4"] {
        assert!(matches!(
            action(&["call", id]).address(),
            Ok(Some(Address::Id(Place::Dm(4))))
        ));
    }
    assert!(matches!(
        action(&["call", "@bob", "--watch"]).address(),
        Ok(Some(Address::User("bob")))
    ));
    assert!(matches!(
        action(&["join", "club#Lounge", "--open"]).address(),
        Ok(Some(Address::Name("club", "Lounge")))
    ));
    assert!(matches!(
        action(&["join", "4"]),
        Action::Join {
            browser: Browser {
                open: false,
                watch: false
            },
            ..
        }
    ));
    assert!(matches!(
        action(&["devices"]),
        Action::Devices { open: false }
    ));
    for (verb, place) in [
        ("join", "@bob"),
        ("join", "dm:4"),
        ("call", "channel:4"),
        ("call", "club#lounge"),
        ("watch", "thread:4"),
        ("join", "0"),
        ("call", "https://elsewhere.example/dm/4/"),
    ] {
        assert!(action(&[verb, place]).address().is_err());
    }
}

#[test]
fn handoff_uses_the_selected_account_on_the_validated_origin() {
    let site = Origin::parse("chat.example:8443").unwrap();
    let owner = "https://chat.example:8443/@alice%20smith@chat.example:8443/";
    for (target, path) in [
        (Some(lounge()), "s/club/4/"),
        (Some(dm()), "dm/4/"),
        (None, ""),
    ] {
        let url = link(&site, "alice smith", target.as_ref()).unwrap();
        assert_eq!(url.as_str(), format!("{owner}{path}"));
        assert!(site.owns(&url));
        assert!(url.query().is_none() && url.fragment().is_none());
    }
    let local = Origin::parse("http://127.0.0.1:3000").unwrap();
    let target = Target::Channel {
        can_speak: true,
        server: "desk?#".into(),
        id: 2,
        name: "untrusted text".into(),
    };
    let url = link(&local, "alice", Some(&target)).unwrap();
    assert_eq!(
        url.as_str(),
        "http://127.0.0.1:3000/@alice@127.0.0.1:3000/s/desk%3F%23/2/"
    );
}

#[tokio::test]
async fn guest_mode_never_launches_a_browser_or_uses_a_saved_session() {
    for words in [
        &["join", "4", "--open"][..],
        &["call", "@bob", "--open"],
        &["devices", "--open"],
    ] {
        let args = Args {
            action: action(words),
        };
        assert_eq!(run(args, None, None, None, true).await, Err(Exit::Refused));
    }
}

#[test]
fn ambiguous_routes_and_inexact_browser_ids_are_refused() {
    let site = Origin::parse("chat.example").unwrap();
    for user in ["", "alex@elsewhere", "alex/../login", "a\nb"] {
        assert!(link(&site, user, None).is_err());
    }
    for server in ["", "..", "a/b", "%2f", "evil\rhost"] {
        let target = Target::Channel {
            can_speak: true,
            server: server.into(),
            id: 12,
            name: "Lounge".into(),
        };
        assert!(link(&site, "alex", Some(&target)).is_err());
    }
    for id in [-1, 0, 9_007_199_254_740_993] {
        let target = Target::Dm {
            id,
            peer: "bob".into(),
        };
        assert!(link(&site, "alex", Some(&target)).is_err());
    }
}

#[test]
fn a_text_or_forum_channel_cannot_be_joined_as_voice() {
    let choose = |kind| {
        let channel = serde_json::from_value(json!({
            "id":4,"name":"Lounge","kind":kind,"slowmode_seconds":0
        }))
        .unwrap();
        voice_channel("club".into(), Some(channel))
    };
    assert!(matches!(choose("voice"), Ok(Target::Channel { id: 4, .. })));
    for kind in ["text", "forum"] {
        assert!(matches!(choose(kind), Err(Exit::Usage)));
    }
    assert!(matches!(
        voice_channel("club".into(), None),
        Err(Exit::Missing)
    ));
}

#[test]
fn watch_matches_the_entire_destination_and_omits_signaling_material() {
    let room: WsEvent = serde_json::from_value(json!({
        "type":"voice_state","server":"club","channel_id":4,"users":["alice"]
    }))
    .unwrap();
    assert_eq!(
        watch::update(&room, Some(&lounge())).unwrap()["users"][0],
        "alice"
    );
    assert!(watch::update(&room, Some(&dm())).is_none());
    for (server, id) in [("elsewhere", 4), ("club", 5)] {
        let other = Target::Channel {
            can_speak: true,
            server: server.into(),
            id,
            name: "Lounge".into(),
        };
        assert!(watch::update(&room, Some(&other)).is_none());
    }
    let call: WsEvent = serde_json::from_value(json!({
        "type":"call_state","dm_id":4,"kind":"p2p","state":"active",
        "dm_users":["alice","bob"],"from":"alice","call_id":"private",
        "peers":[{"user":"bob","peer_id":"private-peer"}],
        "relays":[{"user":"bob","hosts":["private-host"]}]
    }))
    .unwrap();
    let shown = watch::update(&call, Some(&dm())).unwrap();
    assert_eq!(shown["state"], "active");
    assert_eq!(shown["kind"], "p2p");
    assert!(!shown.to_string().contains("private"));
    assert!(watch::update(&call, Some(&lounge())).is_none());
    let other = Target::Dm {
        id: 33,
        peer: "casey".into(),
    };
    assert!(watch::update(&call, Some(&other)).is_none());
    let signal: WsEvent = serde_json::from_value(json!({
        "type":"rtc_signal","to":"bob","from":"alice","dm_id":4,"payload":{"private":true}
    }))
    .unwrap();
    assert!(watch::update(&signal, None).is_none());
    assert!(watch::update(&signal, Some(&dm())).is_none());
}

#[test]
fn a_direct_removal_has_a_channel_id_without_the_server_name() {
    let ended: WsEvent = serde_json::from_value(json!({
        "type":"voice_ended","channel_id":4,"dm_users":["alice"],"reason":"Access changed"
    }))
    .unwrap();
    assert!(watch::update(&ended, Some(&lounge())).is_some());
    assert!(watch::update(&ended, Some(&dm())).is_none());
}

#[test]
fn foreground_options_are_shared_and_exclude_browser_switches() {
    let args = [
        "call",
        "@bob",
        "--muted",
        "--ptt",
        "--input",
        "alsa:null",
        "--output-device",
        "pulse:desk",
        "--idle-leave",
        "0",
        "--relay-only",
    ];
    let Action::Call {
        sound, relay_only, ..
    } = action(&args)
    else {
        panic!()
    };
    assert!(sound.muted && sound.ptt && relay_only);
    assert_eq!(sound.input.as_deref(), Some("alsa:null"));
    assert_eq!(sound.output_device.as_deref(), Some("pulse:desk"));
    assert_eq!(sound.idle_leave, Some(0));
    assert!(dm_call(args.map(String::from).to_vec()).unwrap().is_some());
    for flag in ["--watch", "--open"] {
        assert!(
            crate::Options::try_parse_from(["rchat-cli", "voice", "join", "4", flag, "--ptt"])
                .is_err()
        );
    }
    for verb in ["leave", "hangup", "mute-mic", "ptt", "deafen"] {
        assert!(control::Operation::from_action(&action(&[verb])).is_some());
    }
    assert!(matches!(action(&["leave"]), Action::Leave { yes: false }));
    assert!(matches!(
        action(&["hangup", "--yes"]),
        Action::Hangup { yes: true }
    ));
}

#[test]
fn listen_only_and_answer_only_are_native_and_unambiguous() {
    let words = [
        "call",
        "dm:4",
        "--answer-only",
        "--listen-only",
        "--output-device",
        "speakers",
    ];
    assert!(matches!(
        action(&words),
        Action::Call {
            answer_only: true,
            sound: Options {
                listen_only: true,
                ..
            },
            ..
        }
    ));
    assert!(matches!(
        dm_call(words.map(String::from).to_vec()).unwrap(),
        Some(crate::Command::Voice(Args {
            action: Action::Call {
                answer_only: true,
                ..
            }
        }))
    ));
    for words in [
        &["join", "4", "--answer-only"][..],
        &["call", "4", "--answer-only", "--open"],
        &["call", "4", "--answer-only", "--watch"],
        &["join", "4", "--listen-only", "--open"],
        &["call", "4", "--listen-only", "--watch"],
        &["join", "4", "--listen-only", "--input", "mic"],
        &["call", "4", "--listen-only", "--ptt"],
        &["call", "4", "--listen-only", "--muted"],
    ] {
        let args = ["rchat-cli", "voice"]
            .into_iter()
            .chain(words.iter().copied());
        assert!(crate::Options::try_parse_from(args).is_err(), "{words:?}");
    }
}

#[test]
fn encrypted_destinations_require_a_client_with_transforms() {
    assert!(encryption_guard(api::SealView::default(), true).is_ok());
    for seal in [
        api::SealView {
            on: true,
            ..Default::default()
        },
        api::SealView {
            forced: true,
            ..Default::default()
        },
        api::SealView {
            server_forced: true,
            ..Default::default()
        },
        api::SealView {
            own: true,
            ..Default::default()
        },
    ] {
        assert_eq!(encryption_guard(seal, true), Err(Exit::NeedsApp));
        assert!(encryption_guard(seal, false).is_ok());
    }
}

#[test]
fn an_unknown_instance_never_selects_another_accounts_peer_call() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let mut book = LocalBook::open(path).unwrap();
    for site in ["a.test", "b.test"] {
        let local = book.login(site, "ann").unwrap();
        book.remember(&local, site).unwrap();
    }
    let mut owner = control::Owner::claim_peer(path, "ann@a.test".into()).unwrap();
    owner.publish(false, control::Controls::default()).unwrap();
    assert_eq!(call_account(&book, None, None), Ok(None));
    assert_eq!(
        call_account(&book, Some("unknown.test"), None),
        Err(Exit::Usage)
    );
    let selected = call_account(&book, Some("b.test"), None).unwrap();
    assert_eq!(selected.as_deref(), Some("ann@b.test"));
    assert!(control::status(path, selected.as_deref()).is_none());
    assert!(control::status(path, Some("ann@a.test")).is_some());
}

#[test]
fn call_lock_is_exclusive_and_stale_status_is_never_live() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut owner = control::Owner::claim(path, "alice@chat.example".into(), &lounge()).unwrap();
    assert!(matches!(
        control::Owner::claim(path, "bob@chat.example".into(), &dm()),
        Err(Exit::Busy)
    ));
    let state = control::Controls::default();
    owner.publish(false, state).unwrap();
    let connecting = status(path).unwrap();
    assert_eq!(connecting["active"], false);
    assert_eq!(connecting["mic"], false);
    assert!(connecting.get("session").is_none());
    owner.publish(true, state).unwrap();
    assert_eq!(status(path).unwrap()["mic"], true);
    let old = std::fs::read(path.join("voice.json")).unwrap();
    drop(owner);
    assert!(status(path).is_none());
    std::fs::write(path.join("voice.json"), old).unwrap();
    assert!(status(path).is_none());
}

#[tokio::test]
async fn controls_match_call_kind_and_account_and_acknowledge_once() {
    use control::{Controls, Operation, Owner};
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let mut owner = Owner::claim(path, "alice@example.org".into(), &dm()).unwrap();
    let mut controls = Controls::default();
    owner.publish(true, controls).unwrap();
    assert_eq!(
        control::request(path, None, Operation::Leave, true).await,
        Err(Exit::Refused)
    );
    assert_eq!(
        control::request(path, Some("bob@example.org".into()), Operation::Mute, false).await,
        Err(Exit::Refused)
    );
    let (result, ()) = tokio::join!(
        control::request(path, None, Operation::Mute, false),
        async {
            tokio::task::yield_now().await;
            let op = owner.pending().unwrap();
            assert!(!controls.apply(op));
            owner.publish(true, controls).unwrap();
            assert!(owner.pending().is_none());
        }
    );
    assert_eq!(result, Ok(()));
    assert_eq!(status(path).unwrap()["mic"], false);
}

#[tokio::test]
async fn peer_call_uses_the_shared_lock_and_only_exposes_local_status() {
    use control::{Controls, Operation, Owner};
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let mut owner = Owner::claim_peer(path, "alice@example.org".into()).unwrap();
    owner.publish(false, Controls::default()).unwrap();
    let call = status(path).unwrap();
    assert_eq!(call["p2p"], true);
    assert_eq!(call["mic"], false);
    assert!(call["dm_id"].is_null() && call["channel_id"].is_null());
    assert!(call.get("peer").is_none() && call.get("room").is_none());
    assert!(matches!(
        Owner::claim(path, "bob@example.org".into(), &dm()),
        Err(Exit::Busy)
    ));
    assert_eq!(
        control::request(path, None, Operation::Leave, true).await,
        Err(Exit::Refused)
    );
    let (result, ()) = tokio::join!(
        control::request(path, None, Operation::Hangup, true),
        async {
            tokio::task::yield_now().await;
            assert_eq!(owner.pending(), Some(Operation::Hangup));
            drop(owner);
        }
    );
    assert_eq!(result, Ok(()));
    assert!(status(path).is_none());
}

#[tokio::test]
async fn listen_only_cannot_be_overridden_from_another_terminal() {
    use control::{Controls, Operation, Owner};
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let mut owner = Owner::claim(path, "alice@example.org".into(), &lounge()).unwrap();
    let state = Controls::new(&Options {
        listen_only: true,
        ..Default::default()
    });
    owner.publish(true, state).unwrap();
    let current = status(path).unwrap();
    assert_eq!(current["listen_only"], true);
    assert_eq!(current["mic"], false);
    for op in [Operation::Mute, Operation::Ptt] {
        assert_eq!(
            control::request(path, None, op, false).await,
            Err(Exit::Refused)
        );
        assert!(owner.pending().is_none());
    }
}

#[test]
fn speak_permission_requires_an_explicit_positive_channel_mask() {
    let choose = |mask| {
        let channel = serde_json::from_value(json!({
            "id":3,"name":"Lounge","kind":"voice","slowmode_seconds":0,"my_perms": mask
        }))
        .unwrap();
        matches!(
            voice_channel("club".into(), Some(channel)),
            Ok(Target::Channel {
                can_speak: true,
                ..
            })
        )
    };
    assert!(choose(Some(rchat_perms::registry::value("Speak") as i64)));
    assert!(!choose(None));
    assert!(!choose(Some(-1)));
    assert!(!choose(Some(0)));
}
