use std::net::IpAddr;

use rchat_route::guard::{Destination, Guard, Host, Lookups, Refusal};
use rchat_route::*;

const CHAIN: &str = r#"{"v":1,"mode":"chain","chain":[
  {"kind":"socks5","id":"abcdefgh","host":"10.0.0.1","port":1080},
  {"kind":"http","id":"ijklmnop","host":"second.example","port":8080,"tls":true}
]}"#;

fn policy(raw: &str) -> Policy {
    Policy::new(parse_settings(Some(raw.as_bytes())), Platform::Runtime)
}

fn direct() -> Policy {
    Policy::new(parse_settings(None), Platform::Runtime)
}

fn dest(host: &str) -> Destination {
    Destination::new(host, 443).unwrap()
}

fn target(host: &str) -> Target {
    Target {
        destination: dest(host),
        tag: None,
    }
}

fn tagged(host: &str, tag: &Tag) -> Target {
    Target {
        destination: dest(host),
        tag: Some(tag.clone()),
    }
}

#[test]
fn only_absence_or_explicit_direct_means_direct() {
    assert!(!direct().proxy_set());
    for raw in [
        "",
        "null",
        r#"{"v":1,"mode":"direct","chain":[],"paused":"true"}"#,
        r#"{"v":2,"mode":"direct","chain":[]}"#,
        r#"{"v":1,"mode":"chain","chain":[]}"#,
        r#"{"v":1,"mode":"direct","chain":[],"rules":[{"use":"chain","host":"x"}]}"#,
        r#"{"v":1,"mode":"direct","chain":[],"rules":[{"use":"other","host":"x"}]}"#,
        r#"{"v":1,"mode":"pac","pac":"https://name:secret@proxy.test","chain":[]}"#,
        r#"{"v":1,"mode":"direct","chain":[{"id":"abcdefgh","kind":"other"}]}"#,
        r#"{"v":1,"mode":"chain","chain":[{"kind":"tor","id":"abcdefgh"},{"kind":"i2p","id":"ijklmnop"}]}"#,
    ] {
        let p = policy(raw);
        assert!(p.proxy_set());
        assert!(
            route_conn(&p, target("chat.example")).held().is_some(),
            "{raw}"
        );
    }
    let p = policy(r#"{"v":1,"mode":"direct","chain":[],"future":true}"#);
    assert!(route_conn(&p, target("chat.example")).udp());
    assert_eq!(
        policy(r#"{"v":1,"mode":"future","chain":[]}"#)
            .stored
            .error(),
        Some(Held::Newer)
    );
    assert_eq!(
        parse_settings(Some(&vec![0; MAX_FILE + 1])).error(),
        Some(Held::Unreadable)
    );
}

#[test]
fn normalized_host_and_tag_specificity() {
    let p = policy(
        r#"{"v":1,"mode":"direct","chain":[],"rules":[
        {"host":".example","use":"system"},
        {"host":".home.example","use":"direct"},
        {"host":"chat.home.example","use":"system"},
        {"tag":{"kind":"identity","id":"1"},"use":"direct"},
        {"host":"both.home.example","tag":{"kind":"identity","id":"1"},"use":"system"}
    ]}"#,
    );
    let id = Tag::Identity("1".into());
    assert!(!route_conn(&p, target("CHAT.HOME.EXAMPLE.")).udp());
    assert!(route_conn(&p, target("another.home.example")).udp());
    assert!(route_conn(&p, target("xexample")).udp());
    assert!(!route_conn(&p, target("sub.example")).udp());
    assert!(route_conn(&p, tagged("chat.home.example", &id)).udp());
    assert!(!route_conn(&p, tagged("chat.home.example", &Tag::Account("1".into()))).udp());
    let both = route_conn(&p, tagged("both.home.example", &id));
    assert_eq!(both.why(), Why::TagHost);
    assert!(!both.udp());
    assert!(both.isolation() == Isolation::Tag(&id));
}

#[test]
fn a_tagged_tor_policy_is_transient_and_preserves_hidden_destinations() {
    let mut p = policy(CHAIN);
    let tag = Tag::Account("primary".into());
    p.tor_last = TorLast::Tags(vec![tag.clone()]);
    let chat = tagged("chat.example", &tag);
    assert_eq!(route_conn(&p, chat.clone()).held(), Some(Held::Engine));
    p.engines = Engines {
        tor: true,
        i2p: true,
    };
    let path = route_conn(&p, chat.clone());
    assert!(
        matches!(path.path(), Path::Hops(hops) if hops.len() == 3 && hops[2].kind() == Kind::Tor)
    );
    assert!(matches!(route_conn(&p, tagged("a.i2p.", &tag)).path(),
        Path::Hops(hops) if hops.len() == 1 && hops[0].kind() == Kind::I2p));
    assert!(matches!(route_conn(&p, target("chat.example")).path(),
        Path::Hops(hops) if hops.len() == 2));
    let mut next = p.clone();
    next.tor_last = TorLast::Off;
    let changed = reroute(&p, &next, &[(1, path)]);
    assert_eq!(changed.close, [1]);
    assert!(changed.close_page);
    assert!(matches!(route_conn(&next, chat).path(), Path::Hops(hops) if hops.len() == 2));
}

#[test]
fn engine_links_and_forced_routes_keep_their_constructor() {
    let mut p = direct();
    p.engines.tor = true;
    let addr = dest("93.184.216.34");
    let engine = route_for_engine(&p, Engine::Tor, addr);
    let forced = route_for_tor(&p, target("chat.test"));
    let open = [(1, engine), (2, forced)];
    let mut unrelated = policy(
        r#"{"v":1,"mode":"direct","chain":[],"rules":[
        {"host":"other.test","use":"system"}]}"#,
    );
    unrelated.engines.tor = true;
    assert!(reroute(&p, &unrelated, &open).close.is_empty());
    let mut next = policy(
        r#"{"v":1,"mode":"direct","chain":[
        {"kind":"shadowsocks","id":"abcdefgh","host":"proxy.test","port":80,"method":"aes-256-gcm"},
        {"kind":"tor","id":"ijklmnop"}
    ],"rules":[{"host":".example","use":"chain"}]}"#,
    );
    next.engines.tor = true;
    assert_eq!(reroute(&p, &next, &open).close, [1, 2]);
    assert!(matches!(open[0].1.remake(&next).path(), Path::Hops(hops)
        if hops.len() == 1 && hops[0].kind() == Kind::Shadowsocks));
}

#[test]
fn windows_holds_until_the_new_launch_and_loopback_remains_direct() {
    let mut old = direct();
    old.platform = Platform::Windows {
        launch_proxied: false,
    };
    let mut p = old.clone();
    p.tor_last = TorLast::All;
    p.engines.tor = true;
    let before = route_conn(&old, target("chat.test"));
    let result = reroute(&old, &p, &[(1, before)]);
    assert!(result.restart && result.close_page && !result.reload_webview);
    assert_eq!(result.close, [1]);
    assert_eq!(p.windows_launch_flags(1234.try_into().unwrap()).len(), 2);
    for route in [route_conn, route_for, route_for_hidden, route_for_tor] {
        assert_eq!(route(&p, target("chat.test")).held(), Some(Held::Restart));
        assert!(route(&p, target("127.1")).udp());
    }
    assert_eq!(
        route_for_engine(&p, Engine::Tor, dest("chat.test")).held(),
        Some(Held::Restart)
    );
    p.platform = Platform::Windows {
        launch_proxied: true,
    };
    assert!(matches!(
        route_conn(&p, target("chat.test")).path(),
        Path::Hops(_)
    ));
}

#[test]
fn pause_closes_every_connection_even_an_owned_local_port() {
    let p = direct();
    let next = policy(r#"{"v":1,"mode":"direct","chain":[],"paused":true}"#);
    let open = [
        (7, route_conn(&p, target("127.1"))),
        (9, route_conn(&p, target("chat.test"))),
    ];
    let change = reroute(&p, &next, &open);
    assert_eq!(change.close, [7, 9]);
    assert!(change.close_page && change.reload_webview);
    assert_eq!(
        route_conn(&next, target("chat.test")).held(),
        Some(Held::Paused)
    );
}

struct NoDns;
impl Lookups for NoDns {
    fn device(&mut self, _: &Host) -> Result<Vec<IpAddr>, Refusal> {
        panic!("unexpected device lookup")
    }

    fn hop(&mut self, _: &Host) -> Option<Result<Vec<IpAddr>, Refusal>> {
        None
    }
}

#[test]
fn admission_checks_port_entry_destination_and_current_policy() {
    let tag = Tag::Identity("a".into());
    let p = policy(CHAIN);
    let remote = route_conn(&p, tagged("chat.example", &tag));
    let local = route_conn(&p, tagged("127.1", &tag));
    let account = Entry::Account {
        tag: &tag,
        own_ports: &[443],
    };
    assert!(admit(&p, account, &local, &mut NoDns).is_ok());
    let other = Tag::Identity("b".into());
    let account = Entry::Account {
        tag: &other,
        own_ports: &[443],
    };
    assert_eq!(
        admit(&p, account, &local, &mut NoDns).err(),
        Some(Denied::Entry)
    );
    let account = Entry::Account {
        tag: &tag,
        own_ports: &[],
    };
    assert_eq!(
        admit(&p, account, &local, &mut NoDns).err(),
        Some(Denied::Address)
    );
    let account = Entry::Account {
        tag: &tag,
        own_ports: &[],
    };
    assert!(
        admit(&p, account, &remote, &mut NoDns)
            .unwrap()
            .pins()
            .is_none()
    );
    let preview = Guard::default().guarded(dest("chat.example")).unwrap();
    let wrong = route_conn(&p, target("other.example"));
    assert_eq!(
        admit(&p, Entry::Server(&preview), &wrong, &mut NoDns).err(),
        Some(Denied::Entry)
    );
    let right = route_conn(&p, target("chat.example"));
    assert_eq!(
        admit(&p, Entry::Server(&preview), &right, &mut NoDns).err(),
        Some(Denied::PreviewsOff)
    );
    assert_eq!(
        admit(&direct(), Entry::Server(&preview), &right, &mut NoDns).err(),
        Some(Denied::Stale)
    );
    let engine = route_for_engine(&p, Engine::Tor, dest("127.0.0.1"));
    assert_eq!(
        admit(&p, Entry::Engine(Engine::Tor), &engine, &mut NoDns).err(),
        Some(Denied::Address)
    );
}

#[test]
fn a_private_literal_needs_a_matching_exception_for_this_tag() {
    let p = policy(
        r#"{"v":1,"mode":"system","chain":[],"rules":[
        {"host":"10.1.2.3","tag":{"kind":"account","id":"one"},"use":"system"}]}"#,
    );
    for (id, allowed) in [("one", true), ("two", false)] {
        let tag = Tag::Account(id.into());
        let route = route_conn(&p, tagged("10.1.2.3", &tag));
        let account = Entry::Account {
            tag: &tag,
            own_ports: &[],
        };
        assert_eq!(admit(&p, account, &route, &mut NoDns).is_ok(), allowed);
    }
}

#[test]
fn entry_cases() {
    #[derive(serde::Deserialize)]
    struct Case {
        host: String,
        port: u16,
        entry: String,
        allowed: bool,
    }
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../../../assets/proxy_cases.json")).unwrap();
    let p = policy(CHAIN);
    let guard = Guard::default();
    let url = url::Url::parse("http://127.0.0.1:9000").unwrap();
    let services = guard::OperatorServices::parse(Some(&url), None, &[]).unwrap();
    let account = Tag::Account("a".into());
    for Case {
        host,
        port,
        entry,
        allowed,
    } in cases
    {
        let dest = Destination::new(&host, port).unwrap();
        let tag = (entry == "account").then(|| account.clone());
        let route = if entry == "engine" {
            route_for_engine(&p, Engine::Tor, dest.clone())
        } else {
            route_conn(
                &p,
                Target {
                    destination: dest.clone(),
                    tag,
                },
            )
        };
        let ok = |entry: Entry<'_>| admit(&p, entry, &route, &mut NoDns).is_ok();
        let accepted = match entry.as_str() {
            "account" => ok(Entry::Account {
                tag: &account,
                own_ports: &[443],
            }),
            "webview" => ok(Entry::Webview { own_ports: &[443] }),
            "engine" => ok(Entry::Engine(Engine::Tor)),
            "preview" => guard.guarded(dest).is_ok_and(|out| ok(Entry::Server(&out))),
            "federation" => guard
                .federation(dest)
                .is_ok_and(|out| ok(Entry::Server(&out))),
            "configured" => services
                .configured(&dest)
                .is_some_and(|out| ok(Entry::Server(&out))),
            _ => panic!("unknown entry"),
        };
        assert_eq!(accepted, allowed, "{host}:{port} {entry}");
    }
}
