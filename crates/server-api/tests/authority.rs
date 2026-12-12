use rchat_server_api::{
    AccountRef, Caller, DomainId, Gated, Grant, MessageDraft, PlaceRef, Point, Refused, Seal,
    points, seal,
};
use std::sync::OnceLock;

fn host() -> &'static Seal {
    static SEAL: OnceLock<&'static Seal> = OnceLock::new();
    #[allow(deprecated)]
    SEAL.get_or_init(|| seal::take_seal().unwrap())
}

#[test]
fn a_call_cannot_lend_its_grant_to_another_thread_or_nested_call() {
    let seal = host();
    let grant = Grant::issue(seal, 1);
    let viewer = Caller::issue(seal, None, true, DomainId::issue(seal, 3));
    let gated = Gated::issue(seal, viewer, (), &grant);
    let _outer = seal::polling(seal, 1);
    assert_eq!(gated.bound(), Ok(()));
    {
        let _inner = seal::polling(seal, 2);
        assert_eq!(gated.bound(), Err(Refused::OtherCall));
    }
    std::thread::scope(|scope| {
        scope.spawn(|| assert_eq!(gated.bound(), Err(Refused::OtherCall)));
    });
    assert_eq!(gated.bound(), Ok(()));
    grant.revoke();
    assert_eq!(gated.bound(), Err(Refused::Ended));
}

#[test]
fn even_identical_authors_and_channels_cannot_exchange_drafts() {
    let seal = host();
    let author = AccountRef::issue(seal, 93383, "alex", "Alex");
    assert!(!format!("{author:?}").contains("93383"));
    let place = PlaceRef::issue(seal, "garden", Some((10, "books")));
    let issue = |text| MessageDraft::issue(seal, place.clone(), author.clone(), text);
    let original = issue(Some("first".to_string()));
    let other = issue(Some("second".to_string()));
    let mut edited = original.clone();
    edited.set_text("second");
    assert!(points::message::Create1::permits_input(
        &original, &edited, "notes"
    ));
    assert!(!points::message::Create1::permits_input(
        &original, &other, "notes"
    ));
    let mut encrypted = issue(None);
    encrypted.set_text("no");
    assert_eq!(encrypted.text(), None);
}
