//! Values the page needs before a room opens, including its cached record version.
//! Keep the names public to existing P2P UI consumers, even where Rust uses other names.
use rchat_p2p::acl::{checkpoint, limits, room, rules, summary};
use rchat_p2p::proto::chain;
use rchat_place::layout;
use serde_json::{Value, json};

#[test]
fn web_constants() {
    let expected = json!({
        "AGREED": limits::AGREED,
        "IMPL": room::IMPL,
        "CHECKPOINT_TAG": checkpoint::CHECKPOINT_TAG,
        "SUM_SHAPE": summary::SUM_SHAPE,
        "CATEGORIES_MAX": summary::CATEGORIES_MAX,
        "SEPARATORS_MAX": summary::SEPARATORS_MAX,
        "CATEGORY_STYLES": layout::CATEGORY_STYLES,
        "SEPARATOR_STYLES": layout::SEPARATOR_STYLES,
        "SEPARATOR_LABEL_MAX": layout::SEPARATOR_LABEL_MAX,
        "P": {
            "ManageChannels": rules::CHANNELS,
            "ManageMessages": rules::MESSAGES,
            "Kick": rules::KICK,
            "ManageServer": rules::SERVER,
            "ManageRoles": rules::ROLES,
            "Ban": rules::BAN,
            "Invite": rules::INVITE,
            "MentionEveryone": rules::MENTION,
            "ViewChannel": rules::VIEW,
            "SendMessages": rules::SEND,
            "TimeoutMembers": rules::TIMEOUT,
        },
        "CHANGE_PROFILE": rules::CHANGE_PROFILE,
        "PROFILES": rules::PROFILES,
        "ALL": rules::ALL,
        "MODBITS": rules::MODBITS,
        "EVERYONE": rules::EVERYONE,
        "RULES_VERSION": rules::RULES_VERSION,
        "RULES_TEXT_ONLY": rules::RULES_TEXT_ONLY,
        "RULES_NEXT": rules::RULES_NEXT,
        "RULES_POLLS": rules::RULES_POLLS,
        "RULES_HISTORY": rules::RULES_HISTORY,
        "RULES_ADMINS": rules::RULES_ADMINS,
        "RULES_QUANTUM": rules::RULES_QUANTUM,
        "TIMEOUT_MAX_MS": rules::TIMEOUT_MAX_MS,
        "BAN_REASON_MAX": rules::BAN_REASON_MAX,
        "BAN_PURGE_H_MAX": rules::BAN_PURGE_H_MAX,
        "NONCE_LEN": rules::NONCE_LEN,
        "CHAIN_MAX": chain::CHAIN_MAX,
        "KEEP_MAX": chain::KEEP_MAX,
        "KEYS_RECORDS": chain::KEYS_RECORDS,
        "KEYS_BYTES": chain::KEYS_BYTES,
    });
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/p2p/web_constants.json");
    if std::env::var_os("UPDATE_FIXTURES").is_some() {
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&expected).unwrap() + "\n",
        )
        .unwrap();
    }
    let saved = std::fs::read(&path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
    assert_eq!(
        saved.as_ref(),
        Some(&expected),
        "Run UPDATE_FIXTURES=1 cargo test -p rchat-p2p --test web_constants, \
         format assets/p2p/web_constants.json and run bun scripts/p2p_bindings.ts"
    );
}
