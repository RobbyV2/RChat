use std::fs;
use std::path::Path;

use rchat_cli_core::{Exit, account::LocalBook};
use serde_json::{Value, json};

#[test]
fn current_choice_and_site_defaults_persist_but_recent_reads_never_pick_the_next_writer() {
    let folder = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(folder.path()).unwrap();
    assert!(matches!(LocalBook::open(folder.path()), Err(Exit::Busy)));
    let first = book.login("A.test:443", "Ann").unwrap();
    assert_eq!(first.origin, "https://a.test");
    assert_eq!(first.data_dir, folder.path());
    book.remember(&first, "site-a").unwrap();
    let second = book.login("a.test", "Bea").unwrap();
    assert_eq!(second.instance_id.as_deref(), Some("site-a"));
    assert_ne!(first.data_dir, second.data_dir);
    assert_eq!(book.remember(&second, "wrong"), Err(Exit::Conflict));
    book.remember(&second, "site-a").unwrap();
    assert_eq!(
        book.resolve(Some("a.test"), None, false)
            .unwrap()
            .username
            .as_deref(),
        Some("bea")
    );
    assert!(matches!(
        book.resolve(Some("a.test"), None, true),
        Err(Exit::Usage)
    ));
    assert_eq!(book.select("missing@a.test"), Err(Exit::Missing));
    book.select("ann@a.test").unwrap();
    let third = book.login("b.test", "Ann").unwrap();
    book.remember(&third, "site-b").unwrap();
    book.select("ann@b.test").unwrap();
    drop(book);

    let mut book = LocalBook::open(folder.path()).unwrap();
    assert_eq!(
        book.list(),
        [
            ("ann@a.test".into(), false),
            ("bea@a.test".into(), false),
            ("ann@b.test".into(), true)
        ]
    );
    let active = book.resolve(None, None, true).unwrap();
    assert_eq!(active.id.as_deref(), Some("ann@b.test"));
    let a = book.resolve(Some("a.test"), None, true).unwrap();
    assert_eq!(a.id.as_deref(), Some("ann@a.test"));
    assert!(
        book.resolve(Some("a.test"), Some("ann@b.test"), true)
            .is_err()
    );
    let b = book.resolve(None, Some("bea@a.test"), true).unwrap();
    assert_eq!(b.data_dir, second.data_dir);
    book.remove("ann@a.test").unwrap();
    assert_eq!(
        book.resolve(Some("a.test"), None, true).unwrap().id,
        second.id
    );
    assert_ne!(
        book.login("a.test", "Cara").unwrap().data_dir,
        first.data_dir
    );
    assert_ne!(
        book.login("a.test", "Cara").unwrap().data_dir,
        second.data_dir
    );
    book.remove("ann@b.test").unwrap();
    assert_eq!(book.list(), [("bea@a.test".into(), false)]);
    assert!(book.resolve(Some("b.test"), None, false).is_err());
}

#[test]
fn one_time_choices_are_scoped_to_the_requested_instance_and_never_become_defaults() {
    let folder = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(folder.path()).unwrap();
    for (site, name) in [("a.test", "ann"), ("a.test", "bea"), ("b.test", "bea")] {
        let local = book.login(site, name).unwrap();
        book.remember(&local, site).unwrap();
    }
    book.select("bea@b.test").unwrap();
    let chosen = book
        .resolve_with(Some("A.test:443"), None, true, |ids| {
            assert_eq!(ids, ["ann@a.test", "bea@a.test"]);
            Ok(0)
        })
        .unwrap();
    assert_eq!(chosen.id.as_deref(), Some("ann@a.test"));
    assert_eq!(
        book.resolve(None, None, true).unwrap().id.as_deref(),
        Some("bea@b.test")
    );
    assert_eq!(
        book.resolve(Some("a.test"), None, false)
            .unwrap()
            .id
            .as_deref(),
        Some("bea@a.test")
    );
    assert!(matches!(
        book.resolve_with(Some("a.test"), None, true, |_| Ok(2)),
        Err(Exit::Usage)
    ));
    assert!(matches!(
        book.resolve_with(Some("a.test"), None, true, |_| Err(Exit::Cancelled)),
        Err(Exit::Cancelled)
    ));
    assert!(matches!(
        book.resolve_with(Some("a.test"), Some("bea@b.test"), true, |_| panic!(
            "never prompt to replace a mismatched account"
        )),
        Err(Exit::Usage)
    ));
}

#[test]
fn legacy_sessions_are_only_selected_on_an_explicit_origin() {
    let folder = tempfile::tempdir().unwrap();
    let book = LocalBook::open(folder.path()).unwrap();
    assert!(book.resolve(None, None, false).is_err());
    let old = book.resolve(Some("localhost:8443"), None, false).unwrap();
    assert_eq!(old.origin, "https://localhost:8443");
    assert_eq!(old.data_dir, folder.path());
    assert_eq!(old.username, None);
    assert!(
        book.resolve(Some("localhost:8443"), Some("ann@localhost:8443"), false)
            .is_err()
    );
}

#[test]
fn no_directory_names_come_from_personal_data_and_malformed_metadata_is_preserved() {
    let folder = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(folder.path()).unwrap();
    let first = book.login("a.test", "Ann").unwrap();
    book.remember(&first, "original").unwrap();
    let other = book.login("a.test", "../../outside").unwrap();
    let relative = other.data_dir.strip_prefix(folder.path()).unwrap();
    assert_eq!(relative.parent(), Some(Path::new("accounts")));
    assert!(!relative.to_string_lossy().contains("outside"));
    let path = folder.path().join("book.json");
    let saved = fs::read(&path).unwrap();
    let mut changed = other;
    changed.data_dir = folder.path().to_owned();
    assert_eq!(book.remember(&changed, "original"), Err(Exit::Conflict));
    assert_eq!(saved, fs::read(&path).unwrap());
    drop(book);

    let good: Value = serde_json::from_slice(&saved).unwrap();
    for (property, bad) in [
        ("v", json!(9)),
        ("current", json!("nobody@a.test")),
        ("defaults", json!({"https://b.test":"ann@a.test"})),
        ("token", json!("must not be written")),
        (
            "instances",
            json!([good["instances"][0], good["instances"][0]]),
        ),
    ] {
        let mut value = good.clone();
        value[property] = bad;
        let input = value.to_string();
        fs::write(&path, input.as_bytes()).unwrap();
        assert!(LocalBook::open(folder.path()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), input);
    }
}

#[cfg(unix)]
#[test]
fn refuse_links_and_insecure_book_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().join("client");
    let mut book = LocalBook::open(&root).unwrap();
    let first = book.login("a.test", "Ann").unwrap();
    book.remember(&first, "original").unwrap();
    let path = root.join("book.json");
    assert_eq!(root.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    for file in [path.clone(), root.join("book.lock")] {
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let elsewhere = folder.path().join("target");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, root.join("accounts")).unwrap();
    assert!(book.login("a.test", "different").is_err());
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    drop(book);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(LocalBook::open(&root).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let alias = folder.path().join("copy");
    fs::rename(&path, &alias).unwrap();
    symlink(&alias, &path).unwrap();
    assert!(LocalBook::open(&root).is_err());
    let child = root.join("child");
    fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(LocalBook::open(&root).is_err());
    assert!(LocalBook::open(&child).is_err());
}

#[test]
fn local_vault_upgrades_the_existing_installation_and_stays_bound_to_its_account() {
    use rchat_cli_core::output::Secret;
    use rchat_client::Client;
    let folder = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(folder.path()).unwrap();
    let local = book.login("a.test", "ann").unwrap();
    let builder = || Client::builder(&local.origin).data_dir(&local.data_dir);
    // Simulate a legacy single-account installation.
    drop(builder().build().unwrap());
    let original = fs::read_dir(folder.path())
        .unwrap()
        .flatten()
        .map(|e| e.path().join("client-id"))
        .find(|p| p.is_file())
        .unwrap();
    let client_id = fs::read(&original).unwrap();
    assert_eq!(client_id.len(), 22);
    let phrase = || Secret::new("a local test passphrase".into());
    let vault = book
        .unlock(&local, false, |new| {
            assert!(new);
            Ok(phrase())
        })
        .unwrap();
    drop(builder().storage_vault(vault.clone()).build().unwrap());
    let wrapped = fs::read(&original).unwrap();
    assert_ne!(wrapped, client_id);
    assert!(builder().build().is_err());
    let sealed = vault.seal("local", "session.key", b"test").unwrap();
    book.remember(&local, "site-a").unwrap();
    let local_again = book.resolve(None, None, false).unwrap();
    let second = book.login("a.test", "bea").unwrap();
    let another = book
        .unlock(&second, true, |new| {
            assert!(!new);
            Ok(phrase())
        })
        .unwrap();
    assert!(another.open("local", "session.key", &sealed).is_err());
    assert!(
        book.unlock(&local_again, false, |_| Ok(Secret::new(
            "some wrong passphrase".into()
        )))
        .is_err()
    );
    let opened = book.unlock(&local_again, false, |_| Ok(phrase())).unwrap();
    drop(builder().storage_vault(opened.clone()).build().unwrap());
    assert_eq!(fs::read(&original).unwrap(), wrapped);
    assert_eq!(
        opened
            .open("local", "session.key", &sealed)
            .unwrap()
            .as_slice(),
        b"test"
    );
    assert!(opened.open("local", "device.key", &sealed).is_err());
    let meta = folder.path().join("seal.json");
    fs::remove_file(&meta).unwrap();
    assert!(
        book.unlock(&local_again, false, |_| panic!("no replacement key"))
            .is_err()
    );
    assert!(!meta.exists());
}
