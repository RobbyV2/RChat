use super::*;
use crate::fanout::Topic;
use crate::hub::Hub;
use crate::ws::At;

fn typing() -> WsEvent {
    WsEvent::Typing {
        at: At {
            server: Some("club".into()),
            channel_id: Some(7),
            ..Default::default()
        },
        scope: "c7".into(),
        username: "alice".into(),
        display_name: "Alice".into(),
        until: 500,
    }
}

fn active(rt: &Runtime) {
    let mut v = rt.view.write().unwrap();
    v.bus = true;
    v.catalog.groups.insert(
        "east".into(),
        serde_json::from_value(json!({"key":"east","name":"East","realtime":"own"})).unwrap(),
    );
    v.catalog.servers.insert("club".into(), "east".into());
    v.pools.entry("east".into()).or_default().own = true;
}

fn entry(key: Option<&str>, ms: u64) -> Arc<Fanned> {
    let mut fanned = Fanned::new(typing(), ms);
    fanned.position = Position::event(&fanned.ev, key, &format!("{ms}-0"));
    Arc::new(fanned)
}

fn main_socket(rt: &Runtime) -> Main {
    let (main, hello) = Main::open(
        Binding::new(1, "session", "tab"),
        rt,
        &HashSet::from(["club".into()]),
        &HashSet::new(),
    );
    assert_eq!(
        hello["placement"]["groups"],
        json!([{"key":"east","servers":["club"]}])
    );
    main
}

#[test]
fn handover_never_consumes_main_state_or_replays_an_unheld_entry() {
    let rt = Runtime::default();
    active(&rt);
    let mut main = main_socket(&rt);
    assert!(!main.withhold(&rt, &entry(Some("east"), 11)));
    assert!(main.hand("east", &["club".into()], Id(10, 0), Id(12, 0)));
    assert!(!main.withhold(&rt, &entry(Some("east"), 12)));
    assert!(!main.withhold(&rt, &entry(None, 99)));
    assert!(!main.withhold(&rt, &entry(Some("west"), 42)));
    assert!(main.withhold(&rt, &entry(Some("east"), 13)));
    assert!(main.withhold(&rt, &entry(Some("east"), 14)));
    let Fallback::Replay(replay) = main.fallback("east", Some("13-0")) else {
        panic!("no replay")
    };
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].seq, 14);
    assert!(matches!(
        main.fallback("east", Some("0-0")),
        Fallback::Nothing
    ));
    assert!(!main.withhold(&rt, &entry(Some("east"), 15)));
    main.hand("east", &["club".into()], Id(40, 0), Id(15, 0));
    assert!(!main.withhold(&rt, &entry(Some("east"), 40)));
    assert!(main.withhold(&rt, &entry(Some("east"), 41)));
    assert!(matches!(
        main.fallback("east", Some("0-0")),
        Fallback::Resync(_)
    ));
}

#[test]
fn registration_and_ping_observe_only_preceding_dispatches() {
    let hub = Hub::new();
    hub.placement().streams.follow_from("east", "4-0");
    let id = hub.next_conn();
    let mut inbox = hub.open_group(id);
    let topics = HashSet::from([Topic::Server("club".into())]);
    assert_eq!(
        hub.attach_group(id, "east", &topics, vec![]),
        Some(Id(4, 0))
    );
    hub.deliver_group("east", "5-0", typing());
    hub.group_ping(id, "east").unwrap();
    hub.deliver_group("east", "6-0", typing());
    assert_eq!(
        inbox.rx.try_recv().unwrap().position.as_ref().unwrap().id,
        Id(5, 0)
    );
    assert_eq!(
        inbox
            .rx
            .try_recv()
            .unwrap()
            .group_marker
            .as_deref()
            .unwrap()
            .0,
        Id(5, 0)
    );
    assert_eq!(
        inbox.rx.try_recv().unwrap().position.as_ref().unwrap().id,
        Id(6, 0)
    );
    assert!(inbox.rx.try_recv().is_err());
    hub.close(id);
}

#[test]
fn only_valid_group_capabilities_and_canonical_positions_are_negotiated() {
    let raw = r#"{"type":"auth","tab":"abcdefghijklmnopqrstuv"}"#;
    assert!(tab(raw, &[]).is_none());
    assert!(tab(raw, &["groups".into()]).is_some());
    assert!(tab(r#"{"tab":"short"}"#, &["groups".into()]).is_none());
    for invalid in [
        "$",
        "-1-0",
        "0",
        "01-0",
        "1--2",
        "18446744073709551616-0",
        "1-0-0",
    ] {
        assert!(Id::parse(invalid).is_none());
    }
    let event = entry(Some("east"), 42);
    let frame = event.frame().unwrap();
    assert!(!frame.contains("\"at\""));
    let annotated = event.positioned(frame.clone());
    let value: Value = serde_json::from_str(&annotated).unwrap();
    assert_eq!(value["at"], json!({"stream":"g:east","id":"42-0"}));
    assert_eq!(event.frame().unwrap(), frame);
    let private = event.positioned(Utf8Bytes::from_static(r#"{"type":"typing","only":"pat"}"#));
    let private: Value = serde_json::from_str(&private).unwrap();
    assert_eq!(private["only"], "pat");
    assert_eq!(event.positioned(frame.clone()), annotated);
    assert!(
        Position::event(
            &WsEvent::RolesChanged {
                server: "club".into()
            },
            Some("east"),
            "1-0"
        )
        .is_none()
    );
}

#[test]
fn group_sockets_are_bounded_per_user_and_replace_only_the_same_session_and_tab() {
    let registry = Arc::new(Registry::default());
    let binding = |token: &str, tab: &str| Binding::new(10, token, tab);
    let mut first = registry.take(binding("alice", "a"), 1, "east", 2).unwrap();
    let mut other = registry.take(binding("alice", "b"), 2, "east", 2).unwrap();
    let mut replacement = registry.take(binding("alice", "a"), 3, "east", 2).unwrap();
    assert!(first.replaced.try_recv().is_ok());
    assert!(other.replaced.try_recv().is_err());
    drop(first);
    let _different_session = registry
        .take(binding("another", "a"), 4, "east", 2)
        .unwrap();
    assert!(other.replaced.try_recv().is_ok());
    assert!(replacement.replaced.try_recv().is_err());
    let _other_group = registry.take(binding("alice", "c"), 5, "west", 2).unwrap();
    let _other_user = registry
        .take(Binding::new(11, "alice", "a"), 6, "east", 1)
        .unwrap();
    assert!(replacement.replaced.try_recv().is_err());
}

#[test]
fn a_tab_cannot_exceed_the_group_limit() {
    let registry = Arc::new(Registry::default());
    let binding = Binding::new(1, "session", "tab");
    let mut active = Vec::new();
    for i in 0..OWN_STREAMS_MAX {
        active.push(
            registry
                .take(binding.clone(), i as u64, &format!("g{i}"), 20)
                .unwrap(),
        );
    }
    assert!(registry.take(binding.clone(), 100, "extra", 20).is_none());
    active.pop();
    assert!(registry.take(binding, 101, "extra", 20).is_some());
}

#[test]
fn replay_overflow_is_scoped_and_never_rewinds_the_shared_reader() {
    let rt = Runtime::default();
    active(&rt);
    rt.streams.follow_from("east", "9000-0");
    let mut main = main_socket(&rt);
    main.hand("east", &["club".into()], Id(0, 0), Id(0, 0));
    for n in 1..=MAX_REPLAY + 1 {
        assert!(main.withhold(&rt, &entry(Some("east"), n as u64)));
    }
    let Fallback::Resync(servers) = main.fallback("east", Some("0-0")) else {
        panic!("expected resync")
    };
    assert_eq!(servers, ["club"]);
    assert_eq!(rt.streams.position("east"), Some(Id(9000, 0)));
    assert!(main.held.is_empty());
}

#[test]
fn a_pool_outage_keeps_the_socket_but_a_move_restores_the_main_stream() {
    let rt = Runtime::default();
    active(&rt);
    let mut main = main_socket(&rt);
    main.hand("east", &["club".into()], Id::default(), Id::default());
    let members = HashSet::from(["club".to_owned()]);
    rt.view.write().unwrap().pools.get_mut("east").unwrap().own = false;
    assert!(main.changes(&rt, &members, &HashSet::new()).is_empty());
    assert!(!main.withhold(&rt, &entry(None, 3)));
    assert!(main.withhold(&rt, &entry(Some("east"), 3)));
    {
        let mut view = rt.view.write().unwrap();
        view.catalog.servers.remove("club");
        view.previous.insert(("club".into(), "east".into()), 100);
    }
    assert!(!main.withhold(&rt, &entry(Some("east"), 4)));
    assert_eq!(
        main.changes(&rt, &members, &HashSet::new())[0]["realtime"],
        "shared"
    );
    let mut prior = members.clone();
    rt.restrict_tracking("east", &mut prior, |_| true);
    assert_eq!(prior, members);
    rt.restrict("east", &mut prior);
    assert!(prior.is_empty());
    let Fallback::Replay(replay) = main.fallback("east", Some("1-0")) else {
        panic!("missing in-flight event")
    };
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].seq, 3);
}
