use std::num::NonZeroU16;

use rchat_route::guard::Destination;
use rchat_route::rtc::*;
use rchat_route::*;

fn proxied() -> (Policy, Route) {
    let p = Policy::new(
        parse_settings(Some(br#"{"v":1,"mode":"system","chain":[]}"#)),
        Platform::Runtime,
    );
    let route = route_conn(
        &p,
        Target {
            destination: Destination::new("site.example", 443).unwrap(),
            tag: Some(Tag::Account("a".into())),
        },
    );
    (p, route)
}

#[test]
fn parsing_does_not_mistake_udp_or_unknown_queries_for_tcp() {
    for invalid in [
        "turn:host:0",
        "turn:user@host",
        "turns:host?transport=udp",
        "turn:host?transport=tcp&x=y",
        "turn:host?transport=tcp-udp",
        "stun:host?transport=tcp",
        "turn:host/path",
        "turn:127.1",
        "turns:host:99999",
        "turn:host#?transport=tcp",
    ] {
        assert!(Server::parse(invalid, None).is_none(), "{invalid}");
    }
}

#[test]
fn browser_only_gets_tls_and_tcp_when_proxied() {
    let (p, route) = proxied();
    let servers = [
        "stun:a.test",
        "turn:b.test",
        "turn:c.test?transport=tcp",
        "turns:[2606:4700::1111]",
    ]
    .map(|s| Server::parse(s, None).unwrap());
    let rtc = rtc_for(
        &p,
        &route,
        &servers,
        Context::Browser { proxy_on: false },
        0,
    )
    .unwrap();
    assert!(rtc.relay_only());
    assert_eq!(rtc.servers().len(), 2);
    assert!(rtc.servers()[0].url.starts_with("turns:"));
    assert_eq!(
        rtc_for(
            &p,
            &route,
            &servers[..2],
            Context::Browser { proxy_on: true },
            0
        )
        .err(),
        Some(CallsOff::NoRelay)
    );
}

struct Local;

impl Tunnels for Local {
    fn open(
        &mut self,
        route: &Route,
        transport: Transport,
        creds: &Credentials,
    ) -> Option<NonZeroU16> {
        assert!(!route.udp());
        assert_eq!(route.target().destination.port(), 443);
        assert_eq!(transport, Transport::Stream);
        assert_eq!(creds.for_ice().0, "user");
        NonZeroU16::new(4567)
    }
}

#[test]
fn the_stream_uses_its_instance_and_owner_and_only_returns_a_local_url() {
    let (p, route) = proxied();
    let servers = [Server::parse("turn:relay.test", None).unwrap()];
    let creds = Credentials::new("user".into(), "password".into()).unwrap();
    let other = Tag::Account("b".into());
    for (owner, now, allowed) in [
        (route.target().tag.as_ref().unwrap(), 9, true),
        (route.target().tag.as_ref().unwrap(), 10, false),
        (&other, 9, false),
    ] {
        let grant = Stream {
            relay: servers[0].destination().host(),
            instance: &route.target().destination,
            credentials: &creds,
            owner,
            expires_at: 10,
        };
        let mut local = Local;
        let ctx = Context::App {
            stream: Some(grant),
            tunnels: &mut local,
        };
        let result = rtc_for(&p, &route, &servers, ctx, now);
        if allowed {
            let rtc = result.unwrap();
            assert!(rtc.relay_only());
            assert_eq!(rtc.servers()[0].url, "turn:127.0.0.1:4567?transport=tcp");
        } else {
            assert_eq!(result.err(), Some(CallsOff::NoRelay));
        }
    }
}
