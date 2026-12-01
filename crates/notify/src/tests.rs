use super::*;
use serde_json::json;

#[test]
fn existing_rules_round_trip_including_timed_and_permanent_mutes() {
    for document in [
        json!({}),
        json!({"level": "mentions", "muteUntil": 182.5, "suppressEveryone": true}),
        json!({"level": "nothing", "muteUntil": "forever", "suppressRoles": true}),
    ] {
        let rule: Rule = serde_json::from_value(document.clone()).unwrap();
        assert_eq!(serde_json::to_value(rule).unwrap(), document);
    }
}

#[test]
fn channel_level_overrides_parent_but_either_mute_holds_until_its_deadline() {
    let parent = Rule {
        level: Some(Level::All),
        mute_until: Some(MuteUntil::At(120.5)),
        ..Rule::default()
    };
    let child = Rule {
        level: Some(Level::Nothing),
        mute_until: Some(MuteUntil::At(110.0)),
        ..Rule::default()
    };
    let resolve = |own, now| Place::Server.resolve(own, parent, now);
    assert_eq!(resolve(Rule::default(), 110.0).level, Level::All);
    assert_eq!(
        resolve(child, 120.0),
        Resolved {
            level: Level::Nothing,
            muted: true
        }
    );
    assert!(!resolve(child, 120.5).muted);
    assert!(
        resolve(
            Rule {
                mute_until: Some(MuteUntil::Forever),
                ..child
            },
            1000.0
        )
        .muted
    );
    assert_eq!(Place::Direct.level(None, None), Level::All);
    assert_eq!(Place::Server.level(None, None), Level::Mentions);
}

#[test]
fn unread_badge_and_alert_have_separate_account_rules() {
    for level in [Level::All, Level::Mentions, Level::Nothing] {
        for muted in [false, true] {
            let rule = Resolved { level, muted };
            assert_eq!(rule.ping_badge(), level != Level::Nothing);
            assert_eq!(rule.unread_dot(), !muted);
            for thread in [Thread::Main, Thread::Followed, Thread::Unfollowed] {
                assert_eq!(
                    rule.alerts(Arrival::Ping, false, thread),
                    !muted && level != Level::Nothing
                );
                assert_eq!(
                    rule.alerts(Arrival::Message, false, thread),
                    !muted && level == Level::All && thread != Thread::Unfollowed
                );
                assert!(!rule.alerts(Arrival::Ping, true, thread));
                assert!(!rule.alerts(Arrival::Message, true, thread));
            }
        }
    }
}

#[test]
fn group_rule_filters_each_addressed_kind_and_leaves_personal_pings_alone() {
    for suppress_everyone in [false, true] {
        for suppress_roles in [false, true] {
            let rule = Rule {
                suppress_everyone,
                suppress_roles,
                ..Rule::default()
            };
            assert_eq!(rule.allows_group(GroupKind::Everyone), !suppress_everyone);
            assert_eq!(rule.allows_group(GroupKind::Here), !suppress_everyone);
            assert_eq!(rule.allows_group(GroupKind::Role), !suppress_roles);
            assert!(Place::Server.resolve(Rule::default(), rule, 0.0).alerts(
                Arrival::Ping,
                false,
                Thread::Unfollowed
            ));
        }
    }
}

#[test]
fn quiet_intervals_have_inclusive_starts_and_exclusive_ends() {
    for (start, end) in [(70, 180), (1300, 400)] {
        assert!(super::quiet_minute(start, end, start));
        assert!(!super::quiet_minute(start, end, end));
    }
    assert!(!super::quiet_minute(120, 120, 120));
    assert!(!super::quiet_minute(1400, 800, 1440));
}
