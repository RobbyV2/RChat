use rchat_cli_core::Exit;
use rchat_cli_core::output::{Fields, Output, Reveal, api_error};
use rchat_client::{Error, ReasonKind, Refusal, wire::ApiError};
use serde_json::{Value, json};

fn refusal(status: u16, reason: Value) -> Error {
    let body = json!({
        "error": "private user input\n\x1b[2J",
        "reason": reason,
        "second_factor": {
            "pending": "never expose this",
            "methods": ["totp"],
            "expires_at": 1234,
            "tries_left": 2
        }
    });
    Error::Api(Box::new(Refusal {
        api: ApiError {
            status,
            body: serde_json::from_value(body).unwrap(),
        },
        kind: Some(ReasonKind::Known(
            serde_json::from_value(reason["kind"].clone()).unwrap(),
        )),
    }))
}

#[test]
fn report_capacity_and_limits_without_echoing_server_messages_or_session_material() {
    for (kind, exit) in [
        ("rate", Exit::Busy),
        ("limit", Exit::Limit),
        ("capacity", Exit::Busy),
        ("off_site", Exit::Disabled),
        ("off_account", Exit::Disabled),
        ("sign_in", Exit::SignIn),
    ] {
        let (actual, diagnostic) = api_error(&refusal(
            403,
            json!({
                "kind": kind, "control": "upload_max_mib", "retry_after": 10,
                "detail": "private", "field": "invalid\nline"
            }),
        ));
        assert_eq!(actual, exit);
        assert!(!diagnostic.contains("private"));
        assert!(!diagnostic.contains("never expose"));
        assert!(!diagnostic.contains("invalid"));
        let decoded: Value = serde_json::from_str(&diagnostic).unwrap();
        assert_eq!(
            decoded["reason"],
            json!({"kind":kind, "control":"upload_max_mib", "retry_after":10})
        );
        assert_eq!(decoded["exit"], exit as u8);
        assert_eq!(decoded["status"], 403);
        assert_eq!(decoded["ok"], false);
    }
}

#[test]
fn all_missing_resources_give_the_same_error() {
    let missing = api_error(&refusal(404, json!({"kind":"limit"})));
    assert_eq!(missing.0, Exit::Missing);
    assert_eq!(
        missing,
        api_error(&refusal(404, json!({"kind":"off_server"})))
    );
    assert!(!missing.1.contains("reason"));
}

#[test]
fn password_status_is_public_but_secrets_and_schema_marks_are_private() {
    let body = br#"{"user":{"has_password":true,"backup_phrase":false}}"#;
    let mut fields = Fields::default();
    assert!(matches!(
        fields.render(body, Reveal::Withhold),
        Ok(Output::Public(_))
    ));
    let invalid = br#"{"user":{"has_password":"private"}}"#;
    assert!(matches!(
        fields.render(invalid, Reveal::Withhold),
        Ok(Output::Withheld)
    ));
    fields.mark("has_password");
    assert!(matches!(
        fields.render(body, Reveal::Withhold),
        Ok(Output::Withheld)
    ));
}
