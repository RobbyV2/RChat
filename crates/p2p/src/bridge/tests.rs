use super::{visits::fixture, *};
use crate::proto::keys::KeyPair;

const G: &str = "f0ab34cdae122312";

#[test]
fn capacity_includes_concurrent_joins_and_reports_follow_acceptance() {
    let me = KeyPair::from_seed([3; 32]).id();
    let mut p = Publications::default();
    assert_eq!(p.begin("r", false, 1, 20), Join::Refused);
    assert_eq!(p.begin("r", true, 1, 20), Join::Started);
    assert_eq!(p.begin("r", true, 1, 20), Join::Refused);
    assert_eq!(p.begin("other", true, 1, 20), Join::Full);
    assert_eq!(p.kept(), json!([]));
    let view = fixture(&me, true, true);
    assert!(p.joined("r", &me, &view, 30));
    assert_eq!(p.begin("r", true, 1, 35), Join::Already);
    assert_eq!(p.kept(), json!([{"room":"r","since":30,"listed":true}]));
    assert_eq!(
        view.fact("r"),
        json!({"room":"r","name":"Book club","read":true,"chat":true,"voice":true})
    );
}

#[test]
fn replayed_join_expired_request_or_code_by_an_ordinary_member_cannot_publish() {
    let me = KeyPair::from_seed([3; 32]).id();
    let mut p = Publications::default();
    let mut view = fixture(&me, true, true);
    p.begin("r", true, 1, 26);
    assert!(!p.joined("r", &me, &view, 26));
    p.forget("r");
    p.begin("r", true, 1, 20);
    assert!(!p.joined("r", &me, &view, 20 + JOIN_MS));
    view.summary["members"]["issuer"]["perms"] = json!(0);
    assert!(!p.joined("r", &me, &view, 26));
    view.summary["members"]["issuer"]["perms"] = json!(SERVER);
    view.summary["members"]["issuer"]["m"] = json!("leave");
    assert!(!p.joined("r", &me, &view, 26));
    assert!(!p.published("r"));
}

#[test]
fn persisted_listing_loses_grace_and_a_ban_removes_the_room() {
    let me = KeyPair::from_seed([4; 32]).id();
    let mut p = Publications::restore(json!([{"room":"r","since":10}])).unwrap();
    let unlisted = fixture(&me, false, true);
    assert_eq!(p.check("r", &unlisted, 10 + GRACE_MS), Change::Unchanged);
    assert_eq!(p.check("r", &unlisted, 11 + GRACE_MS), Change::Leave);
    let mut listed = fixture(&me, true, true);
    assert_eq!(p.check("r", &listed, 20), Change::Persist);
    let mut again = Publications::restore(p.kept()).unwrap();
    assert_eq!(again.check("r", &unlisted, 21), Change::Leave);
    listed.summary["members"][&me]["m"] = json!("ban");
    assert_eq!(again.check("r", &listed, 21), Change::Leave);
    assert!(listed.public().is_none());
    again.forget("r");
    assert_eq!(again.kept(), json!([]));
}

#[test]
fn public_channels_private_frames_and_live_only_history_are_independent() {
    let me = KeyPair::from_seed([1; 32]).id();
    let off = fixture(&me, false, true);
    assert!(off.public().is_none());
    assert!(off.frame("private").is_none());
    let hidden = fixture(&me, true, false);
    assert!(hidden.public().is_none());
    assert!(hidden.frame("public").is_none());
    assert_eq!(hidden.page("secret", Some("private")), Some(true));
    assert_eq!(hidden.page("chat", Some("private")), None);
    let view = fixture(&me, true, true);
    let room = view.public().unwrap();
    assert_eq!(room["members"], 1);
    assert_eq!(room["channels"].as_array().unwrap().len(), 2);
    assert!(view.frame("bad").is_none());
    assert_eq!(view.page("secret", None), None);
    assert_eq!(view.page("chat", None), Some(false));
    assert_eq!(view.page("chat", Some("public")), Some(false));
    assert_eq!(view.page("voice", None), None);
}

#[test]
fn forum_frames_are_read_only_and_private_links_stay_channel_scoped() {
    let me = KeyPair::from_seed([3; 32]).id();
    let view = fixture(&me, true, true);
    let frame = view.frame("forum").unwrap();
    assert_eq!(frame["kind"], "forum");
    assert_eq!(frame["composer"], false);
    assert_eq!(frame["send"], false);
    assert!(view.channel("questions").is_none());
    assert_eq!(view.page("questions", Some("faq")), None);
    assert_eq!(view.forum("forum", "questions"), Some((me.as_str(), false)));
    assert_eq!(view.forum("faq", "questions"), Some((me.as_str(), true)));
    assert_eq!(view.forum("faq", "chat"), None);
    assert_eq!(view.forum("public", "chat"), None);
    assert!(fixture(&me, true, false).frame("forum").is_none());
    assert!(fixture(&me, false, true).frame("faq").is_none());
}

#[test]
fn moderation_limits_only_the_target_guest_and_expires_at_the_signed_time() {
    let me = KeyPair::from_seed([2; 32]).id();
    let mut v = fixture(&me, true, true);
    v.summary["guestMods"] =
        json!({(G):{"g":G,"chat_until":3001,"voice_until":2000,"muted_until":4000}});
    let mut posts = Posts::default();
    let ask = json!({"room":"r","ch":"chat","body":"hello","g":G});
    assert_eq!(
        posts.reserve(&v, &ask, 2999),
        Post::Refused(json!({"refused":"paused","until":4}))
    );
    assert_eq!(v.moderated(false, 3000), vec![json!({"g":G,"until":4})]);
    assert_eq!(
        v.moderated(true, 1000),
        vec![json!({"g":G,"out":2,"muted":4})]
    );
    assert_eq!(v.voice("voice", G, 1999), None);
    assert_eq!(v.voice("voice", G, 2000), Some(false));
    assert_eq!(v.voice("voice", G, 4000), Some(true));
    assert_eq!(v.voice("voice", "invalid", 4000), None);
    assert!(v.moderated(false, 3001).is_empty());
    let sent = Post::Send(json!({"ch":"chat","body":"hello","g":G}));
    assert_eq!(posts.reserve(&v, &ask, 3001), sent);
    assert_eq!(
        posts.reserve(&v, &ask, 3002),
        Post::Refused(json!({"refused":"slow","until":14}))
    );
    let mut other = ask.clone();
    other["g"] = json!("aaaabbbbccccdddd");
    assert!(matches!(posts.reserve(&v, &other, 3002), Post::Send(_)));
    posts.release(&ask);
    assert_eq!(posts.reserve(&v, &ask, 3002), sent);
    other["ch"] = json!("secret");
    assert_eq!(posts.reserve(&v, &other, 3002), Post::Denied);
}
