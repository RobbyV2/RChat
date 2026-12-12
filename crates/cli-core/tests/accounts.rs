use std::collections::BTreeSet;

use rchat_cli_core::Exit;
use rchat_cli_core::account::{Book, Choice, Device, Personal, Preferences, Refused};
use rchat_cli_core::instance::{Instance, Origin};
use rchat_cli_core::output::Secret;
use rchat_identity::scopes::Use;
use serde_json::{Value, json};

fn book() -> Book {
    Book::parse(
        br#"{"v":1,"instances":[
        {"origin":"https://a.test","id":"a","accounts":[
            {"username":"Ann","identities":[{"local":"first"},{"local":"second"}]},
            {"username":"other"}]},
        {"origin":"https://b.test","id":"b","guest":true,"accounts":[]}
    ]}"#,
    )
    .unwrap()
}

fn doc(id: &str) -> Value {
    json!({
        "software":"rchat", "id":id, "name":"Server", "host":format!("{id}.test"),
        "public_url":format!("https://{id}.test/"),
        "api_url":format!("https://{id}.test/api/v1"),
        "ws_url":format!("wss://{id}.test/socket"),
        "peerjs_url":format!("https://{id}.test:444/peerjs"),
        "api_version":"1.2", "features":{}
    })
}

#[test]
fn recent_reads_never_choose_the_next_writer() {
    let book = book();
    let a = Origin::parse("a.test").unwrap();
    let b = Origin::parse("b.test").unwrap();
    let mut prefs = Preferences::default();
    prefs.recent.insert(a.as_str().into(), "ann@a.test".into());
    let options = |write| Choice {
        account: None,
        origin: Some(&a),
        link: None,
        write,
        guest: false,
        prefs: &prefs,
    };
    let read = book.choose(options(false)).unwrap();
    assert!(read.label);
    assert_eq!(read.account.id(), "ann@a.test");
    assert!(book.choose(options(true)).is_err());
    assert!(
        book.choose(Choice {
            link: Some(&b),
            ..options(false)
        })
        .is_err()
    );
    assert!(
        book.choose(Choice {
            origin: Some(&b),
            account: Some("ann@a.test"),
            ..options(true)
        })
        .is_err()
    );
    assert!(matches!(
        book.choose(Choice {
            origin: Some(&b),
            ..options(true)
        }),
        Err(Exit::Refused)
    ));
    let guest = book
        .choose(Choice {
            origin: Some(&b),
            ..options(false)
        })
        .unwrap();
    assert!(guest.account.guest());
}

#[test]
fn no_cross_origin_credentials_or_weaker_signaling() {
    let a = Origin::parse("a.test").unwrap();
    for (field, value) in [
        ("ws_url", "ws://a.test/ws"),
        ("api_url", "https://other.test/api"),
        ("public_url", "https://a.test@other.test/"),
        ("peerjs_url", "http://a.test/peerjs"),
        ("peerjs_url", "https://other.test/peerjs"),
        ("host", "other.test"),
        ("id", "replaced"),
    ] {
        let mut document = doc("a");
        document[field] = value.into();
        assert!(Instance::discover(&a, Some("a"), document.to_string().as_bytes()).is_err());
    }
}

#[test]
fn only_full_sessions_get_identities_and_scopes_are_checked_together() {
    let book = book();
    let account = &book.accounts()[0];
    let a =
        Instance::discover(account.origin(), Some("a"), doc("a").to_string().as_bytes()).unwrap();
    let b = Instance::discover(
        &Origin::parse("b.test").unwrap(),
        None,
        doc("b").to_string().as_bytes(),
    )
    .unwrap();
    let token = Secret::new(format!("rcp_{}", "X".repeat(43)));
    assert!(Device::session(account, &a, &token).is_err());
    let grant = Personal::new(account, BTreeSet::from(["messages.read".into()]), token).unwrap();
    let route = ["channels", "1", "messages"];
    let target = a.api(&route).unwrap();
    let sent = grant.request(&target, "GET", Use::default(), &[], |_, url, _| {
        url.to_string()
    });
    assert_eq!(sent.unwrap(), "https://a.test/api/v1/channels/1/messages");
    let never = |_: &str, _: &url::Url, _: &Secret| -> () { panic!("sent") };
    assert_eq!(
        grant.request(&target, "POST", Use::default(), &[], never),
        Err(Refused::Scope("messages.send"))
    );
    assert_eq!(
        grant.request(&target, "GET", Use::default(), &["moderation"], never),
        Err(Refused::Scope("moderation"))
    );
    assert_eq!(
        grant.request(&b.api(&route).unwrap(), "GET", Use::default(), &[], never),
        Err(Refused::Account)
    );
    let session = Secret::new("a".repeat(64));
    let device = Device::session(account, &a, &session).unwrap();
    assert!(device.identity(None).is_err());
    assert_eq!(device.identity(Some("second")), Ok("second"));
    assert!(Personal::new(account, BTreeSet::new(), session).is_err());
}
