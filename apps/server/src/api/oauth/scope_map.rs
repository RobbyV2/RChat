//! One permission table for the HTTP API. An operation's use is determined from
//! the resolved target, never from a claim made by the caller. An absent entry,
//! an unknown use or a use with no permissions is always denied.

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use rchat_identity::scopes::{self, Required, TokenAnswer};
use serde::Serialize;
use serde_json::{Value, json};

mod routes;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Use {
    Default,
    Channel,
    Dm,
    Friends,
    OwnChannel,
    OtherChannel,
    OwnDm,
    OtherDm,
    EncryptedChannel,
    EncryptedDm,
    EncryptedOwnChannel,
    EncryptedOwnDm,
    EncryptedEvidence,
    CopiesContent,
    Security,
}

/// The protected information or authority reached by each use. Check this
/// independently of the permissions assigned in the operation table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Data {
    Profile,
    Account,
    Friends,
    Memberships,
    MembershipDetails,
    Join,
    Server,
    ServerChanges,
    ChannelMessages,
    DirectMessages,
    ChannelPost,
    DirectPost,
    Moderation,
    Upload,
    Calls,
    LiveUpdates,
    EncryptedContent,
    EncryptedPost,
    Administration,
}

impl Data {
    pub fn permission(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Account => "account",
            Self::Friends => "friends",
            Self::Memberships => "servers",
            Self::MembershipDetails => "servers.members.read",
            Self::Join => "servers.join",
            Self::Server => "servers.read",
            Self::ServerChanges => "servers.manage",
            Self::ChannelMessages => "messages.read",
            Self::DirectMessages => "dms.read",
            Self::ChannelPost => "messages.send",
            Self::DirectPost => "dms.send",
            Self::Moderation => "moderation",
            Self::Upload => "files",
            Self::Calls => "calls",
            Self::LiveUpdates => "realtime",
            Self::EncryptedContent => "encrypted.read",
            Self::EncryptedPost => "encrypted.send",
            Self::Administration => "admin",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Rule {
    pub usage: Use,
    pub permissions: &'static [&'static str],
    pub data: &'static [Data],
}

impl Rule {
    pub fn allowed(&self, grant: &BTreeSet<String>) -> bool {
        !self.permissions.is_empty() && self.permissions.iter().all(|s| grant.contains(*s))
    }
}

static MAP: LazyLock<HashMap<&'static str, &'static [Rule]>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for &(id, rows) in routes::OPERATIONS {
        assert!(map.insert(id, rows).is_none(), "duplicate operation {id}");
    }
    map
});

pub fn rules(id: &str) -> Option<&'static [Rule]> {
    MAP.get(id).copied()
}

fn find(id: &str, usage: Use) -> Option<&'static Rule> {
    rules(id)?.iter().find(|rule| rule.usage == usage)
}

/// A new operation stays closed to tokens until its uses are declared.
pub fn required_for(id: &str, usage: Use) -> Required {
    match find(id, usage) {
        Some(rule) if !rule.permissions.is_empty() => Required::Scopes(rule.permissions.to_vec()),
        _ => Required::Never,
    }
}

/// Uses only the grant. Neither refusals nor their ordering depend on the
/// account's role, server membership or staff status.
pub fn token_route(grant: &BTreeSet<String>, id: &str, usage: Use) -> TokenAnswer {
    match find(id, usage) {
        Some(rule) if rule.allowed(grant) => TokenAnswer::Ok,
        _ => TokenAnswer::InsufficientScope,
    }
}

/// Classify the complete patch before applying any change. Unknown controls are
/// closed, including controls from a newer or incompatible build.
pub fn settings_use<S: AsRef<str>>(keys: &[S]) -> Use {
    let safe = scopes::admin_patch_allowed(keys)
        && keys.iter().all(|key| {
            rchat_settings::ALL
                .iter()
                .any(|s| s.key == Some(key.as_ref()) && !s.security)
        });
    if safe { Use::Default } else { Use::Security }
}

/// Public documentation and authorization read the same rows. A literal
/// "never" cannot be confused with a route requiring an empty set of scopes.
pub fn extension(id: &str) -> Value {
    let Some(rows) = rules(id) else {
        return json!("never");
    };
    let mut uses = serde_json::Map::new();
    for row in rows {
        let Value::String(name) = json!(row.usage) else {
            unreachable!()
        };
        let rule = if row.permissions.is_empty() {
            json!("never")
        } else {
            json!({"permissions": row.permissions, "data": row.data})
        };
        uses.insert(name, rule);
    }
    Value::Object(uses)
}

/// The served and full documents both advertise the rules used for token requests.
pub struct Permissions;

impl utoipa::Modify for Permissions {
    fn modify(&self, doc: &mut utoipa::openapi::OpenApi) {
        for item in doc.paths.paths.values_mut() {
            let operations = [
                &mut item.get,
                &mut item.post,
                &mut item.put,
                &mut item.patch,
                &mut item.delete,
                &mut item.head,
                &mut item.options,
                &mut item.trace,
            ];
            for op in operations.into_iter().flatten() {
                let id = op.operation_id.as_deref().unwrap_or_default();
                op.extensions
                    .get_or_insert_default()
                    .insert("x-rchat-scope".to_owned(), extension(id));
            }
        }
    }
}

#[cfg(test)]
mod tests;
