use std::net::IpAddr;

use rchat_netguard::{Destination, Guard, Host, Lookups, OperatorServices, Refusal};
use url::Url;

fn addr(s: &str) -> IpAddr {
    s.parse().unwrap()
}

#[test]
fn canonical_hosts_and_reserved_ranges() {
    for raw in [
        "LocalHost.",
        "one.LOCALHOST",
        "0x7f.1",
        "017700000001",
        "2130706433",
        "[::1]",
        "::1",
        "[::ffff:7f00:1]",
        "[64:ff9b::7f00:1]",
        "[2002:7f00:1::1]",
    ] {
        let host = Host::parse(raw).unwrap();
        assert!(host.loopback() && host.blocked(), "{raw}");
    }
    for raw in [
        "100.64.0.1",
        "192.88.99.1",
        "198.18.1.2",
        "239.1.2.3",
        "250.1.1.1",
        "192.0.2.1",
        "[::ffff:0:a9fe:a9fe]",
        "[2002:c0a8:100::]",
        "[fe80::1]",
        "[2001:20::1]",
        "[3fff:abc::1]",
        "[2001:db8::1]",
        "[fc00::1]",
    ] {
        assert!(Host::parse(raw).unwrap().blocked(), "{raw}");
    }
    for raw in [
        "",
        "x.test..",
        "not.234",
        "192.0.2.256",
        "host:80",
        "a@b",
        "bad\nhost",
        "example%2eorg",
        "9.8.7.6.5",
        "[fe80::1%1]",
        "-",
        ".test",
        "[::1]:80",
    ] {
        assert!(Host::parse(raw).is_none(), "{raw}");
    }
    assert_eq!(
        Host::parse("CHAT.Example.").unwrap().as_str(),
        "chat.example"
    );
    for raw in ["93.184.216.34", "[2606:4700::1111]", "[64:ff9b::5db8:d822]"] {
        assert!(!Host::parse(raw).unwrap().blocked());
    }
}

struct Dns {
    device: Option<Vec<IpAddr>>,
    hop: Option<Result<Vec<IpAddr>, Refusal>>,
}

impl Lookups for Dns {
    fn device(&mut self, _: &Host) -> Result<Vec<IpAddr>, Refusal> {
        Ok(self.device.take().expect("unexpected device DNS"))
    }

    fn hop(&mut self, _: &Host) -> Option<Result<Vec<IpAddr>, Refusal>> {
        self.hop.take()
    }
}

#[test]
fn one_lookup_pins_every_address_or_refuses_the_set() {
    let own = addr("93.184.216.40");
    let public = addr("93.184.216.34");
    let guard = Guard {
        own_addresses: vec![own],
        ..Guard::default()
    };
    let request = guard
        .guarded(Destination::new("chat.example", 443).unwrap())
        .unwrap();
    for second in [own, addr("64:ff9b::5db8:d828"), addr("127.0.0.1")] {
        let mut dns = Dns {
            device: Some(vec![public, second]),
            hop: None,
        };
        assert_eq!(
            request.resolve(false, &mut dns).err(),
            Some(Refusal::Address)
        );
    }
    let mut dns = Dns {
        device: Some(vec![public]),
        hop: None,
    };
    let result = request.resolve(false, &mut dns).unwrap();
    assert_eq!(result.pins().unwrap(), &[(public, 443).into()]);
    assert!(dns.device.is_none());
}

#[test]
fn a_failed_hop_lookup_never_falls_back() {
    let dest = Destination::new("chat.example", 443).unwrap();
    let guard = Guard::default();
    let mut dns = Dns {
        device: None,
        hop: None,
    };
    let preview = guard.guarded(dest.clone()).unwrap();
    assert_eq!(
        preview.resolve(true, &mut dns).err(),
        Some(Refusal::PreviewsOff)
    );
    let fed = guard.federation(dest).unwrap();
    assert!(fed.resolve(true, &mut dns).unwrap().pins().is_none());
    dns.hop = Some(Err(Refusal::Lookup));
    assert_eq!(fed.resolve(true, &mut dns).err(), Some(Refusal::Lookup));
    dns.hop = Some(Ok(vec![addr("192.168.0.1")]));
    assert_eq!(fed.resolve(true, &mut dns).err(), Some(Refusal::Address));
    dns.hop = Some(Ok(vec![addr("93.184.216.34")]));
    assert_eq!(
        preview
            .resolve(true, &mut dns)
            .unwrap()
            .pins()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn configured_services_are_scoped_to_the_exact_port() {
    let url = Url::parse("http://127.0.0.1:9000/bucket").unwrap();
    let services = OperatorServices::parse(Some(&url), None, &[]).unwrap();
    let dest = Destination::from_url(&url).unwrap();
    assert!(services.configured(&dest).is_some());
    assert!(
        services
            .configured(&Destination::new("127.0.0.1", 9001).unwrap())
            .is_none()
    );
    assert!(Guard::default().guarded(dest).is_err());
    let url = Url::parse("https://user:secret@example.com").unwrap();
    assert!(OperatorServices::parse(None, Some(&url), &[]).is_none());
}
