use super::*;
use clap::Parser;
use std::fs;

#[test]
fn private_values_and_removal_confirmation_do_not_go_in_argv() {
    const EVENT: &str = "JIWYWrg2GHFUC4uIw8s10CCw-4Je33bXK9jAHeuhmK4";
    let parses = |args: &[&str]| {
        super::super::Options::try_parse_from(
            ["rchat-cli", "p2p"].into_iter().chain(args.iter().copied()),
        )
        .is_ok()
    };
    for valid in [
        &["identity", "create", "--interface", "127.0.0.1"][..],
        &[
            "--identity",
            "second",
            "identity",
            "import",
            "--file",
            "backup",
        ],
        &["identity", "export", "--out", "transfer"],
        &["identity", "card", "--show-secret"],
        &["identity", "list"],
        &["identity", "remove", "--identity", "main"],
        &["add-contact"],
        &["add-contact", "--qr-image", "card.png"],
        &["contact-verify", "room", "--qr-image", "verify.png"],
        &["join", "--qr-image", "invite.jpg", "--preview"],
        &["call", "room", "--listen-only", "--answer-only"],
        &["call", "room", "--interface", "127.0.0.1", "--relay-only"],
        &["contact-verify", "dm"],
        &["contact-code", "dm", "--out", "verification"],
        &["contact-code", "dm", "--show-secret"],
        &["join"],
        &["join", "--preview"],
        &["rooms"],
        &["pending"],
        &["listen", "--interface", "127.0.0.1", "--relay-only"],
        &[
            "download",
            "room",
            "event",
            "--attachment",
            "2",
            "--out",
            ".",
        ],
        &["read", "room", "--channel", "general", "--follow"],
        &["read", "room", "--thread", EVENT, "--follow"],
        &["send", "room", "-", "--via", "dm", "--wait", "12"],
        &["reply", "room", EVENT, "-", "--in-thread", "--wait", "60"],
        &["edit", "room", EVENT, "--channel", "general", "--via", "dm"],
        &["delete", "dm", EVENT, "--relay-only"],
        &["react", "dm", EVENT, "👍"],
        &["unreact", "dm", EVENT, "👩‍🔬", "--thread", EVENT],
    ] {
        assert!(parses(valid), "{valid:?}");
    }
    for bad in [
        &["identity", "create", "secret"][..],
        &[
            "identity",
            "import",
            "--file",
            "backup",
            "--passphrase",
            "secret",
        ],
        &["identity", "export", "--show-secret"],
        &["identity", "card", "--show-secret", "--out", "file"],
        &["identity", "remove", "--yes"],
        &["call", "room", "--listen-only", "--muted"],
        &["call", "room", "--answer-only", "--yes"],
        &["call", "room", "--listen-only", "--input", "mic"],
        &["identity", "remove", "--confirm-remove=main"],
        &["identity", "show", "--identity", "../other"],
        &["join", "rci1.secret"],
        &["join", "--preview", "rcl1.private"],
        &["add-contact", "rcp1.secret"],
        &["contact-verify", "dm", "rcv1.secret"],
        &["contact-verify", "dm", "--yes"],
        &[
            "contact-code",
            "dm",
            "--show-secret",
            "--out",
            "verification",
        ],
        &["listen", "--relay-only", "--allow-relay", "relay.test"],
        &["download", "room", "event", "--attachment", "0"],
        &["read", "room", "--follow", "--before", "4"],
        &["send", "room", "body", "--wait", "0"],
        &["send", "room", "body", "--wait", "61"],
        &["read", "room", "--thread", "not-an-id"],
        &["reply", "room", EVENT, "--thread", EVENT, "--in-thread"],
        &["reply", "room", EVENT, "--wait", "0"],
        &["edit", "room", EVENT, "--wait", "61"],
        &["delete", "room", EVENT, "--yes"],
        &["delete", "room", EVENT, "--confirm", EVENT],
        &["react", "dm", EVENT, "hello"],
        &["unreact", "dm", EVENT, "👍👍"],
        &[
            "edit",
            "dm",
            EVENT,
            "--relay-only",
            "--allow-relay",
            "relay.test",
        ],
    ] {
        assert!(!parses(bad), "{bad:?}");
    }
}

#[test]
fn only_interactive_saved_sessions_can_reach_the_account_book() {
    assert_eq!(check_account(true, false, true), Err(Exit::Refused));
    assert_eq!(check_account(false, true, true), Err(Exit::Refused));
    assert_eq!(check_account(false, false, false), Err(Exit::SignIn));
    assert_eq!(check_account(false, false, true), Ok(()));
}

#[tokio::test]
async fn guests_cannot_create_or_probe_a_data_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("private");
    let args = Args {
        identity: None,
        interface: None,
        relay_only: false,
        allow_relay: vec![],
        action: Action::Identity(Operation::List),
    };
    assert_eq!(
        run(args, None, None, Some(root.clone()), true).await,
        Err(Exit::Refused)
    );
    assert!(!root.exists());
}

#[test]
fn slots_stay_within_the_selected_account_and_are_never_overwritten() {
    let saved = ["work".to_string()];
    assert_eq!(select(&[], None, true).unwrap(), "main");
    assert_eq!(select(&[], None, false), Err(Exit::Missing));
    assert_eq!(select(&saved, None, false).unwrap(), "work");
    assert_eq!(select(&saved, None, true), Err(Exit::Usage));
    assert_eq!(
        select(&saved, Some("WORK".into()), true),
        Err(Exit::Conflict)
    );
    assert_eq!(
        select(&saved, Some("other".into()), false),
        Err(Exit::Missing)
    );
    assert_eq!(select(&saved, Some("other".into()), true).unwrap(), "other");
    let full = (0..8).map(|i| i.to_string()).collect::<Vec<_>>();
    assert_eq!(select(&full, Some("next".into()), true), Err(Exit::Limit));
    for bad in [
        "",
        "x/y",
        "a.b",
        "x y",
        &"a".repeat(65),
        &format!("rcp_{}", "A".repeat(43)),
    ] {
        assert!(slot(bad).is_err());
    }
}

#[test]
fn direct_network_exposure_is_explicit_and_relays_are_opt_in() {
    assert!(options("main".into(), None, vec![]).is_err());
    for address in ["0.0.0.0", "::", "::ffff:0.0.0.0", "ff02::1", "224.0.0.1"] {
        assert!(options("main".into(), Some(address.parse().unwrap()), vec![]).is_err());
    }
    let address = Some("127.0.0.1".parse().unwrap());
    assert!(
        options("main".into(), address, vec![])
            .unwrap()
            .allowed_relays
            .is_empty()
    );
    for invalid in ["https://relay.test/", "user@relay.test", "host:8080"] {
        assert!(options("main".into(), address, vec![invalid.into()]).is_err());
    }
    let relay = options("second".into(), address, vec!["relay.test".into()]).unwrap();
    assert_eq!(relay.slot, "second");
    assert_eq!(relay.allowed_relays, ["relay.test"]);
}

#[test]
fn imports_and_uploads_accept_only_bounded_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    fs::write(&path, b"123").unwrap();
    assert_eq!(read_file(&path, 3).unwrap().as_slice(), b"123");
    assert!(matches!(read_file(&path, 2), Err(Exit::Limit)));
    assert!(read_file(dir.path(), 3).is_err());
    #[cfg(unix)]
    {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(path, &link).unwrap();
        assert!(read_file(&link, 3).is_err());
    }
}
