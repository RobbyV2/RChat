//! Run with scripts/rig/proxies/keychain.sh in a throwaway Secret Service session.
use rchat_forwarder::{
    Keychain, SecretString, Secrets,
    route::{Hop, Protocol, guard::Host},
};
use secrecy::ExposeSecret;

fn main() {
    assert_eq!(
        std::env::var("RCHAT_KEYCHAIN_RIG").as_deref(),
        Ok("isolated")
    );
    let fixture = Keychain::new("rig").unwrap();
    let mut hop = Hop::External {
        id: "fixture1".into(),
        host: Host::parse("proxy.test").unwrap(),
        port: 443.try_into().unwrap(),
        user: Some("user".into()),
        protocol: Protocol::Http { tls: true },
    };
    assert!(fixture.read(&hop).is_none());
    fixture.save(&hop, SecretString::from("test only")).unwrap();
    let reopened = Keychain::new("rig").unwrap();
    assert!(reopened.read(&hop).unwrap().expose_secret() == "test only");
    assert!(Keychain::new("other").unwrap().read(&hop).is_none());
    reopened
        .save(&hop, SecretString::from("replacement"))
        .unwrap();
    assert!(fixture.read(&hop).unwrap().expose_secret() == "replacement");
    let original = hop.clone();
    if let Hop::External { ref mut host, .. } = hop {
        *host = Host::parse("other.test").unwrap();
    }
    assert!(fixture.read(&hop).is_none());
    fixture.forget(&original).unwrap();
    assert!(reopened.read(&original).is_none());
    println!(
        "Keychain write, reopen, update, profile and destination isolation, and deletion passed"
    );
}
