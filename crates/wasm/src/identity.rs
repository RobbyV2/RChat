use rchat_identity::{
    protections::REQUIREMENTS,
    scopes::{self, ApplicationScopes, Ask, Grant, Level, ServerFact},
    signin::second_factor_methods,
};
use serde_json::{from_str, json, to_string};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn identity_catalog() -> String {
    let requirements: Vec<_> = REQUIREMENTS
        .iter()
        .filter(|r| r.built)
        .map(|r| {
            json!({
                "key": r.key.name(), "label": r.label, "step": r.step
            })
        })
        .collect();
    json!({
        "scopes": scopes::SCOPES,
        "groups": scopes::GROUPS,
        "perServer": scopes::per_server(),
        "read": scopes::personal_preset(Level::Read),
        "write": scopes::personal_preset(Level::Write),
        "requirements": requirements,
    })
    .to_string()
}

#[wasm_bindgen]
pub fn identity_consent(asked: &str, admin: bool) -> Option<String> {
    let asked: Vec<String> = from_str(asked).ok()?;
    to_string(&scopes::consent_order(&asked, admin)).ok()
}

#[wasm_bindgen]
pub fn identity_optional(application: &str, scope: &str) -> bool {
    from_str::<ApplicationScopes>(application).is_ok_and(|app| scopes::is_optional(&app, scope))
}

#[wasm_bindgen]
pub fn identity_default_ticked(scope: &str) -> bool {
    scopes::default_ticked(scope)
}

#[wasm_bindgen]
pub fn identity_initial(asked: &str, application: &str, admin: bool) -> Option<String> {
    let asked: Vec<String> = from_str(asked).ok()?;
    let app = from_str(application).ok()?;
    to_string(&scopes::initial_ticks(&asked, &app, admin)).ok()
}

#[wasm_bindgen]
pub fn identity_normalize(ticked: &str) -> Option<String> {
    let ticked: Vec<String> = from_str(ticked).ok()?;
    to_string(&scopes::normalize_ticks(&ticked)).ok()
}

#[wasm_bindgen]
pub fn identity_needs_servers(ticked: &str) -> Option<String> {
    let ticked: Vec<String> = from_str(ticked).ok()?;
    to_string(&scopes::needs_servers(&ticked)).ok()
}

#[wasm_bindgen]
pub fn identity_toggle(ticked: &str, scope: &str, on: bool, application: &str) -> Option<String> {
    let ticked: Vec<String> = from_str(ticked).ok()?;
    let app = from_str(application).ok()?;
    to_string(&scopes::toggle(&ticked, scope, on, &app)).ok()
}

#[wasm_bindgen]
pub fn identity_picks(servers: &str, picked: Option<String>) -> Option<String> {
    let servers: Vec<ServerFact> = from_str(servers).ok()?;
    if let Some(keys) = picked {
        let keys: Vec<String> = from_str(&keys).ok()?;
        to_string(&scopes::clean_picks(&servers, &keys)).ok()
    } else {
        to_string(&scopes::default_picks(&servers)).ok()
    }
}

#[wasm_bindgen]
pub fn identity_grant(grant: &str, ask: &str) -> Option<String> {
    let grant: Option<Grant> = from_str(grant).ok()?;
    let ask: Ask = from_str(ask).ok()?;
    Some(
        json!({
            "covers": scopes::covers(grant.as_ref(), &ask),
            "diff": scopes::diff(grant.as_ref(), &ask),
        })
        .to_string(),
    )
}

#[wasm_bindgen]
pub fn identity_protection_mode(unmet: bool, restricted: bool) -> String {
    if !unmet {
        "none"
    } else if restricted {
        "restricted"
    } else {
        "grace"
    }
    .to_owned()
}

#[wasm_bindgen]
pub fn identity_methods(listed: &str, locked: bool) -> Option<String> {
    let listed: Vec<String> = from_str(listed).ok()?;
    let methods: Vec<_> = second_factor_methods(true, !locked)
        .iter()
        .map(|m| m.name())
        .filter(|&name| listed.iter().any(|l| l == name))
        .collect();
    to_string(&methods).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_and_grants_use_shared_rules() {
        let asked = r#"["admin","messages.read","messages.send"]"#;
        let app = r#"{"allowed":["admin","messages.read","messages.send","servers"],"optional":["messages.send","servers"]}"#;
        let initial = identity_initial(asked, app, false).unwrap();
        assert_eq!(initial, r#"["messages.read","servers"]"#);
        assert_eq!(
            identity_toggle(&initial, "servers", false, app).as_deref(),
            Some(initial.as_str())
        );
        assert_eq!(
            identity_needs_servers(&initial).unwrap(),
            r#"["messages.read"]"#
        );
        assert!(identity_grant("null", "{}").is_none());
        assert!(!identity_optional("{}", "admin"));
        assert_eq!(
            identity_methods(r#"["recovery_code","unknown","phrase","totp"]"#, true).unwrap(),
            r#"["phrase"]"#
        );
    }
}
