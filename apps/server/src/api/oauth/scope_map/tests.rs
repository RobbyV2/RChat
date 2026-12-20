use std::collections::HashSet;

use super::*;
use crate::api::openapi::ApiDoc;

fn all() -> BTreeSet<String> {
    scopes::all_scopes().into_iter().map(String::from).collect()
}

fn denied(grant: &BTreeSet<String>, id: &str, usage: Use) {
    assert_eq!(
        token_route(grant, id, usage).status(),
        Some((403, "insufficient_scope")),
        "{id} {usage:?} with {grant:?}"
    );
}

#[test]
fn scope_route_walk() {
    let doc = crate::threads::run("scope-map", 64 * 1024 * 1024, ApiDoc::full).unwrap();
    let doc = serde_json::to_value(doc).unwrap();
    let mut unseen: HashSet<_> = MAP.keys().copied().collect();
    let all = all();
    for (path, item) in doc["paths"].as_object().unwrap() {
        let path = path.strip_prefix("/api/v1").unwrap_or(path);
        for (verb, operation) in item.as_object().unwrap() {
            if !matches!(
                verb.as_str(),
                "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "trace"
            ) {
                continue;
            }
            let id = operation["operationId"].as_str().unwrap();
            assert!(
                unseen.remove(id),
                "undeclared or duplicate operation {verb} {path} ({id})"
            );
            let rows = rules(id).unwrap();
            assert!(!rows.is_empty(), "{id}");
            assert_eq!(operation["x-rchat-scope"], extension(id), "{id}");
            let method = verb.to_uppercase();
            let closed = scopes::is_never(&method, path)
                || path.starts_with("/me/p2p_identity")
                || path.starts_with("/move/")
                || path.starts_with("/admin/encryption")
                || path.starts_with("/scim/")
                || path == "/admin/reports/export";
            let mut uses = HashSet::new();
            for row in rows {
                let usage = row.usage;
                assert!(uses.insert(usage), "duplicate use of {id} {usage:?}");
                if closed || row.permissions.is_empty() {
                    assert_eq!(required_for(id, usage), Required::Never, "{id}");
                    assert!(row.data.is_empty(), "{id}");
                    denied(&all, id, usage);
                    continue;
                }
                assert!(!row.data.is_empty(), "missing data for {id}");
                for data in row.data {
                    assert!(
                        row.permissions.contains(&data.permission()),
                        "unguarded {id} {usage:?} {data:?}"
                    );
                }
                assert_eq!(token_route(&all, id, usage), TokenAnswer::Ok, "{id}");
                for &scope in row.permissions {
                    assert!(scopes::scope_def(scope).is_some(), "{id} {scope}");
                    let mut without = all.clone();
                    without.remove(scope);
                    denied(&without, id, usage);
                }
            }
        }
    }
    assert!(
        unseen.is_empty(),
        "no matching OpenAPI operations for {unseen:?}"
    );
}

#[test]
fn never_list_unreachable() {
    let all = all();
    for &(id, rows) in routes::OPERATIONS {
        for row in rows {
            if row.permissions.is_empty() {
                denied(&all, id, row.usage);
                for scope in &all {
                    denied(&BTreeSet::from([scope.clone()]), id, row.usage);
                }
            }
        }
    }
    for id in [
        "admin_create_account",
        "admin_e2ee_compliance_export",
        "admin_reset_two_factor",
        "admin_remove_phrase",
        "admin_sign_out",
        "admin_put_brand_asset",
        "admin_more_time",
        "p2p_binding",
        "get_backup",
        "list_identities",
        "create_share",
        "create_move_grant",
        "account_sessions",
        "e2ee_register_device",
        "e2ee_approve",
        "e2ee_bind",
        "e2ee_share",
    ] {
        let rows = rules(id).unwrap();
        assert!(rows.iter().all(|row| row.permissions.is_empty()), "{id}");
    }
    denied(&all, "undeclared", Use::Default);
    denied(&all, "delete_message", Use::Default);
}

#[test]
fn admin_settings_patch_refuses_security_controls() {
    const ID: &str = "admin_patch_settings";
    let grant = all();
    let safe = "p2p";
    assert_eq!(
        token_route(&grant, ID, settings_use(&[safe])),
        TokenAnswer::Ok
    );
    for control in rchat_settings::ALL {
        let Some(key) = control.key else { continue };
        let security = !scopes::admin_patch_allowed(&[key]) || key.starts_with("protection_");
        assert_eq!(control.security, security, "{key}");
        if control.security {
            denied(&grant, ID, settings_use(&[key]));
            denied(&grant, ID, settings_use(&[safe, key]));
        }
    }
    for key in scopes::SECURITY_CONTROLS {
        denied(&grant, ID, settings_use(&[safe, key]));
    }
    denied(&grant, ID, settings_use(&[safe, "unknown"]));
}

#[test]
fn copy_needs_read() {
    let manage = BTreeSet::from(["servers.manage".to_owned()]);
    let mut read = manage.clone();
    read.insert("messages.read".to_owned());
    for id in [
        "create_outgoing",
        "update_outgoing",
        "create_follow",
        "update_follow",
        "list_runs",
        "list_deliveries",
    ] {
        denied(&manage, id, Use::Default);
        assert_eq!(
            token_route(&read, id, Use::Default),
            TokenAnswer::Ok,
            "{id}"
        );
    }
    for id in [
        "create_automation",
        "update_automation",
        "try_automation",
        "take_over_automation",
    ] {
        assert_eq!(
            token_route(&manage, id, Use::Default),
            TokenAnswer::Ok,
            "{id}"
        );
        denied(&manage, id, Use::CopiesContent);
        assert_eq!(
            token_route(&read, id, Use::CopiesContent),
            TokenAnswer::Ok,
            "{id}"
        );
    }
    let moderate = BTreeSet::from(["moderation".to_owned()]);
    for id in ["get_report", "list_reports", "export_reports"] {
        assert_eq!(
            token_route(&moderate, id, Use::Default),
            TokenAnswer::Ok,
            "{id}"
        );
        denied(&moderate, id, Use::EncryptedEvidence);
        assert_eq!(
            required_for(id, Use::EncryptedEvidence),
            Required::Scopes(vec!["moderation", "encrypted.read"])
        );
    }
}

#[test]
fn two_use_routes() {
    let needs = |id, usage, scope| {
        assert_eq!(
            required_for(id, usage),
            Required::Scopes(vec![scope]),
            "{id} {usage:?}"
        )
    };
    for id in [
        "edit_message",
        "delete_message",
        "remove_reaction",
        "delete_embed",
        "delete_media",
        "delete_rich_embed",
    ] {
        needs(id, Use::OwnChannel, "messages.send");
        needs(id, Use::OwnDm, "dms.send");
        assert_eq!(required_for(id, Use::OtherDm), Required::Never, "{id}");
        if id == "edit_message" {
            assert_eq!(required_for(id, Use::OtherChannel), Required::Never);
        } else {
            needs(id, Use::OtherChannel, "moderation");
        }
    }
    for id in ["pin_message", "unpin_message"] {
        needs(id, Use::Channel, "moderation");
        needs(id, Use::Dm, "dms.send");
    }
    for (id, usage, base, extra) in [
        (
            "download_media",
            Use::EncryptedChannel,
            "messages.read",
            "encrypted.read",
        ),
        (
            "download_media",
            Use::EncryptedDm,
            "dms.read",
            "encrypted.read",
        ),
        (
            "send_channel_message",
            Use::EncryptedChannel,
            "messages.send",
            "encrypted.send",
        ),
        (
            "send_dm_message",
            Use::EncryptedDm,
            "dms.send",
            "encrypted.send",
        ),
        (
            "edit_message",
            Use::EncryptedOwnChannel,
            "messages.send",
            "encrypted.send",
        ),
        (
            "edit_message",
            Use::EncryptedOwnDm,
            "dms.send",
            "encrypted.send",
        ),
    ] {
        assert_eq!(
            required_for(id, usage),
            Required::Scopes(vec![base, extra]),
            "{id}"
        );
    }
}

#[test]
fn mixed_lists_guard_each_items_own_place() {
    let channels = BTreeSet::from(["messages.read".to_owned(), "messages.send".to_owned()]);
    let dms = BTreeSet::from(["dms.read".to_owned(), "dms.send".to_owned()]);
    let friends = BTreeSet::from(["friends".to_owned()]);
    for id in [
        "list_inbox",
        "unreads",
        "read_item",
        "read_all",
        "list_reminders",
        "create_reminder",
        "delete_reminder",
        "snooze_reminder",
        "list_scheduled",
        "message_locations",
        "search_messages",
    ] {
        assert_eq!(
            token_route(&channels, id, Use::Channel),
            TokenAnswer::Ok,
            "{id}"
        );
        assert_eq!(token_route(&dms, id, Use::Dm), TokenAnswer::Ok, "{id}");
        denied(&channels, id, Use::Dm);
        denied(&dms, id, Use::Channel);
        denied(&friends, id, Use::Dm);
        denied(&friends, id, Use::Channel);
    }
    for id in ["list_inbox", "unreads", "read_item", "read_all"] {
        assert_eq!(
            token_route(&friends, id, Use::Friends),
            TokenAnswer::Ok,
            "{id}"
        );
        denied(&channels, id, Use::Friends);
        denied(&dms, id, Use::Friends);
    }
}
