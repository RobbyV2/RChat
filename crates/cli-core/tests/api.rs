use rchat_cli_core::{
    Exit,
    api::{self, Entry},
    command::{Consent, Request, Stop, Tier},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{Read, Write},
    net::TcpListener,
    process::Command,
    thread,
};

fn cli() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rchat-cli"));
    for key in [
        "RCHAT_TOKEN",
        "RCHAT_TOKEN_FILE",
        "RCHAT_CLI_INSTANCE",
        "RCHAT_ACCOUNT",
        "RCHAT_DATA_DIR",
        "RCHAT_CLI_OUTPUT",
        "RCHAT_CLI_TUI_MOUSE",
    ] {
        c.env_remove(key);
    }
    c
}
fn find(id: &str) -> Entry {
    api::entry(false, id).unwrap()
}
fn parse(op: &Entry, words: &[&str]) -> clap::ArgMatches {
    op.command()
        .unwrap()
        .try_get_matches_from(std::iter::once(op.op.id).chain(words.iter().copied()))
        .unwrap()
}

#[test]
fn every_generated_endpoint_has_one_offline_command_or_a_skip_reason() {
    let mut ids = BTreeSet::new();
    for admin in [false, true] {
        for op in api::entries(admin) {
            assert!(ids.insert(op.op.id));
            assert_eq!(admin, op.op.path.starts_with("/admin/"));
            assert!(!op.summary.contains(['\r', '\n', '\t']));
            assert!(
                op.guard().is_ok(),
                "{} needs a reviewed confirmation policy in assets/cli/danger_ops.json",
                op.op.id
            );
            if op.skipped().is_some() {
                continue;
            }
            op.command().unwrap().debug_assert();
            assert!(!op.name().contains('_'));
        }
    }
    assert_eq!(ids.len(), rchat_client::api::OPS.len());
    assert!(api::entry(false, "admin-overview").is_none());
    assert_eq!(
        api::entry(true, "admin-overview").unwrap().op.path,
        "/admin/overview"
    );
    assert!(api::entry(false, "get-server/../me").is_none());
}

#[test]
fn offline_catalog_lists_each_operation_once_and_keeps_admin_routes_separate() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("no-accounts");
    for admin in [false, true] {
        let mut command = cli();
        command.args(["catalog", "--json"]);
        if admin {
            command.arg("--admin");
        }
        let output = command
            .env("RCHAT_DATA_DIR", &data)
            .env("RCHAT_TOKEN_FILE", tmp.path().join("missing"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
        let by_id = rows
            .iter()
            .map(|row| (row["id"].as_str().unwrap(), row))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(by_id.len(), rows.len());
        assert_eq!(rows.len(), api::entries(admin).count());
        let mut aliases = BTreeSet::new();
        for entry in api::entries(admin) {
            let item = by_id[entry.op.id];
            assert_eq!(item["path"], entry.op.path);
            assert_eq!(item["method"], entry.op.method.as_str());
            assert_eq!(item["summary"], entry.summary);
            assert_eq!(item["description"], entry.description());
            assert_eq!(item["tag"], entry.tag);
            assert_eq!(item["skipped"], json!(entry.skipped()));
            let group = item["group"].as_str().unwrap();
            let names = item["aliases"].as_array().unwrap();
            assert_eq!(group == "admin", admin);
            if entry.skipped().is_some() {
                assert!(item["command"].is_null() && names.is_empty());
                continue;
            }
            let prefix = if admin { "admin" } else { "api" };
            assert_eq!(item["command"], format!("{prefix} {}", entry.name()));
            assert_eq!(names.is_empty(), admin);
            for name in names {
                assert!(aliases.insert(name.as_str().unwrap()));
            }
            if !admin {
                assert!(
                    names
                        .iter()
                        .any(|name| name.as_str().unwrap().starts_with(&format!("{group} ")))
                );
            }
        }
    }
    assert!(!data.exists());
}

#[test]
fn protocol_operations_explain_why_a_generated_http_command_cannot_run() {
    for id in [
        "handler",
        "group_handler",
        "relay_socket",
        "pipe",
        "relay_stream",
        "sfu_socket",
    ] {
        assert!(find(id).skipped().unwrap().contains("HTTP 101"), "{id}");
    }
    for id in ["callback", "start", "pow_pass"] {
        assert!(
            find(id).skipped().unwrap().contains("Browser redirect"),
            "{id}"
        );
    }
    assert!(
        find("backchannel_logout")
            .skipped()
            .unwrap()
            .contains("provider")
    );
    let output = cli()
        .args(["api", "group-handler", "demo"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(Exit::Disabled as i32));
    assert!(String::from_utf8_lossy(&output.stderr).contains("WebSocket"));
}

#[test]
fn commands_are_typed_and_path_and_body_names_do_not_shadow_each_other() {
    let entry = find("channel-messages");
    let args = parse(&entry, &["5", "--before", "200", "--limit", "20"]);
    let request = entry.arguments(&args, std::io::empty()).unwrap();
    assert_eq!(request.path["id"], "5");
    assert_eq!(request.query, json!({"before":200,"limit":20}));
    for raw in ["not-a-number", "12/../5", "%2e%2e"] {
        assert!(
            entry
                .arguments(&parse(&entry, &[raw]), std::io::empty())
                .is_err()
        );
    }
    let entry = find("create-channel");
    let request = entry
        .arguments(
            &parse(&entry, &["garden", "--name", "lobby"]),
            std::io::empty(),
        )
        .unwrap();
    assert_eq!(request.path["name"], "garden");
    assert_eq!(request.body.unwrap()["name"], "lobby");
    let entry = find("send-dm-message");
    assert!(
        entry
            .arguments(&parse(&entry, &["1"]), std::io::empty())
            .is_err()
    );
    let guard = entry.guard().unwrap();
    assert_eq!(
        guard.authorize(&Request::default()).err(),
        Some(Stop::UnknownEncryption)
    );
    let entry = find("bulk-delete");
    let request = entry
        .arguments(
            &parse(&entry, &["--body", r#"{"scope":"c5","ids":[1,2,3]}"#]),
            std::io::empty(),
        )
        .unwrap();
    assert_eq!(request.target.as_deref(), Some("3"));
    assert_eq!(
        entry.guard().unwrap().tier(),
        &Tier::Irreversible("delete".into())
    );
}

#[test]
fn private_fields_require_a_protected_source_even_inside_json() {
    let login = find("login");
    let args = parse(
        &login,
        &["--body", r#"{"username":"alex","password":"SECRET"}"#],
    );
    assert!(login.arguments(&args, std::io::empty()).is_err());
    assert!(
        login
            .command()
            .unwrap()
            .try_get_matches_from(["login", "--password", "SECRET"])
            .is_err()
    );
    let args = parse(&login, &["--username", "alex", "--password-stdin"]);
    let body = login
        .arguments(&args, &b"SECRET\n"[..])
        .unwrap()
        .body
        .unwrap();
    assert_eq!(body["password"], "SECRET");
    let args = parse(&login, &["--body", "-"]);
    let body = login
        .arguments(&args, &br#"{"username":"alex","password":"SECRET"}"#[..])
        .unwrap()
        .body
        .unwrap();
    assert_eq!(body["password"], "SECRET");
    let hook = find("webhook-info");
    assert!(
        hook.command()
            .unwrap()
            .try_get_matches_from(["webhook-info", "1", "SECRET"])
            .is_err()
    );
    let args = parse(&hook, &["1", "--token-stdin"]);
    assert_eq!(
        hook.arguments(&args, &b"SECRET"[..]).unwrap().path["token"],
        "SECRET"
    );
}

#[test]
fn offline_help_and_failed_requests_do_not_create_an_account_or_print_a_credential() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("data");
    for (args, expected) in [
        (vec!["--version"], env!("CARGO_PKG_VERSION")),
        (vec!["api", "--tag", "Letters"], "letters-create"),
        (vec!["api", "channel-messages", "--help"], "--limit"),
        (vec!["admin", "admin-overview", "--help"], "/admin/overview"),
    ] {
        let output = cli()
            .args(args)
            .env("RCHAT_DATA_DIR", &root)
            .env("RCHAT_TOKEN", "SECRET")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains(expected));
        assert!(!String::from_utf8_lossy(&output.stdout).contains("SECRET"));
    }
    assert!(!root.exists());
    for (args, exit) in [
        (vec!["api", "login", "--password", "SECRET"], Exit::Usage),
        (
            vec!["api", "login", "--body", "-", "--show-secret"],
            Exit::SignIn,
        ),
        (vec!["api", "delete-message", "4", "--yes"], Exit::Usage),
        (
            vec!["api", "delete-message", "4", "--confirm-delete=9"],
            Exit::Cancelled,
        ),
        (vec!["api", "me"], Exit::SignIn),
        (
            vec!["--guest", "api", "send-dm-message", "5", "--content", "no"],
            Exit::Refused,
        ),
    ] {
        let output = cli()
            .args(&args)
            .env("RCHAT_DATA_DIR", &root)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(exit as i32),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!String::from_utf8_lossy(&output.stderr).contains("SECRET"));
    }
    assert!(!root.exists());
}

fn respond(
    status: &'static str,
    body: &'static str,
    args: &[&str],
) -> (std::process::Output, String) {
    respond_command(status, body, &[&["api"][..], args].concat())
}

fn respond_command(
    status: &'static str,
    body: &'static str,
    args: &[&str],
) -> (std::process::Output, String) {
    let (output, mut sent) = respond_sequence(&[(status, body)], args);
    (output, sent.pop().unwrap_or_default())
}

fn respond_sequence(
    responses: &[(&'static str, &'static str)],
    args: &[&str],
) -> (std::process::Output, Vec<String>) {
    let responses = responses.to_vec();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let join = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let mut requests = Vec::new();
        for (status, body) in responses {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            let mut socket = loop {
                if let Ok((socket, _)) = listener.accept() {
                    break socket;
                }
                if std::time::Instant::now() > deadline {
                    return requests;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            };
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            let mut raw = vec![0u8; 8192];
            let n = socket.read(&mut raw).unwrap();
            write!(socket,"HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
            requests.push(String::from_utf8(raw[..n].to_vec()).unwrap());
        }
        requests
    });
    let out = cli()
        .args(["--instance", &origin])
        .args(args.iter().map(|s| s.replace("{origin}", &origin)))
        .output()
        .unwrap();
    (out, join.join().unwrap())
}

#[test]
fn public_operation_reaches_the_generated_route_and_returns_safe_json() {
    let (out, sent) = respond(
        "200 OK",
        r#"{"title":"hi\u001b]","ok":true}"#,
        &["channel-messages", "2", "--limit", "7"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        sent.starts_with("GET /api/v1/channels/2/messages?limit=7 HTTP/1.1"),
        "{sent}"
    );
    assert!(!sent.to_ascii_lowercase().contains("authorization:"));
    assert!(!out.stdout.contains(&27));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["title"],
        "hi\x1b]"
    );
    let (out, _) = respond(
        "403 Forbidden",
        r#"{"error":"SECRET","reason":{"kind":"limit","control":"files"}}"#,
        &["health"],
    );
    assert_eq!(out.status.code(), Some(Exit::Limit as i32));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap()["reason"]["control"],
        "files"
    );
}

#[test]
fn verbose_output_uses_only_the_path_template() {
    let (out, _) = respond(
        "200 OK",
        r#"{"title":"private result"}"#,
        &["channel-messages", "72391", "--limit", "7", "--verbose"],
    );
    assert!(out.status.success());
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(text.starts_with("GET /channels/{"), "{text}");
    assert!(text.contains("ok") && text.contains(" ms"));
    for submitted in ["72391", "limit=", "private result", "authorization"] {
        assert!(!text.contains(submitted));
    }
}

#[test]
fn binary_downloads_are_exclusive_files_and_cannot_reach_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("download.png");
    let op = find("get-avatar");
    assert!(op.binary());
    assert!(
        op.command()
            .unwrap()
            .try_get_matches_from(["get-avatar", "af20b2bf244e25d074918ffd13a02780", "64"])
            .is_err()
    );
    let raw = "\x1b]52;never display\x07";
    let sink = rchat_cli_core::output::Sink::new(false, Some(&path)).unwrap();
    sink.write_bytes(raw.as_bytes()).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), raw.as_bytes());
    assert!(rchat_cli_core::output::Sink::new(false, Some(&path)).is_err());
    assert_eq!(
        rchat_cli_core::output::Sink::new(false, None)
            .unwrap()
            .write_bytes(raw.as_bytes()),
        Err(Exit::Usage)
    );
}

#[test]
fn user_and_instance_admin_confirmation_names_the_account_being_changed() {
    let op = api::entry(true, "admin-ban-user").unwrap();
    let request = op
        .arguments(
            &parse(&op, &["--username", "alex", "--confirm-ban=alex"]),
            std::io::empty(),
        )
        .unwrap();
    assert_eq!(request.target.as_deref(), Some("alex"));
    assert_eq!(
        op.guard().unwrap().tier(),
        &Tier::Irreversible("ban".into())
    );
    let op = find("create-token");
    assert!(op.guard().unwrap().shown_once());
    assert_eq!(
        op.guard().unwrap().authorize(&Request::default()).err(),
        Some(Stop::Once)
    );
}

#[test]
fn incoming_content_reaches_a_private_file_without_json_wrapping() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("result.bin");
    let name = path.to_str().unwrap();
    let (out, sent) = respond(
        "200 OK",
        "plain bytes",
        &[
            "get-avatar",
            "af20b2bf244e25d074918ffd13a02780",
            "64",
            "--out",
            name,
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(sent.starts_with("GET /api/v1/"));
    assert!(out.stdout.is_empty());
    assert_eq!(std::fs::read(path).unwrap(), b"plain bytes");
}

#[test]
fn streamed_media_and_preview_aliases_require_private_file_output() {
    for id in ["download_media", "preview_image", "link_preview_image"] {
        let entry = find(id);
        assert!(entry.binary(), "{id}");
        assert!(
            entry
                .command()
                .unwrap()
                .get_arguments()
                .any(|arg| arg.get_id() == "out" && arg.is_required_set())
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("media");
    // Even a file containing valid JSON must be written byte for byte.
    let bytes = "{ \"file\": true }\n";
    let id = "af20b2bf244e25d074918ffd13a02780";
    let (out, sent) = respond_command(
        "200 OK",
        bytes,
        &["media", "download", id, "--out", dest.to_str().unwrap()],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(sent.starts_with(&format!("GET /api/v1/media/{id} ")));
    assert!(out.stdout.is_empty());
    assert_eq!(std::fs::read(dest).unwrap(), bytes.as_bytes());
}

#[test]
fn offline_help_topics_and_operations_respect_global_options() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("no profile");
    let help = |prefix: &[&str], path: &[&str]| {
        cli()
            .current_dir(tmp.path())
            .env("RCHAT_DATA_DIR", &data)
            .env("RCHAT_TOKEN_FILE", tmp.path().join("missing"))
            .args(prefix)
            .arg("help")
            .args(path)
            .output()
            .unwrap()
    };
    for (topic, expected) in [
        ("accounts", "account use"),
        ("places", "dm:5"),
        ("backups", "device restore"),
        ("output", "ndjson"),
        ("secrets", "stdin"),
        ("plugins", "plugin inspect FILE"),
        ("daemon", "daemon accounts"),
        ("exit-codes", "11 Disabled"),
    ] {
        let plain = help(&[], &[topic]);
        let explicit = help(&["--data-dir", data.to_str().unwrap()], &[topic]);
        assert!(
            plain.status.success() && explicit.status.success(),
            "{topic}"
        );
        assert!(
            String::from_utf8_lossy(&plain.stdout).contains(expected),
            "{topic}"
        );
        assert_eq!(plain.stdout, explicit.stdout, "{topic}");
    }
    for (path, expected) in [
        (["api", "channel-messages"], "--around"),
        (["message", "delete"], "--confirm-delete"),
        (["admin", "admin-overview"], "GET /admin/"),
        (["account", "login"], "--no-device"),
    ] {
        let out = help(&["--data-dir=help", "-o", "plain", "--guest"], &path);
        assert!(out.status.success(), "{path:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(expected),
            "{path:?}"
        );
    }
    for out in [
        help(&["--output", "invalid"], &["places"]),
        help(&[], &["places", "extra"]),
    ] {
        assert_eq!(out.status.code(), Some(Exit::Usage as i32));
        assert!(out.stdout.is_empty());
    }
    assert!(!data.exists());
    assert!(!tmp.path().join("help").exists());
}

#[test]
fn read_state_requires_a_saved_session_in_catalog_help_and_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("no profile");
    let token = format!("rcp_{}", "A".repeat(43));
    let run = |args: &[&str]| {
        cli()
            .current_dir(tmp.path())
            .args(args)
            .env("RCHAT_DATA_DIR", &data)
            .env("RCHAT_TOKEN", &token)
            .output()
            .unwrap()
    };
    let catalog = run(&["catalog", "message", "--json"]);
    let items: Vec<Value> = serde_json::from_slice(&catalog.stdout).unwrap();
    for (id, args) in [
        ("unreads", vec!["unread"]),
        ("unread_count", vec!["api", "unread-count", "c2"]),
        (
            "mark_read",
            vec![
                "message",
                "mark-read",
                "--scope",
                "c2",
                "--last-read",
                "4",
                "--yes",
            ],
        ),
        (
            "mark_unread",
            vec!["api", "mark-unread", "--from", "4", "--yes"],
        ),
        (
            "mark_read_batch",
            vec!["api", "mark-read-batch", "--scopes", "c2", "--yes"],
        ),
    ] {
        let entry = find(id);
        assert!(
            entry.accepts_bearer() && !entry.accepts_personal_token(),
            "{id}"
        );
        let item = items.iter().find(|item| item["id"] == id).unwrap();
        assert!(item["skipped"].is_null());
        assert_eq!(item["session_requirement"], api::READ_STATE_HELP);
        let help = run(&["help", "api", &entry.name()]);
        assert!(help.status.success(), "{id}");
        assert!(
            String::from_utf8_lossy(&help.stdout).contains("saved account"),
            "{id}"
        );
        // Rejection precedes instance selection and network discovery.
        let out = run(&args);
        assert_eq!(out.status.code(), Some(Exit::Disabled as i32), "{id}");
        assert!(out.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("saved account"),
            "{id}"
        );
        assert!(!String::from_utf8_lossy(&out.stderr).contains(&token));
    }
    for args in [
        &["unread", "--help"][..],
        &["message", "mark-read", "--help"],
        &["catalog", "api mark-unread"],
    ] {
        let out = run(args);
        assert!(out.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("Personal tokens"),
            "{args:?}"
        );
    }
    for id in [
        "channel_messages",
        "dm_messages",
        "thread_messages",
        "send_channel_message",
    ] {
        assert!(find(id).accepts_personal_token(), "{id}");
    }
    assert!(!data.exists());
}

#[test]
fn offline_command_docs_and_aliases_are_derived_from_the_builtin_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("no-sessions");
    for (args, expected) in [
        (vec!["help", "places"], "dm:5"),
        (vec!["version", "--verbose"], "WebAssembly: on"),
        (vec!["version", "--verbose"], "Bundled API SHA-256:"),
        (vec!["help", "secrets"], "stdin"),
        (vec!["help", "plugins"], "inspect"),
        (vec!["help", "api", "channel-messages"], "--around"),
        (vec!["help", "message", "delete"], "--confirm-delete"),
        (vec!["help", "admin", "admin-overview"], "GET /admin/"),
        (vec!["download", "channel", "--help"], "--wait"),
        (vec!["downloads", "--help"], "offline conversations"),
        (vec!["server"], "server join"),
        (vec!["message", "delete", "--help"], "--confirm-delete"),
        (vec!["e2ee", "status", "--help"], "/e2ee/me"),
        (vec!["completion", "fish"], "channel-messages"),
        (vec!["completion", "fish"], "confirm-delete"),
        (vec!["man"], "EXIT STATUS"),
    ] {
        let out = cli()
            .args(&args)
            .env("RCHAT_DATA_DIR", &data)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(expected),
            "{args:?}"
        );
    }
    let pages = tmp.path().join("man");
    let write_pages = || cli().args(["man", "--out"]).arg(&pages).output().unwrap();
    let out = write_pages();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for file in [
        "rchat-cli.1",
        "rchat-cli-api.1",
        "rchat-cli-account.1",
        "rchat-cli-message.1",
    ] {
        assert!(pages.join(file).is_file(), "{file}");
    }
    assert_eq!(write_pages().status.code(), Some(Exit::Conflict as i32));
    assert!(!data.exists());
}

#[test]
fn aliases_do_not_skip_confirmation_or_use_an_unselected_account() {
    for (args, exit) in [
        (vec!["message", "delete", "4", "--yes"], Exit::Usage),
        (
            vec!["message", "delete", "4", "--confirm-delete=5"],
            Exit::Cancelled,
        ),
        (
            vec!["account", "register", "fred", "--with-code", "SECRET"],
            Exit::Usage,
        ),
        (
            vec!["account", "login", "fred", "--words", "SECRET"],
            Exit::Usage,
        ),
        (vec!["--guest", "send", "dm:42", "SECRET"], Exit::Refused),
        (
            vec!["--guest", "message", "edit", "3", "--content", "SECRET"],
            Exit::Refused,
        ),
        (vec!["--guest", "read", "bad:42"], Exit::Usage),
        (vec!["--guest", "read", "dm:42"], Exit::Refused),
        (vec!["chat", "dm:42"], Exit::SignIn),
    ] {
        let out = cli().args(&args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(exit as i32),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
    }
}

#[test]
fn public_formats_run_only_after_disclosure_checks() {
    let body = r#"{"name":"team","channels":[{"id":5,"name":"welcome"},{"id":6,"name":"garden"}]}"#;
    for (format, result) in [
        ("plain", "5\twelcome\n6\tgarden\n"),
        ("table", "id  name\n5   welcome\n6   garden\n"),
        (
            "ndjson",
            "{\"id\":5,\"name\":\"welcome\"}\n{\"id\":6,\"name\":\"garden\"}\n",
        ),
    ] {
        let (out, _) = respond_command(
            "200 OK",
            body,
            &["--guest", "-o", format, "channels", "team"],
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8(out.stdout).unwrap(), result);
    }
    let (out, _) = respond(
        "200 OK",
        r#"{"password":"private","echo":"private"}"#,
        &["health", "-o", "table"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"value":null,"withheld":true})
    );
}

#[test]
fn cli_configuration_is_local_and_environment_overrides_are_transient() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let config = || {
        let mut cmd = cli();
        cmd.env("RCHAT_DATA_DIR", &root).arg("config");
        cmd
    };
    assert!(config().arg("list").output().unwrap().status.success());
    assert!(!root.exists());
    assert!(
        config()
            .args(["set", "tui.mouse", "false"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        config()
            .env("RCHAT_CLI_TUI_MOUSE", "true")
            .args(["get", "tui.mouse"])
            .output()
            .unwrap()
            .stdout,
        b"true\n"
    );
    assert_eq!(
        config().args(["get", "tui.mouse"]).output().unwrap().stdout,
        b"false\n"
    );
    assert_eq!(
        config()
            .args(["set", "sso.port", "100"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(Exit::Usage as i32)
    );
    assert!(!root.join("seal.json").exists());
    assert!(!root.join("book.json").exists());
}

#[test]
fn guest_views_send_the_correct_query_and_project_only_the_requested_values() {
    let body =
        r#"{"name":"team","channels":[{"id":5,"name":"welcome"}],"roles":[],"other":"unrelated"}"#;
    let (out, sent) = respond_command("200 OK", body, &["--guest", "channels", "team"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(sent.starts_with("GET /api/v1/servers/team HTTP/1.1"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!([{"id":5,"name":"welcome"}])
    );
    let (out, sent) = respond_command(
        "200 OK",
        "[]",
        &[
            "--guest",
            "read",
            "channel:5",
            "--after",
            "7",
            "--limit",
            "2",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(sent.starts_with("GET /api/v1/channels/5/messages?after=7&limit=2 HTTP/1.1"));
    assert!(!sent.to_ascii_lowercase().contains("authorization:"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!([])
    );
}

#[cfg(feature = "serve")]
#[test]
fn serve_uses_the_host_parser_without_opening_client_storage() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("unused-client-data");
    let out = cli()
        .args(["serve", "version", "--json"])
        .env("RCHAT_DATA_DIR", &data)
        .env("RCHAT_TOKEN", "SECRET")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let version: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(version["schema"].is_number());
    assert!(version["version"].is_string());
    assert!(!data.exists());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("SECRET"));
    let mixed = cli()
        .args(["--guest", "serve", "version"])
        .output()
        .unwrap();
    assert_eq!(mixed.status.code(), Some(Exit::Usage as i32));
}

#[test]
fn account_proofs_cannot_be_passed_on_the_command_line() {
    for args in [
        vec!["account", "recover", "alice", "--phrase", "PRIVATE"],
        vec!["account", "login", "alice", "--sso", "work", "--words"],
        vec!["account", "login", "alice", "--sso-port", "8765"],
        vec![
            "account",
            "login",
            "alice",
            "--sso",
            "work",
            "--sso-port",
            "443",
        ],
        vec!["api", "exchange", "--verifier", "PRIVATE"],
        vec!["api", "finish", "--pending", "PRIVATE"],
    ] {
        let out = cli().args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(Exit::Usage as i32), "{args:?}");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("PRIVATE"));
    }
}

#[test]
fn temporary_site_admin_password_requires_a_destination_before_a_request() {
    let out = cli()
        .args([
            "admin",
            "admin-site-action",
            "alex",
            "--action",
            "temp_password",
            "--reauth",
            r#"{"fresh_session":true}"#,
            "--confirm-admin=temp_password/alex",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(Exit::Usage as i32));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--show-secret"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn sharing_changes_name_the_server_and_its_partner() {
    for (op, args, verb) in [
        (
            "add_partner",
            vec![
                "club",
                "--host",
                "b.test",
                "--reauth",
                r#"{"fresh_session":true}"#,
            ],
            "share",
        ),
        (
            "remove_partner",
            vec!["club", "b.test", "--reauth", r#"{"fresh_session":true}"#],
            "remove",
        ),
    ] {
        let entry = find(op);
        assert_eq!(
            entry.guard().unwrap().tier(),
            &Tier::Irreversible(verb.into())
        );
        let request = entry
            .arguments(&parse(&entry, &args), std::io::empty())
            .unwrap();
        assert_eq!(request.target.as_deref(), Some("club/b.test"));
    }
}

#[test]
fn read_and_pins_honor_the_selected_row_format() {
    const MESSAGES: &str = r#"[
        {"id":1,"channel_id":5,"author":{"username":"dawn","display_name":"Dawn","avatar_kind":"identicon"},"content":"one","created_at":1,"reply_count":0,"embeds":[],"kind":"user"},
        {"id":2,"channel_id":5,"author":{"username":"dawn","display_name":"Dawn","avatar_kind":"identicon"},"content":"two","created_at":2,"reply_count":0,"embeds":[],"kind":"user"}
    ]"#;
    for action in ["read", "pins"] {
        let (output, _) = respond_command(
            "200 OK",
            MESSAGES,
            &["--guest", action, "5", "-o", "ndjson"],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows = std::str::from_utf8(&output.stdout)
            .unwrap()
            .lines()
            .map(|row| serde_json::from_str::<Value>(row).unwrap()["content"].clone())
            .collect::<Vec<_>>();
        assert_eq!(rows, [json!("one"), json!("two")]);
    }
}

#[test]
fn invalid_places_and_unsaved_accounts_provide_nonsecret_guidance() {
    let tmp = tempfile::tempdir().unwrap();
    for (args, exit, guidance) in [
        (vec!["read", "PRIVATE"], Exit::Usage, "help places"),
        (
            vec!["account", "use", "PRIVATE"],
            Exit::Missing,
            "account list",
        ),
        (
            vec!["--guest", "read", "https://chat.example/dm/7"],
            Exit::Usage,
            "--instance",
        ),
        (
            vec![
                "--guest",
                "--instance",
                "chat.example",
                "read",
                "https://other.example/s/garden/7",
            ],
            Exit::Usage,
            "different instance",
        ),
        (
            vec!["--guest", "read", "5", "--follow"],
            Exit::Refused,
            "signed-in account",
        ),
    ] {
        let output = cli()
            .args(&args)
            .env("RCHAT_DATA_DIR", tmp.path())
            .output()
            .unwrap();
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(exit as i32),
            "{args:?}: {diagnostic}"
        );
        assert!(!diagnostic.contains("PRIVATE"));
        assert!(diagnostic.contains(guidance), "{args:?}: {diagnostic}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn a_readable_share_link_opens_history_at_the_linked_message() {
    let (output, sent) = respond_sequence(
        &[
            ("200 OK", r#"{"server":"garden","channel_id":5}"#),
            ("200 OK", "[]"),
        ],
        &["--guest", "read", "{origin}/s/garden/5/42/"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(sent.len(), 2);
    assert!(sent[0].starts_with("GET /api/v1/messages/42/location?preview=false HTTP/1.1"));
    assert!(sent[1].starts_with("GET /api/v1/channels/5/messages?around=42 HTTP/1.1"));
    assert!(
        sent.iter()
            .all(|request| !request.to_ascii_lowercase().contains("authorization:"))
    );
}

#[test]
fn global_options_can_follow_an_api_operation_without_overriding_a_selection() {
    let (output, sent) = respond("200 OK", "[]", &["channel-messages", "7", "--guest"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(sent.starts_with("GET /api/v1/channels/7/messages "));
    for option in ["--instance", "--account", "--data-dir"] {
        let out = cli()
            .args([option, "this", "api", "me", option, "other"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(Exit::Usage as i32));
        assert!(String::from_utf8_lossy(&out.stderr).contains(option));
    }
}

#[test]
fn destructive_changes_confirm_the_specific_path_target() {
    for (name, args, verb, target) in [
        (
            "app_delete_reply",
            vec!["7", "abc", "4", "--field-version", "3"],
            "delete",
            "4",
        ),
        (
            "clear_dm_apps",
            vec!["5", "--field-confirm", "true"],
            "clear",
            "5",
        ),
        (
            "doc_restore",
            vec!["7", "abc", "notes", "2", "--field-version", "5"],
            "restore",
            "2",
        ),
        (
            "remove_workspace",
            vec!["7", "--revision", "5"],
            "remove",
            "7",
        ),
        ("profile_posts_delete_post", vec!["42"], "delete", "42"),
        ("delete_placement_group", vec!["garden"], "delete", "garden"),
    ] {
        let op = api::entry(name == "delete_placement_group", name).unwrap();
        assert!(op.skipped().is_none(), "{name}");
        let guard = op.guard().unwrap();
        assert_eq!(guard.tier(), &Tier::Irreversible(verb.into()));
        let command = op.command().unwrap();
        assert!(
            command
                .try_get_matches_from(
                    std::iter::once(name)
                        .chain(args.iter().copied())
                        .chain(["--yes"])
                )
                .is_err()
        );
        let flag = format!("--confirm-{verb}={target}");
        let mut args = args;
        args.push(&flag);
        let matches = parse(&op, &args);
        let input = op.arguments(&matches, std::io::empty()).unwrap();
        assert_eq!(input.target.as_deref(), Some(target), "{name}");
        if name == "delete_placement_group" {
            assert_eq!(input.path["key"], "garden");
            assert!(!input.path.contains_key("group"));
        }
        let request = |value| Request {
            target: input.target.as_deref(),
            consent: Consent::Flag { verb, value },
            ..Request::default()
        };
        assert_eq!(
            guard.authorize(&request("other")).err(),
            Some(Stop::Declined)
        );
        assert!(
            guard
                .authorize(&request(matches.get_one::<String>("confirm").unwrap()))
                .is_ok()
        );
    }
}

#[test]
fn access_and_device_changes_prompt_and_reversible_remote_actions_match_hosted_ones() {
    for name in ["app_grant", "app_revoke", "remove_device_media"] {
        let op = find(name);
        assert!(op.skipped().is_none());
        let guard = op.guard().unwrap();
        assert_eq!(guard.tier(), &Tier::Ordinary);
        assert_eq!(
            guard.authorize(&Request::default()).err(),
            Some(Stop::Declined)
        );
        assert!(
            guard
                .authorize(&Request {
                    consent: Consent::Yes,
                    ..Request::default()
                })
                .is_ok()
        );
    }
    for (remote, local) in [
        ("remote_close_poll", "close_poll"),
        ("remote_reopen_poll", "reopen_poll"),
        ("remote_retract_vote", "retract_vote"),
        ("remote_unpin", "unpin_message"),
    ] {
        assert_eq!(
            find(remote).guard().unwrap().tier(),
            find(local).guard().unwrap().tier()
        );
    }
    assert_eq!(
        find("forum_clear_answer").guard().unwrap().tier(),
        &Tier::None
    );
}
