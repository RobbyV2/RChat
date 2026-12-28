use super::super::Options;
use super::*;
use clap::{CommandFactory, Parser};
use rchat_cli_core::command::{Encryption, Request, Stop, Tier};
use std::collections::BTreeSet;

fn call(args: &[&str]) -> Verb {
    Verb {
        help: false,
        action: Some(Action::Call(args.iter().map(|s| s.to_string()).collect())),
    }
}

#[test]
fn every_eligible_user_operation_is_listed_and_no_other_operation_is_exposed() {
    let expected: BTreeSet<_> = api::entries(false)
        .filter(|entry| entry.skipped().is_none())
        .map(|entry| entry.op.id)
        .collect();
    let root = Options::command();
    let index = catalog().unwrap();
    assert_eq!(index.len(), GROUPS.len());
    let mut mapped = BTreeSet::new();
    for &noun in GROUPS {
        assert!(!matches!(
            noun,
            "account" | "admin" | "api" | "apps" | "bridge" | "catalog" | "publish" | "serve"
        ));
        assert!(root.find_subcommand(noun).is_some(), "{noun}");
        let verbs = operations(noun).unwrap();
        assert!(!verbs.is_empty(), "{noun}");
        let mut bytes = Vec::new();
        list(noun, &verbs, false, &mut bytes).unwrap();
        let listing = String::from_utf8(bytes).unwrap();
        assert!(listing.lines().all(|line| line.contains('\t')));
        for (verb, entry) in verbs {
            assert!(
                listing
                    .lines()
                    .any(|line| line.starts_with(&format!("{noun} {verb}\t")))
            );
            assert!(
                verb.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            );
            assert!(!verb.starts_with('-') && verb != "help");
            assert!(!entry.op.path.starts_with("/admin/"));
            assert_eq!(entry.skipped(), None);
            assert_eq!(entry.guard().unwrap().id(), entry.op.id);
            mapped.insert(entry.op.id);
        }
    }
    assert_eq!(mapped, expected);
}

#[test]
fn group_help_and_action_help_reach_their_own_parsers() {
    let parse = |args: &[&str]| {
        let options = Options::try_parse_from(
            ["rchat-cli", "post"]
                .into_iter()
                .chain(args.iter().copied()),
        )
        .unwrap();
        let Command::Group(Group::Post(verb)) = options.command else {
            panic!("post group was shadowed");
        };
        verb
    };
    assert!(parse(&["--help"]).help);
    let verb = parse(&["delete", "--help"]);
    assert!(!verb.help);
    assert!(matches!(verb.action, Some(Action::Call(args)) if args == ["delete", "--help"]));
}

#[test]
fn generated_names_and_legacy_shortcuts_dispatch_to_the_matching_operation() {
    for (noun, verb, id) in [
        ("message", "delete", "delete_message"),
        ("friend", "accept", "accept_request"),
        ("e2ee", "status", "e2ee_me"),
        ("server", "join", "join_server"),
        ("server", "list-remote", "remote_servers"),
        ("server", "get-remote", "remote_server"),
        ("letter", "list", "letters_list"),
        ("member", "ban", "ban_member"),
        ("message", "send-dm", "send_dm_message"),
        ("feed", "list", "social_feed"),
        ("feed", "following", "profile_posts_following"),
        ("profile", "posts", "profile_posts_list"),
        ("post", "create", "profile_posts_create"),
        ("post", "get", "profile_posts_get_post"),
        ("post", "delete", "profile_posts_delete_post"),
        ("activitypub", "feed", "activitypub_feed"),
        ("app", "list", "workspace_apps"),
        ("app", "get", "workspace_app"),
        ("app", "doc-save", "doc_save"),
        ("app", "export", "app_export"),
        ("application", "list", "list_applications"),
        ("forum", "posts-list", "forum_posts_list"),
        ("forum", "posts", "forum_posts_list"),
        ("remote", "messages", "remote_messages"),
        ("remote", "upload", "remote_upload"),
        ("media", "upload", "upload_media"),
        ("settings", "get", "get_settings"),
        ("settings", "request-deletion", "request"),
        ("automation", "create", "create_automation"),
        ("scheduled", "send-now", "send_scheduled_now"),
        ("service", "health", "health"),
    ] {
        assert_eq!(catalog().unwrap()[noun][verb].op.id, id);
        let parsed = Options::try_parse_from(["rchat-cli", noun, verb]).unwrap();
        let Command::Group(group) = parsed.command else {
            panic!("{noun} {verb} was shadowed");
        };
        assert!(matches!(group.command(), Ok(Some(Command::Api(_)))));
    }
}

#[test]
fn unknown_tags_and_short_name_collisions_are_deterministic() {
    assert_eq!(primary("Future", "new_feature"), ("service", "new_feature"));
    assert_eq!(primary("Letters", "letters_future"), ("letter", "future"));
    let app = &catalog().unwrap()["app"];
    for choices in [[app["get"], app["list"]], [app["list"], app["get"]]] {
        let mut names = Candidates::default();
        for entry in choices {
            names.add("app", "workspace", entry);
        }
        names.add("app", "help", app["get"]);
        names.add("dm", "call", app["list"]);
        let index = names.finish().unwrap();
        assert!(!index["app"].contains_key("workspace"));
        assert!(!index["app"].contains_key("help"));
        assert!(!index["dm"].contains_key("call"));
        for entry in choices {
            let verb = format!("op-{}", entry.name());
            assert_eq!(index["app"][&verb].op.id, entry.op.id);
        }
    }
}

#[test]
fn unregistered_verbs_cannot_dispatch_hidden_or_administrative_operations() {
    for (noun, verb) in [
        ("admin", "overview"),
        ("service", "handler"),
        ("service", "sql"),
        ("auth", "backchannel-logout"),
        ("server", "admin-delete-server"),
        ("settings", "op-admin-site-action"),
        ("post", "delete-post/../admin"),
        ("app", "workspace"),
    ] {
        assert!(matches!(resolve(noun, call(&[verb])), Err(Exit::Usage)));
    }
}

#[test]
fn aliases_retain_private_fields_and_confirmation_and_encryption_policies() {
    let index = catalog().unwrap();
    let login = index["auth"]["login"];
    assert!(
        login
            .command()
            .unwrap()
            .try_get_matches_from(["login", "--password", "private"])
            .is_err()
    );
    let token = index["settings"]["create-token"].guard().unwrap();
    assert_eq!(token.authorize(&Request::default()).err(), Some(Stop::Once));
    for (noun, verb) in [
        ("post", "delete"),
        ("app", "delete-reply"),
        ("remote", "delete"),
        ("letter", "draft-delete"),
    ] {
        let guard = index[noun][verb].guard().unwrap();
        assert_eq!(guard.tier(), &Tier::Irreversible("delete".into()));
        assert!(guard.authorize(&Request::default()).is_err());
    }
    for noun in ["channel", "dm", "remote"] {
        let guard = index[noun]["send"].guard().unwrap();
        assert_eq!(
            guard.authorize(&Request::default()).err(),
            Some(Stop::UnknownEncryption)
        );
        let encrypted = Request {
            place: Encryption::Encrypted,
            ..Request::default()
        };
        assert_eq!(guard.authorize(&encrypted).err(), Some(Stop::Encrypted));
    }
}

#[test]
fn dm_calls_use_the_browser_handoff() {
    assert!(matches!(
        resolve("dm", call(&["call", "@alex", "--watch"])),
        Ok(Some(Command::Voice(_)))
    ));
    assert!(matches!(
        resolve("dm", call(&["call", "@alex", "--token", "value"])),
        Err(Exit::Usage)
    ));
    assert!(!operations("dm").unwrap().contains_key("call"));
}
