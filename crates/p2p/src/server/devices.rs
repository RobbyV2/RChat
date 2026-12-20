//! Recovery uses only effects that were still present before a device was
//! removed. Compare signed objects by value, independent of storage key order.
use crate::acl::{js::Content, rules};
use serde_json::Value;
use std::collections::BTreeMap;

pub fn ended(kind: &str, c: &Content, version: Option<i64>, now: f64) -> bool {
    match kind {
        "ban" => rules::ban_over(version, c, now),
        "timeout" => {
            rules::timeouts(version)
                && c.get("until")
                    .and_then(Value::as_f64)
                    .is_some_and(|end| end <= now)
        }
        _ => false,
    }
}

fn includes(list: &Value, id: &str) -> bool {
    list.as_array()
        .is_some_and(|rows| rows.iter().any(|v| v == id))
}

fn by_key<'a>(view: &'a Value, field: &str, key: &Value) -> &'a Value {
    key.as_str()
        .and_then(|k| view[field].get(k))
        .unwrap_or(&Value::Null)
}

pub struct Effects(pub Value);

impl Effects {
    pub fn holds(&self, kind: &str, c: &Value, id: &str, me: &str, ts: i64, now: f64) -> bool {
        let Some(fields) = c.as_object() else {
            return false;
        };
        let s = &self.0;
        let to = by_key(s, "members", &c["to"]);
        let role = by_key(s, "roles", &c["role"]);
        let keyed = |field: &str| {
            let v = by_key(s, field, &c["id"]);
            c["id"].is_string()
                && if c["gone"] == true {
                    v.is_null()
                } else {
                    v == c
                }
        };
        match kind {
            "code" => !s["codes"][id].is_null(),
            "code_revoke" => c["code"].is_string() && by_key(s, "codes", &c["code"]).is_null(),
            "add" => {
                (to["m"] == "invite" && includes(&to["adds"], id))
                    || (to["m"] == "join" && to["via"] == me)
            }
            "kick" | "ban" | "uninvite" => to["rem"] == id,
            "unban" => !to.is_null() && to["m"] != "ban",
            "timeout" if !to.is_null() => {
                let until = to["timeoutUntil"].as_f64();
                if rules::timeout_ends(ts, fields) {
                    until.is_none_or(|t| t <= now)
                } else {
                    until == Some(rules::timeout_end(ts, fields))
                }
            }
            "admin" if c["on"] == true => {
                !to["admin"].is_null()
                    && to["admin"]["bits"] == c["bits"]
                    && to["admin"]["adm"] == (c["adm"] == true)
            }
            "admin" => !to.is_null() && to["admin"].is_null(),
            "assign" | "revoke" => {
                !to.is_null()
                    && c["role"]
                        .as_str()
                        .is_some_and(|r| includes(&to["roles"], r) == (kind == "assign"))
            }
            "role_create" => !s["roles"][id].is_null(),
            "role_del" => role.is_null(),
            "role_move" => !role.is_null() && role["pos"] == c["pos"],
            "role_bits" => {
                let bits = if c["role"] == rules::EVERYONE {
                    &s["everyone"]
                } else {
                    &role["bits"]
                };
                bits.as_u64()
                    .zip(c["bit"].as_u64())
                    .is_some_and(|(mask, bit)| (mask & bit != 0) == (c["on"] == true))
            }
            "role_meta" => {
                !role.is_null()
                    && c["ment"]
                        .as_bool()
                        .is_none_or(|on| (role["ment"] == true) == on)
                    && [
                        "name",
                        "color",
                        "icon",
                        "tint",
                        "hoist",
                        "dpos",
                        "disappear_seconds",
                    ]
                    .iter()
                    .all(|k| c.get(*k).is_none_or(|v| role[*k] == *v))
            }
            "channel" => by_key(s, "channels", &c["id"]) == c,
            "chperm" => {
                let (Some(ch), Some(subj)) = (c["ch"].as_str(), c["subj"].as_str()) else {
                    return false;
                };
                let rule = &s["overwrites"][ch][subj];
                ["allow", "deny"].iter().all(|k| {
                    rule[*k].as_u64().unwrap_or_default() == c[*k].as_u64().unwrap_or_default()
                })
            }
            "category" | "chsep" => {
                let k = by_key(
                    s,
                    if kind == "category" {
                        "categories"
                    } else {
                        "separators"
                    },
                    &c["id"],
                );
                if c["gone"] == true {
                    return k.is_null();
                }
                let style = k.get("style").unwrap_or(&k["extra"]["style"]);
                !k.is_null()
                    && k["pos"] == c["pos"]
                    && *style == c["style"]
                    && if kind == "category" {
                        k["name"] == c["name"]
                    } else {
                        k["label"] == c["label"] && k["cat"] == c["cat"]
                    }
            }
            "chcat" => {
                let k = by_key(s, "chcats", &c["ch"]);
                !k.is_null() && k["cat"] == c["cat"] && k["sync"] == c["sync"]
            }
            "profile_mode" => s["profiles"].as_str().unwrap_or("all") == c["mode"],
            "profile_reset" => to["reset"]["last"] == id,
            "settings" | "about" | "store" | "colors" | "features" | "joins" | "files"
            | "visitors" => s[kind] == *c,
            "member_list" => s["memberList"] == *c,
            "join_mode" => s["joinMode"] == *c,
            "auto_state" => s["autoState"] == *c,
            "chfeatures" => by_key(s, "channelFeatures", &c["ch"]) == c,
            "intake" | "annc" => by_key(s, kind, &c["ch"]) == c,
            "fol" | "fwr" => by_key(s, kind, &c["id"]) == c,
            "hook" => keyed("hooks"),
            "hook_out" => keyed("hooksOut"),
            "frame" => keyed("frames"),
            "guest_mod" => by_key(s, "guestMods", &c["g"]) == c,
            "profile" => s["members"][me]["profile"] == *c,
            _ => false,
        }
    }
}

/// Only event references follow the ids assigned by re-signing. Identity keys,
/// quoted text and the fields of an embedded forward retain their original values.
#[derive(Default)]
pub struct Replay(BTreeMap<String, String>);

impl Replay {
    pub fn renamed(&mut self, old: String, new: String) {
        self.0.insert(old, new);
    }

    pub fn rewrite(&self, mut body: Content) -> Content {
        for key in ["target", "reply", "thread", "role", "code"] {
            if let Some(id) = body
                .get(key)
                .and_then(Value::as_str)
                .and_then(|id| self.0.get(id))
            {
                body.insert(key.into(), id.clone().into());
            }
        }
        if let Some(id) = body
            .get("subj")
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix("r:"))
            .and_then(|id| self.0.get(id))
        {
            body.insert("subj".into(), format!("r:{id}").into());
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keep_active_writes_and_skip_expired_denies() {
        let state = Effects(
            json!({"roles":{"r":{"disappear_seconds":60}}, "members":{"bob":{"m":"join","roles":["r"]}}}),
        );
        let holds = |t, body| state.holds(t, &body, "id", "me", 100, 200.);
        assert!(holds("assign", json!({"role":"r","to":"bob"})));
        assert!(!holds("revoke", json!({"role":"r","to":"bob"})));
        assert!(!holds(
            "role_meta",
            json!({"role":"r","disappear_seconds":300})
        ));
        let body = json!({"until":200});
        assert!(ended("ban", body.as_object().unwrap(), Some(6), 200.));
        assert!(!ended("ban", body.as_object().unwrap(), Some(4), 200.));
        assert!(!ended("timeout", body.as_object().unwrap(), Some(6), 199.));
    }

    #[test]
    fn a_recreated_role_remaps_the_subject_but_never_a_member_or_text() {
        let mut replay = Replay::default();
        replay.renamed("a".into(), "b".into());
        let body = json!({"subj":"r:a","role":"a","to":"a","body":"a","fwd":{"target":"a"}});
        let out = replay.rewrite(body.as_object().unwrap().clone());
        assert_eq!(out["subj"], "r:b");
        assert_eq!(out["role"], "b");
        assert_eq!(out["to"], "a");
        assert_eq!(out["body"], "a");
        assert_eq!(out["fwd"]["target"], "a");
    }
}
