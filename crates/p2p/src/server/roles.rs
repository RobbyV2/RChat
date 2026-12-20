//! Role changes and moderation share the emitter's room lock. Decide the kind and
//! watermark target against the current membership, then use the final signing plan
//! to supply that watermark and any deadline.
use super::{emit, views::Position};
use crate::{
    acl::{js, rules},
    proto::bytes::trim,
};
use rchat_content::timers;
use serde::Deserialize;
use serde_json::{Value, json};

/// The first free position below the actor. Leave space for a later drag where possible.
pub fn new_position(mut positions: Vec<i64>, cap: f64, step: i64) -> Option<i64> {
    positions.sort_unstable();
    positions.dedup();
    let Some(&low) = positions.first() else {
        return (cap == f64::INFINITY)
            .then(|| step.checked_mul(step))
            .flatten();
    };
    if low > 0 {
        let pos = if low > step { low - step } else { low / 2 };
        return ((pos as f64) < cap).then_some(pos);
    }
    for (i, &pos) in positions.iter().enumerate() {
        let hi = positions.get(i + 1).map_or(cap, |p| (*p as f64).min(cap));
        if hi == f64::INFINITY {
            return pos.checked_add(step);
        }
        if hi - pos as f64 >= 2. {
            return Some(((hi + pos as f64) / 2.).floor() as i64);
        }
        if hi == cap {
            break;
        }
    }
    None
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    me: String,
    rules: Option<i64>,
    perms: u32,
    rank: Position,
    name_max: usize,
    step: i64,
    positions: Option<Vec<i64>>,
    current: Option<Value>,
    membership: Option<String>,
    ban_until: Option<i64>,
    now: Option<f64>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Admin {
    bits: u32,
    adm: bool,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Action {
    Create {
        name: String,
        bits: u32,
        color: Option<i64>,
    },
    Edit {
        role: String,
        patch: Value,
    },
    Move {
        role: String,
        pos: i64,
    },
    Bit {
        role: String,
        bit: u32,
        on: bool,
    },
    Delete {
        role: String,
    },
    Assign {
        to: String,
        role: String,
        grandfather: bool,
    },
    Revoke {
        to: String,
        role: String,
    },
    Kick {
        to: String,
    },
    Ban {
        to: String,
        wipe: bool,
        seconds: Option<i64>,
        #[serde(rename = "purgeH")]
        purge_h: Option<i64>,
    },
    Unban {
        to: String,
        expiry: Option<i64>,
    },
    Timeout {
        to: String,
        seconds: f64,
    },
    Admin {
        to: String,
        admin: Option<Admin>,
    },
    Leave,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Change {
    #[serde(flatten)]
    action: Action,
    reason: Option<String>,
    via: Option<Value>,
}

#[derive(Debug)]
pub struct Draft {
    pub kind: &'static str,
    body: Value,
    pub target: Option<String>,
    watermark: bool,
    duration: Option<i64>,
}

impl Draft {
    pub fn content(&self, seen: Option<Value>, signed_ms: i64) -> Value {
        let mut body = self.body.clone();
        if self.watermark {
            body["seen"] = seen.unwrap_or_else(|| json!({}));
        }
        if let Some(ms) = self.duration {
            body["until"] = json!(signed_ms.saturating_add(ms));
        }
        body
    }
}

#[derive(Debug, PartialEq)]
pub enum Refusal {
    Permission,
    NoSpace,
    Timer,
    Mention,
}

pub(super) fn reason(value: String) -> Option<String> {
    let clean: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = trim(&clean);
    (!text.is_empty()).then(|| text.chars().take(rules::BAN_REASON_MAX).collect())
}

impl Change {
    pub fn resolve(self, facts: Facts) -> Result<Draft, Refusal> {
        use Action::*;
        let mut target = None;
        let mut duration = None;
        let mut via = self.via;
        let leaving = matches!(self.action, Leave);
        let timeout = matches!(self.action, Timeout { .. });
        let (kind, mut body) = match self.action {
            Create { name, bits, color } => {
                let pos = new_position(
                    facts.positions.unwrap_or_default(),
                    facts.rank.rank().0,
                    facts.step,
                )
                .ok_or(Refusal::NoSpace)?;
                let mut body = json!({"pos":pos,"bits":bits,"hoist":false});
                let name = trim(&name).chars().take(facts.name_max).collect::<String>();
                if !name.is_empty() {
                    body["name"] = name.into()
                }
                if let Some(c) = color {
                    body["color"] = c.into()
                }
                ("role_create", body)
            }
            Edit { role, patch } => {
                let current = facts.current.ok_or(Refusal::Permission)?;
                let pos = current["pos"].as_f64().ok_or(Refusal::Permission)?;
                if !rules::manages_at(
                    facts.perms,
                    &facts.rank.rank(),
                    &rules::Rank(pos, js::id(&role)),
                    rules::rules_of(facts.rules),
                ) {
                    return Err(Refusal::Permission);
                }
                if let Some(timer) = patch.get("disappear_seconds")
                    && !timer.as_f64().is_some_and(timers::valid_setting)
                {
                    return Err(Refusal::Timer);
                }
                if patch["ment"] == true
                    && current["ment"] != true
                    && facts.perms & rules::MENTION == 0
                {
                    return Err(Refusal::Mention);
                }
                (
                    "role_meta",
                    emit::role_meta(&role, &current, &patch, facts.name_max),
                )
            }
            Move { role, pos } => ("role_move", json!({"role":role,"pos":pos})),
            Bit { role, bit, on } => ("role_bits", json!({"role":role,"bit":bit,"on":on})),
            Delete { role } => ("role_del", json!({"role":role})),
            Assign {
                to,
                role,
                grandfather,
            } => {
                let mut body = json!({"to":to,"role":role});
                if grandfather {
                    body["gf"] = true.into()
                }
                ("assign", body)
            }
            Revoke { to, role } => {
                if to != facts.me {
                    target = Some(to.clone())
                }
                ("revoke", json!({"to":to,"role":role}))
            }
            Kick { to } if facts.membership.as_deref() == Some("invite") => {
                via = None;
                ("uninvite", json!({"to":to}))
            }
            Kick { to } => {
                target = Some(to.clone());
                ("kick", json!({"to":to}))
            }
            Ban {
                to,
                wipe,
                seconds,
                purge_h,
            } => {
                target = Some(to.clone());
                let mut body = json!({"to":to});
                if wipe {
                    body["wipe"] = true.into()
                }
                if rules::timed_bans(facts.rules) {
                    duration = seconds.map(|s| s.saturating_mul(1000));
                    if wipe && let Some(hours) = purge_h {
                        body["purge_h"] = hours.into();
                    }
                }
                ("ban", body)
            }
            Unban { to, expiry } => {
                // A timer may have queued before a moderator extended the ban.
                // Only the matching deadline can authorize an automatic lift.
                if let Some(end) = expiry
                    && (facts.membership.as_deref() != Some("ban")
                        || !facts
                            .now
                            .is_some_and(|now| super::bans::due(end, facts.ban_until, now)))
                {
                    return Err(Refusal::Permission);
                }
                ("unban", json!({"to":to}))
            }
            Timeout { to, seconds } if rules::timeouts(facts.rules) => {
                duration =
                    Some((seconds.floor() * 1000.).clamp(0., rules::TIMEOUT_MAX_MS as f64) as i64);
                ("timeout", json!({"to":to}))
            }
            Admin { to, admin } if rules::admin_rules(facts.rules) => {
                let mut body = json!({"to":to,"on":admin.is_some()});
                if let Some(a) = admin {
                    body["bits"] = a.bits.into();
                    if a.adm {
                        body["adm"] = true.into()
                    }
                }
                ("admin", body)
            }
            Timeout { .. } | Admin { .. } => return Err(Refusal::Permission),
            Leave => ("leave", json!({})),
        };
        if let Some(v) = via {
            body["via"] = v;
        }
        if timeout {
            if duration != Some(0)
                && let Some(text) = self.reason.filter(|s| !s.is_empty())
            {
                body["reason"] =
                    json!(text.chars().take(rules::BAN_REASON_MAX).collect::<String>());
            }
        } else if let Some(text) = self.reason.and_then(reason) {
            body["reason"] = text.into();
        }
        Ok(Draft {
            kind,
            body,
            watermark: target.is_some() || leaving,
            target,
            duration,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn facts() -> Facts {
        serde_json::from_value(json!({"me":"me","rules":6,"perms":rules::ALL,"rank":[9007199254740992_i64,""],"nameMax":4,"step":10})).unwrap()
    }
    fn resolve(change: Value, state: Facts) -> Result<Draft, Refusal> {
        serde_json::from_value::<Change>(change)
            .unwrap()
            .resolve(state)
    }

    #[test]
    fn position_never_uses_an_occupied_slot_or_exceeds_the_actor() {
        let cap = f64::INFINITY;
        assert_eq!(new_position(vec![], cap, 10), Some(100));
        assert_eq!(new_position(vec![21, 20], cap, 10), Some(10));
        assert_eq!(new_position(vec![0, 1, 1, 3], 3., 10), Some(2));
        assert_eq!(new_position(vec![0, 1, 2], 2., 10), None);
        assert_eq!(new_position(vec![0, 1, 2], cap, 10), Some(12));
        let cmd = json!({"op":"create","bits":0,"name":" 🍁 Forest ","reason":"  hello\nthere "});
        let draft = resolve(cmd, facts()).unwrap();
        assert_eq!(
            draft.content(None, 20),
            json!({"pos":100,"bits":0,"hoist":false,"name":"🍁 Fo","reason":"hello there"})
        );
    }

    #[test]
    fn editing_a_role_checks_the_current_hierarchy_and_metadata() {
        let mut f = facts();
        f.current = Some(json!({"pos":7,"bits":0,"extra":{"other":true}}));
        let cmd = json!({"op":"edit","role":"r","patch":{"ment":true}});
        let body = resolve(cmd.clone(), f).unwrap().content(None, 10);
        assert_eq!(body, json!({"other":true,"role":"r","ment":true}));
        let mut f = facts();
        f.current = Some(json!({"pos":7,"bits":0}));
        f.rank = serde_json::from_value(json!([6, "mine"])).unwrap();
        assert_eq!(resolve(cmd, f).unwrap_err(), Refusal::Permission);
        let mut f = facts();
        f.current = Some(json!({"pos":7,"bits":0}));
        let cmd = json!({"op":"edit","role":"r","patch":{"disappear_seconds":123}});
        assert_eq!(resolve(cmd, f).unwrap_err(), Refusal::Timer);
    }

    #[test]
    fn only_removing_another_member_or_leaving_needs_a_watermark() {
        let mut f = facts();
        f.membership = Some("invite".into());
        let kick = json!({"op":"kick","to":"p","via":{"auto":"a"}});
        let uninvite = resolve(kick.clone(), f).unwrap();
        assert_eq!(uninvite.kind, "uninvite");
        assert!(uninvite.target.is_none());
        assert_eq!(uninvite.content(None, 10), json!({"to":"p"}));
        let remove = resolve(kick, facts()).unwrap();
        assert_eq!(remove.target.as_deref(), Some("p"));
        assert_eq!(
            remove.content(Some(json!({"d":9})), 10),
            json!({"to":"p","seen":{"d":9},"via":{"auto":"a"}})
        );
        let own = resolve(json!({"op":"revoke","role":"r","to":"me"}), facts()).unwrap();
        assert_eq!(own.content(None, 10), json!({"to":"me","role":"r"}));
        assert_eq!(
            resolve(json!({"op":"leave"}), facts())
                .unwrap()
                .content(None, 10),
            json!({"seen":{}})
        );
    }

    #[test]
    fn an_expiry_can_only_lift_the_due_ban_it_scheduled() {
        let cmd = json!({"op":"unban","to":"p","expiry":20});
        let attempt = |now, end| {
            let mut f = facts();
            f.membership = Some("ban".into());
            f.ban_until = end;
            f.now = Some(now);
            resolve(cmd.clone(), f)
        };
        assert_eq!(attempt(19., Some(20)).unwrap_err(), Refusal::Permission);
        assert_eq!(attempt(20., None).unwrap_err(), Refusal::Permission);
        assert_eq!(attempt(30., Some(25)).unwrap_err(), Refusal::Permission);
        assert_eq!(
            attempt(20., Some(20)).unwrap().content(None, 21),
            json!({"to":"p"})
        );
        assert!(resolve(json!({"op":"unban","to":"p"}), facts()).is_ok());
    }

    #[test]
    fn deadlines_start_at_signing_and_only_apply_to_rooms_that_read_them() {
        let ban = json!({"op":"ban","to":"p","seconds": 60,"purgeH":12,"wipe":true});
        let body = resolve(ban.clone(), facts()).unwrap().content(None, 33);
        assert_eq!(
            body,
            json!({"to":"p","seen":{},"until":60033,"wipe":true,"purge_h":12})
        );
        let mut f = facts();
        f.rules = Some(4);
        assert_eq!(
            resolve(ban, f).unwrap().content(None, 33),
            json!({"to":"p","seen":{},"wipe":true})
        );
        let timeout = json!({"op":"timeout","to":"p","seconds":1e12,"reason":"spam"});
        assert_eq!(
            resolve(timeout.clone(), facts()).unwrap().content(None, 44)["until"],
            44 + rules::TIMEOUT_MAX_MS
        );
        let mut f = facts();
        f.rules = Some(4);
        assert_eq!(resolve(timeout, f).unwrap_err(), Refusal::Permission);
    }
}
