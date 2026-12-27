//! Offline commands must work on a machine that has never had a login.
use rchat_cli_core::Exit;
use std::{fs, path::Path, process::Command};

fn cli(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rchat-cli"));
    for key in [
        "RCHAT_TOKEN",
        "RCHAT_TOKEN_FILE",
        "RCHAT_ACCOUNT",
        "RCHAT_CLI_INSTANCE",
        "RCHAT_CLI_TUI_THEME",
        "RCHAT_CLI_TUI_STREAMER",
    ] {
        command.env_remove(key);
    }
    command.arg("--data-dir").arg(dir);
    command
}

#[test]
fn offline_account_choices_and_call_filters_work_without_credentials() {
    use rchat_cli_core::account::LocalBook;
    let temp = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(temp.path()).unwrap();
    for (host, user) in [("a.test", "ann"), ("a.test", "bea"), ("b.test", "ann")] {
        let local = book.login(host, user).unwrap();
        book.remember(&local, host).unwrap();
    }
    book.select("ann@b.test").unwrap();
    drop(book);
    let run = |args: &[&str]| cli(temp.path()).args(args).output().unwrap();
    let history = run(&["history", "--instance", "a.test", "--export", "json"]);
    assert!(history.status.success());
    assert_eq!(String::from_utf8_lossy(&history.stdout).trim(), "[]");
    assert!(String::from_utf8_lossy(&history.stderr).contains("bea@a.test"));
    let clear = run(&["history", "clear", "--instance", "a.test"]);
    assert_eq!(clear.status.code(), Some(Exit::Usage as i32));
    let choices = String::from_utf8_lossy(&clear.stderr);
    assert!(choices.contains("ann@a.test") && choices.contains("bea@a.test"));
    assert!(choices.contains("--account") && !choices.contains("ann@b.test"));
    let unknown = run(&["voice", "status", "--instance", "unknown.test"]);
    assert_eq!(unknown.status.code(), Some(Exit::Usage as i32));
    assert!(unknown.stdout.is_empty());
    assert!(!temp.path().join("seal.json").exists());
}

#[test]
fn qr_images_round_trip_without_overwriting_or_implicitly_revealing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("accounts");
    let file = temp.path().join("code.png");
    let text = "https://chat.example/config/012345abcdef/";
    let encode = || {
        cli(&root)
            .args(["qr", text, "--out"])
            .arg(&file)
            .output()
            .unwrap()
    };
    assert!(encode().status.success());
    let original = fs::read(&file).unwrap();
    assert!(original.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(!encode().status.success());
    assert_eq!(fs::read(&file).unwrap(), original);
    let read = |reveal| {
        let mut command = cli(&root);
        command.args(["qr", "--read"]).arg(&file);
        if reveal {
            command.arg("--show-secret");
        }
        command.output().unwrap()
    };
    let hidden = read(false);
    assert_eq!(hidden.status.code(), Some(Exit::Usage as i32));
    assert!(hidden.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&hidden.stderr).contains(text));
    let visible = read(true);
    assert!(
        visible.status.success(),
        "{}",
        String::from_utf8_lossy(&visible.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<String>(&visible.stdout).unwrap(),
        text
    );
    assert!(!root.exists());
}

#[test]
fn portable_config_matches_shared_rc1_format_and_never_includes_account_preferences() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use std::io::Read;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("accounts");
    for (name, value) in [
        ("tui.theme", "dark"),
        ("tui.streamer", "true"),
        ("voice.input", "Private Mic"),
        ("history.days", "10"),
    ] {
        let out = cli(&root)
            .args(["config", "set", name, value])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let file = temp.path().join("theme.rchat");
    assert!(
        cli(&root)
            .args(["config", "export", "--file"])
            .arg(&file)
            .output()
            .unwrap()
            .status
            .success()
    );
    let text = fs::read_to_string(&file).unwrap();
    let packed = URL_SAFE_NO_PAD
        .decode(text.strip_prefix("rc1.").unwrap())
        .unwrap();
    let mut body = String::new();
    flate2::read::DeflateDecoder::new(packed.as_slice())
        .read_to_string(&mut body)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"v":1,"theme":"dark","streamer":true})
    );
    let other = temp.path().join("other");
    assert_eq!(
        cli(&other)
            .args(["config", "import", "--file"])
            .arg(file)
            .output()
            .unwrap()
            .status
            .code(),
        Some(Exit::Cancelled as i32)
    );
    assert!(!other.exists());
}

#[test]
fn history_default_does_not_list_administration_on_the_selected_account() {
    use rchat_cli_core::account::{LocalBook, history::Record};
    let temp = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(temp.path()).unwrap();
    let local = book.login("example.test", "ann").unwrap();
    book.remember(&local, "site").unwrap();
    let operations = rchat_client::api::OPS;
    for admin in [false, true] {
        let op = operations
            .iter()
            .find(|op| op.path.starts_with("/admin/") == admin)
            .unwrap();
        book.record_api(
            "ann@example.test",
            Record::completed(op, std::time::Duration::from_secs(1), Exit::Ok),
        )
        .unwrap();
    }
    drop(book);
    for admin in [false, true] {
        let mut cmd = cli(temp.path());
        cmd.args(["history", "--export", "json"]);
        if admin {
            cmd.arg("--admin");
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success());
        let rows = serde_json::from_slice::<Vec<Record>>(&out.stdout).unwrap();
        assert_eq!(rows.len(), if admin { 2 } else { 1 });
        assert_eq!(rows.iter().any(|record| record.admin), admin);
    }
}
