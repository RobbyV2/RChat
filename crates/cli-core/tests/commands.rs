use rchat_cli_core::command::{Consent, Encryption, Marks, Operation, Request, Stop, Tier};
use rchat_cli_core::output::{Fields, Output, Reveal};
use rchat_cli_core::{Exit, exit_for};
use serde_json::{Value, json};

fn operation(id: &str) -> Operation {
    Operation::derive(id, Marks::default(), Fields::default()).unwrap()
}

fn no_send(_: &str) -> Result<Vec<u8>, Exit> {
    panic!("sent a refused command");
}

#[test]
fn irreversible_floor_survives_weaker_marks_and_wrong_confirmations() {
    let op = Operation::derive(
        "bulk-delete",
        Marks {
            tier: Tier::Ordinary,
            ..Marks::default()
        },
        Fields::default(),
    )
    .unwrap();
    for consent in [
        Consent::Yes,
        Consent::Flag {
            verb: "delete",
            value: "2",
        },
        Consent::Flag {
            verb: "reset",
            value: "3",
        },
        Consent::Typed("3"),
    ] {
        let req = Request {
            consent,
            target: Some("3"),
            ..Request::default()
        };
        assert_eq!(op.invoke(req, no_send).unwrap_err().exit(), Exit::Cancelled);
    }
    let req = Request {
        consent: Consent::Flag {
            verb: "delete",
            value: "3",
        },
        target: Some("3"),
        ..Request::default()
    };
    assert_eq!(
        op.invoke(req, |id| {
            assert_eq!(id, "bulk_delete");
            Ok(b"true".to_vec())
        })
        .unwrap()
        .public_json(),
        Some("true")
    );
    let req = Request {
        terminal: true,
        target: Some("\u{202e}lobby"),
        id_form: Some("server:4"),
        ..Request::default()
    };
    assert_eq!(
        operation("delete_server").invoke(req, no_send).unwrap_err(),
        Stop::TypeTarget {
            verb: "delete".into(),
            shown: "server:4".into()
        }
    );
    assert!(Operation::derive("purge_new", Marks::default(), Fields::default()).is_err());
}

#[test]
fn once_guard_runs_before_dispatch_and_the_answer_has_no_debug_value() {
    let op = operation("reset_token");
    assert_eq!(
        op.invoke(Request::default(), no_send).unwrap_err(),
        Stop::Once
    );
    let req = Request {
        consent: Consent::Flag {
            verb: "reset",
            value: "1",
        },
        target: Some("1"),
        reveal: Reveal::choose(true, false, true),
        terminal: true,
        ..Request::default()
    };
    let answer = op
        .invoke(req, |_| Ok(br#"{"token":"very private"}"#.to_vec()))
        .unwrap();
    assert!(answer.public_json().is_none());
    assert!(!format!("{answer:?}").contains("very private"));
    assert!(matches!(answer, Output::AlternateScreen(_)));
    let req = Request {
        reveal: Reveal::Pipe,
        ..Request::default()
    };
    assert_eq!(
        operation("login").invoke(req, no_send).unwrap_err(),
        Stop::Terminal
    );
    assert!(Operation::once_command("serve code create").unwrap());
}

#[test]
fn one_guard_for_argv_json_and_output_including_arrays() {
    let mut fields = Fields::default();
    fields.mark("opaque");
    for answer in [
        json!({"list": [{"X-Guest-Grant": "value"}]}),
        json!({"copy": {"nested": {"opaque": "value"}}}),
        json!({"credentials": [{"credential": "value"}]}),
        json!({"recoveryCodes": ["value"]}),
        json!({"current": {"words": ["value"]}}),
    ] {
        let raw = answer.to_string();
        assert!(!fields.allow_argument("body", &raw));
        let result = fields.render(raw.as_bytes(), Reveal::Withhold).unwrap();
        assert_eq!(
            result.public_json(),
            Some(r#"{"value":null,"withheld":true}"#)
        );
    }
    let answer = json!({"a": "\u{9d}\u{2028}\n\u{2068}\u{e0021}"});
    let out = fields
        .render(answer.to_string().as_bytes(), Reveal::Withhold)
        .unwrap();
    let line = out.public_json().unwrap();
    assert!(line.is_ascii());
    assert_eq!(serde_json::from_str::<Value>(line).unwrap(), answer);
}

#[test]
fn no_plaintext_when_protection_is_unknown_or_enabled() {
    let op = operation("send_dm_message");
    for place in [
        Encryption::Encrypted,
        Encryption::resolve(None, Some(true)),
        Encryption::Unknown,
    ] {
        let req = Request {
            place,
            consent: Consent::Yes,
            ..Request::default()
        };
        assert_eq!(op.invoke(req, no_send).unwrap_err().exit(), Exit::Refused);
    }
    let req = Request {
        place: Encryption::resolve(None, Some(false)),
        ..Request::default()
    };
    assert!(op.invoke(req, |_| Ok(b"{}".to_vec())).is_ok());
    assert_eq!(exit_for(403, Some("limit")), Exit::Limit);
    assert_eq!(exit_for(404, Some("limit")), Exit::Missing);
    assert_eq!(exit_for(403, Some("off_server")), Exit::Disabled);
    assert_eq!(exit_for(429, Some("rate")), Exit::Busy);
}

#[test]
fn site_administration_binds_the_action_and_protects_temporary_passwords() {
    let action = |kind| operation("admin_site_action").site_action(kind, "alice");
    assert!(action("unknown").is_err());
    let (reset, target) = action("temp_password").unwrap();
    assert!(reset.shown_once());
    assert_eq!(
        reset.invoke(Request::default(), no_send).unwrap_err(),
        Stop::Once
    );
    assert_eq!(target, "temp_password/alice");
    let (ban, target) = action("ban").unwrap();
    assert!(!ban.shown_once());
    let request = |value| Request {
        target: Some(&target),
        consent: Consent::Flag {
            verb: "admin",
            value,
        },
        ..Request::default()
    };
    assert_eq!(
        ban.invoke(request("delete/alice"), no_send).unwrap_err(),
        Stop::Declined
    );
    assert!(
        ban.invoke(request("ban/alice"), |_| Ok(b"{}".to_vec()))
            .is_ok()
    );
}
