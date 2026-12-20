//! An automation with the roles it names put through a map, as a P2P room upgrade carries it
//! into the new copy, whose roles have new ids.

use crate::model::Id;
use crate::model::{
    Action, ActionKind, Arg, ArgKind, ArgOption, Automation, Component, Condition, Kit, PanelRole,
    Press, RoleRef, SelectOption, Trigger,
};
use std::collections::BTreeMap;

type Map = BTreeMap<Id, Id>;

fn one(map: &Map, id: &Id) -> Option<Id> {
    map.get(id).cloned()
}

fn maybe(map: &Map, id: &Option<Id>) -> Option<Option<Id>> {
    match id {
        Some(id) => Some(Some(one(map, id)?)),
        None => Some(None),
    }
}

/// The mapped roles of a list, or `None` when it named some and none of them is mapped.
fn list(map: &Map, ids: &[Id]) -> Option<Vec<Id>> {
    let out: Vec<Id> = ids.iter().filter_map(|id| one(map, id)).collect();
    (ids.is_empty() || !out.is_empty()).then_some(out)
}

fn all<T>(items: &[T], f: impl Fn(&T) -> Option<T>) -> Option<Vec<T>> {
    items.iter().map(f).collect()
}

impl Automation {
    /// The automation with every role it names as `map` names it. A list keeps the roles that are
    /// mapped; a role named on its own that isn't mapped, or a list that loses every role it
    /// named, leaves `None`: the automation would mean something else without it.
    pub fn map_roles(&self, map: &Map) -> Option<Automation> {
        let Automation {
            name,
            enabled,
            avatar,
            tz,
            trigger,
            conditions,
            actions,
            options,
            kit,
        } = self;
        Some(Automation {
            name: name.clone(),
            enabled: *enabled,
            avatar: avatar.clone(),
            tz: tz.clone(),
            trigger: trigger_roles(map, trigger)?,
            conditions: all(conditions, |c| condition_roles(map, c))?,
            actions: all(actions, |x| action_roles(map, x))?,
            options: *options,
            kit: match kit {
                Some(k) => Some(kit_roles(map, k)?),
                None => None,
            },
        })
    }
}

fn trigger_roles(map: &Map, t: &Trigger) -> Option<Trigger> {
    match t {
        Trigger::RoleAdded { roles } => Some(Trigger::RoleAdded {
            roles: list(map, roles)?,
        }),
        Trigger::RoleRemoved { roles } => Some(Trigger::RoleRemoved {
            roles: list(map, roles)?,
        }),
        Trigger::Command {
            name,
            description,
            args,
            channels,
        } => Some(Trigger::Command {
            name: name.clone(),
            description: description.clone(),
            args: all(args, |a| arg_roles(map, a))?,
            channels: channels.clone(),
        }),
        Trigger::MessageSent { .. }
        | Trigger::MessageEdited { .. }
        | Trigger::MessageDeleted { .. }
        | Trigger::ReactionAdded { .. }
        | Trigger::ReactionRemoved { .. }
        | Trigger::MemberJoined { .. }
        | Trigger::MemberAdmitted
        | Trigger::MemberLeft { .. }
        | Trigger::ProfileUpdated
        | Trigger::VoiceJoined { .. }
        | Trigger::VoiceLeft { .. }
        | Trigger::Schedule { .. }
        | Trigger::Component { .. }
        | Trigger::CounterReached { .. }
        | Trigger::JoinRate { .. }
        | Trigger::StaffActionRate { .. }
        | Trigger::AuditEntry { .. }
        | Trigger::ReportFiled
        | Trigger::FeedItem { .. } => Some(t.clone()),
    }
}

fn arg_roles(map: &Map, a: &Arg) -> Option<Arg> {
    let Arg {
        name,
        required,
        kind,
    } = a;
    let kind = match kind {
        ArgKind::Choice { options } => ArgKind::Choice {
            options: all(options, |o| {
                let ArgOption { label, role } = o;
                Some(ArgOption {
                    label: label.clone(),
                    role: maybe(map, role)?,
                })
            })?,
        },
        ArgKind::Text { .. } | ArgKind::Member | ArgKind::Channel | ArgKind::Number { .. } => {
            kind.clone()
        }
    };
    Some(Arg {
        name: name.clone(),
        required: *required,
        kind,
    })
}

fn condition_roles(map: &Map, c: &Condition) -> Option<Condition> {
    match c {
        Condition::HasRole { roles } => Some(Condition::HasRole {
            roles: list(map, roles)?,
        }),
        Condition::LacksRole { roles } => Some(Condition::LacksRole {
            roles: list(map, roles)?,
        }),
        Condition::Any { of } => Some(Condition::Any {
            of: all(of, |c| condition_roles(map, c))?,
        }),
        Condition::Not { of } => Some(Condition::Not {
            of: Box::new(condition_roles(map, of)?),
        }),
        Condition::Channel { .. }
        | Condition::HasPerm { .. }
        | Condition::IsStaff
        | Condition::AccountAge { .. }
        | Condition::MemberTime { .. }
        | Condition::Pending
        | Condition::AuthorKind { .. }
        | Condition::HasAttachment { .. }
        | Condition::HasPoll
        | Condition::IsReply
        | Condition::InThread
        | Condition::Keywords { .. }
        | Condition::Regex { .. }
        | Condition::Links { .. }
        | Condition::Mentions { .. }
        | Condition::Caps { .. }
        | Condition::Emoji { .. }
        | Condition::Lines { .. }
        | Condition::Length { .. }
        | Condition::Rate { .. }
        | Condition::Duplicates { .. }
        | Condition::Name { .. }
        | Condition::TimeWindow { .. }
        | Condition::Cooldown { .. }
        | Condition::Counter { .. }
        | Condition::Reactions { .. }
        | Condition::Chance { .. } => Some(c.clone()),
    }
}

fn role_ref(map: &Map, role: &RoleRef) -> Option<RoleRef> {
    match role {
        RoleRef::Id(id) => Some(RoleRef::Id(one(map, id)?)),
        RoleRef::Arg { .. } => Some(role.clone()),
    }
}

fn component_roles(map: &Map, c: &Component) -> Option<Component> {
    match c {
        Component::Button {
            cid,
            label,
            emoji,
            style,
            press,
        } => Some(Component::Button {
            cid: cid.clone(),
            label: label.clone(),
            emoji: emoji.clone(),
            style: *style,
            press: match press {
                Press::Role { role } => Press::Role {
                    role: one(map, role)?,
                },
                Press::Run | Press::Link { .. } | Press::Jump { .. } | Press::Moderation { .. } => {
                    press.clone()
                }
            },
        }),
        Component::Select {
            cid,
            placeholder,
            min,
            max,
            options,
        } => Some(Component::Select {
            cid: cid.clone(),
            placeholder: placeholder.clone(),
            min: *min,
            max: *max,
            options: all(options, |o| {
                let SelectOption {
                    value,
                    label,
                    emoji,
                    description,
                    role,
                } = o;
                Some(SelectOption {
                    value: value.clone(),
                    label: label.clone(),
                    emoji: emoji.clone(),
                    description: description.clone(),
                    role: maybe(map, role)?,
                })
            })?,
        }),
    }
}

fn kind_roles(map: &Map, kind: &ActionKind) -> Option<ActionKind> {
    match kind {
        ActionKind::AddRole { role, for_seconds } => Some(ActionKind::AddRole {
            role: role_ref(map, role)?,
            for_seconds: *for_seconds,
        }),
        ActionKind::RemoveRole { role } => Some(ActionKind::RemoveRole {
            role: role_ref(map, role)?,
        }),
        ActionKind::ToggleRole { role } => Some(ActionKind::ToggleRole {
            role: role_ref(map, role)?,
        }),
        ActionKind::SendMessage {
            channel,
            text,
            embed,
            components,
            ping,
        } => Some(ActionKind::SendMessage {
            channel: channel.clone(),
            text: text.clone(),
            embed: embed.clone(),
            components: all(components, |row| all(row, |c| component_roles(map, c)))?,
            ping: *ping,
        }),
        ActionKind::Block { .. }
        | ActionKind::DeleteMessage
        | ActionKind::Timeout { .. }
        | ActionKind::Kick
        | ActionKind::Ban { .. }
        | ActionKind::Hold { .. }
        | ActionKind::Quarantine { .. }
        | ActionKind::StripRoles
        | ActionKind::CounterAdd { .. }
        | ActionKind::CounterSet { .. }
        | ActionKind::Notify { .. }
        | ActionKind::Reply { .. }
        | ActionKind::React { .. }
        | ActionKind::StartThread { .. }
        | ActionKind::Pin
        | ActionKind::Log { .. }
        | ActionKind::Alert { .. }
        | ActionKind::LockChannel { .. }
        | ActionKind::UnlockChannel { .. }
        | ActionKind::Slowmode { .. }
        | ActionKind::PauseJoins { .. }
        | ActionKind::RequireApproval { .. }
        | ActionKind::RenameChannel { .. }
        | ActionKind::DeleteOlder { .. }
        | ActionKind::WebhookOut { .. }
        | ActionKind::Report { .. }
        | ActionKind::PostPanel { .. }
        | ActionKind::OpenTicket
        | ActionKind::CreateRoom
        | ActionKind::Repost
        | ActionKind::Sticky
        | ActionKind::PostGiveaway => Some(kind.clone()),
    }
}

fn action_roles(map: &Map, x: &Action) -> Option<Action> {
    let Action {
        aid,
        after,
        after_post,
        kind,
    } = x;
    Some(Action {
        aid: aid.clone(),
        after: *after,
        after_post: *after_post,
        kind: kind_roles(map, kind)?,
    })
}

fn kit_roles(map: &Map, k: &Kit) -> Option<Kit> {
    match k {
        Kit::RolePanel { mode, roles, style } => {
            let kept: Vec<PanelRole> = roles
                .iter()
                .filter_map(|r| {
                    let PanelRole {
                        role,
                        label,
                        emoji,
                        may_give,
                    } = r;
                    Some(PanelRole {
                        role: one(map, role)?,
                        label: label.clone(),
                        emoji: emoji.clone(),
                        may_give: *may_give,
                    })
                })
                .collect();
            let lost = !roles.is_empty() && kept.is_empty();
            (!lost).then_some(Kit::RolePanel {
                mode: *mode,
                roles: kept,
                style: *style,
            })
        }
        Kit::Tickets {
            category,
            staff_roles,
            name,
            max_open_per_member,
            intro,
            close_after_days,
        } => Some(Kit::Tickets {
            category: category.clone(),
            staff_roles: list(map, staff_roles)?,
            name: name.clone(),
            max_open_per_member: *max_open_per_member,
            intro: intro.clone(),
            close_after_days: *close_after_days,
        }),
        Kit::Giveaway {
            prize,
            winners,
            ends_at,
            requirements,
            channel,
        } => Some(Kit::Giveaway {
            prize: prize.clone(),
            winners: *winners,
            ends_at: *ends_at,
            requirements: all(requirements, |c| condition_roles(map, c))?,
            channel: channel.clone(),
        }),
        Kit::Starboard { .. } | Kit::Sticky { .. } | Kit::Rooms { .. } => Some(k.clone()),
    }
}

#[cfg(test)]
mod tests {
    use crate::model::Automation;
    use crate::model::Id;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<Id, Id> {
        pairs
            .iter()
            .map(|(a, b)| (Id::from(*a), Id::from(*b)))
            .collect()
    }

    fn mapped(body: Value, pairs: &[(&str, &str)]) -> Option<Value> {
        let a: Automation = serde_json::from_value(body).expect("automation");
        a.map_roles(&map(pairs))
            .map(|a| serde_json::to_value(a).expect("json"))
    }

    fn notify() -> Value {
        json!({"aid": "n", "type": "notify", "text": "hi"})
    }

    #[test]
    fn every_role_an_automation_names_is_mapped() {
        let body = json!({
            "name": "All of it",
            "trigger": {"type": "command", "name": "pick", "args": [
                {"name": "which", "type": "choice", "options": [
                    {"label": "Art", "role": "a1"}, {"label": "None"}
                ]}
            ]},
            "conditions": [
                {"type": "has_role", "roles": ["a1", "gone"]},
                {"type": "any", "of": [{"type": "lacks_role", "roles": ["m1"]}]},
                {"type": "not", "of": {"type": "has_role", "roles": ["m1"]}}
            ],
            "actions": [
                {"aid": "a", "type": "add_role", "role": "a1", "for_seconds": 60},
                {"aid": "b", "type": "remove_role", "role": {"arg": "which"}},
                {"aid": "c", "type": "toggle_role", "role": "m1"},
                {"aid": "d", "type": "send_message", "text": "Pick", "components": [[
                    {"type": "button", "cid": "b1", "label": "Art", "do": "role", "role": "a1"},
                    {"type": "button", "cid": "b2", "label": "Go", "do": "jump", "channel": "c1"}
                ], [
                    {"type": "select", "cid": "s1", "options": [
                        {"value": "m", "label": "Member", "role": "m1"},
                        {"value": "x", "label": "Nothing"}
                    ]}
                ]]}
            ],
            "kit": {"kit": "role_panel", "mode": {"kind": "toggle"}, "roles": [
                {"role": "a1", "label": "Art"}, {"role": "gone", "label": "Gone"}
            ]}
        });
        let out = mapped(body, &[("a1", "A2"), ("m1", "M2")]).expect("carried");
        assert_eq!(
            out["trigger"]["args"][0]["options"],
            json!([{"label": "Art", "role": "A2"}, {"label": "None"}])
        );
        assert_eq!(out["conditions"][0]["roles"], json!(["A2"]));
        assert_eq!(out["conditions"][1]["of"][0]["roles"], json!(["M2"]));
        assert_eq!(out["conditions"][2]["of"]["roles"], json!(["M2"]));
        assert_eq!(out["actions"][0]["role"], json!("A2"));
        assert_eq!(out["actions"][0]["for_seconds"], json!(60));
        assert_eq!(out["actions"][1]["role"], json!({"arg": "which"}));
        assert_eq!(out["actions"][2]["role"], json!("M2"));
        let rows = &out["actions"][3]["components"];
        assert_eq!(rows[0][0]["role"], json!("A2"));
        assert_eq!(rows[0][1]["channel"], json!("c1"));
        assert_eq!(rows[1][0]["options"][0]["role"], json!("M2"));
        assert_eq!(rows[1][0]["options"][1].get("role"), None);
        assert_eq!(out["kit"]["roles"], json!([{"role": "A2", "label": "Art"}]));
        assert_eq!(out["name"], json!("All of it"));
    }

    #[test]
    fn a_role_named_on_its_own_that_is_not_mapped_carries_nothing() {
        let with = |action: Value| json!({"name": "x", "trigger": {"type": "member_admitted"}, "actions": [action]});
        assert!(
            mapped(
                with(json!({"aid": "a", "type": "add_role", "role": "gone"})),
                &[]
            )
            .is_none()
        );
        assert!(
            mapped(
                with(
                    json!({"aid": "a", "type": "send_message", "text": "t", "components": [[
                        {"type": "button", "cid": "b", "label": "B", "do": "role", "role": "gone"}
                    ]]})
                ),
                &[]
            )
            .is_none()
        );
        let choice = json!({"name": "x", "trigger": {"type": "command", "name": "c", "args": [
            {"name": "w", "type": "choice", "options": [{"label": "L", "role": "gone"}]}
        ]}, "actions": [notify()]});
        assert!(mapped(choice, &[]).is_none());
    }

    #[test]
    fn a_list_that_loses_every_role_carries_nothing() {
        let trigger = json!({"name": "x", "trigger": {"type": "role_added", "roles": ["gone"]}, "actions": [notify()]});
        assert!(mapped(trigger, &[]).is_none());
        let any = json!({"name": "x", "trigger": {"type": "role_added"}, "actions": [notify()]});
        assert_eq!(
            mapped(any, &[]).expect("any role")["trigger"],
            json!({"type": "role_added", "roles": []})
        );
        let lacks = json!({"name": "x", "trigger": {"type": "member_admitted"},
            "conditions": [{"type": "lacks_role", "roles": ["gone"]}], "actions": [notify()]});
        assert!(mapped(lacks, &[]).is_none());
        let staff = json!({"name": "x", "trigger": {"type": "component", "panel": "t"},
            "actions": [{"aid": "a", "type": "open_ticket"}],
            "kit": {"kit": "tickets", "category": "k", "staff_roles": ["s1", "gone"], "name": "t",
                "max_open_per_member": 1, "close_after_days": 1}});
        assert_eq!(
            mapped(staff.clone(), &[("s1", "S2")]).expect("kept")["kit"]["staff_roles"],
            json!(["S2"])
        );
        assert!(mapped(staff, &[]).is_none());
        let panel = json!({"name": "x", "trigger": {"type": "component", "panel": "p"},
            "actions": [{"aid": "a", "type": "post_panel", "channel": "c"}],
            "kit": {"kit": "role_panel", "mode": {"kind": "toggle"}, "roles": [{"role": "gone", "label": "G"}]}});
        assert!(mapped(panel, &[]).is_none());
    }

    #[test]
    fn an_automation_without_roles_is_carried_as_it_is() {
        let body = json!({"name": "Hi", "enabled": false, "trigger": {"type": "message_sent", "channels": {"only": [{"channel": "c1"}]}},
            "conditions": [{"type": "keywords", "list": ["hi"]}],
            "actions": [{"aid": "a", "type": "reply", "text": "hello"}],
            "options": {"locked": true}});
        let a: Automation = serde_json::from_value(body).expect("automation");
        assert_eq!(a.map_roles(&BTreeMap::new()), Some(a.clone()));
    }
}
