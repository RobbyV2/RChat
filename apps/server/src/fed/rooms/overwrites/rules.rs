use super::*;
use crate::api::access::perms::PermRow;
use rchat_perms::{
    Mask,
    eval::Mode,
    rules::{P2P_V6, from_wire, to_wire},
};

/// The all-zero pair is the room's clear operation. In a hosted row
/// zero instead means that the three legacy flags carry the entire rule.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    pub allow: u32,
    pub deny: u32,
}

impl Rule {
    pub fn hosted(row: &PermRow) -> Result<Self, ApiError> {
        let (bits, mode) = row.evaluated();
        // Rules 6 applies a member rule after role rules. Merge, including the
        // original flag-only member format, cannot be translated faithfully.
        if row.merge || mode != Mode::Override || bits.allow & bits.deny != 0 {
            return Err(unavailable(
                "Shared channels require non-overlapping rules in override mode.",
            ));
        }
        let this = Self {
            allow: to_wire(bits.allow, engine::RULES, 0),
            deny: to_wire(bits.deny, engine::RULES, 0),
        };
        if this.masks()? != (bits.allow, bits.deny) {
            return Err(unavailable(
                "This channel rule uses a permission that shared servers cannot represent.",
            ));
        }
        Ok(this)
    }

    pub fn masks(self) -> Result<(Mask, Mask), ApiError> {
        let allow = from_wire(self.allow, engine::RULES);
        let deny = from_wire(self.deny, engine::RULES);
        if self.allow & self.deny != 0
            || (allow | deny) & !P2P_V6.scope != 0
            || to_wire(allow, engine::RULES, 0) != self.allow
            || to_wire(deny, engine::RULES, 0) != self.deny
        {
            return Err(unsupported());
        }
        Ok((allow, deny))
    }

    pub fn body(self, key: &Key) -> Value {
        json!({"ch":key.0, "subj":key.1, "allow":self.allow, "deny":self.deny})
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    pub ch: String,
    pub subj: String,
    pub allow: u32,
    pub deny: u32,
}

impl Change {
    pub fn parse(value: Value) -> Result<(Key, Rule), ApiError> {
        let Self {
            ch,
            subj,
            allow,
            deny,
        } = serde_json::from_value(value).map_err(|_| invalid())?;
        let rule = Rule { allow, deny };
        rule.masks()?;
        if !rchat_p2p_proto::content::is_short_id(&json!(ch))
            || !(subj == "r:everyone"
                || subj
                    .strip_prefix("r:")
                    .is_some_and(|id| id_bytes(id).is_ok())
                || subj
                    .strip_prefix("u:")
                    .is_some_and(|ik| rchat_p2p_proto::keys::key_bytes(ik).is_some()))
        {
            return Err(invalid());
        }
        Ok(((ch, subj), rule))
    }
}
