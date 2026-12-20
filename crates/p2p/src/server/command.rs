//! One server command is resolved against the latest admitted state under the room lock.
//! A refusal emits nothing. Signing and storage use the same path for every accepted change.
use crate::{
    acl::{js::Content, rules, switches},
    proto::{bytes::trim, canonical::int_of, registers},
};
use rchat_content::timers::valid_setting;
use rchat_place::voice::{USER_LIMIT_MAX, user_limit_ok};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

use super::emit;

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    rules: Option<i64>,
    perms: u32,
    owner: bool,
    #[serde(default)]
    joined: bool,
    admins: bool,
    name_max: usize,
    voice_max: Option<i64>,
    /// Only the register and, for a channel command, the channel being changed.
    current: Option<Content>,
    channel: Option<Content>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum GuestAction {
    Pause,
    Mute,
    Unmute,
    Disconnect,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Command {
    Guest {
        g: String,
        action: GuestAction,
        now: i64,
    },
    SetName {
        name: String,
        color: Option<i64>,
    },
    SetHistory {
        history: String,
    },
    SetSystem {
        system: Content,
    },
    SetStore {
        on: bool,
        earlier: bool,
    },
    SetMemberList {
        change: Content,
    },
    SetColors {
        change: Content,
    },
    SetFeatures {
        change: Content,
    },
    SetChannelFeatures {
        ch: String,
        change: Content,
    },
    SetAnnouncement {
        ch: String,
        change: Content,
    },
    SetChannelIntake {
        ch: String,
        change: Content,
    },
    SetFileKeep {
        keep: Value,
    },
    SetVisitors {
        change: Content,
    },
    SetAutomationsPaused {
        paused: bool,
    },
    SetRoleMemory {
        memory: bool,
    },
    AddChannel(NewChannel),
    EditChannel {
        ch: String,
        patch: Content,
        via: Option<Content>,
    },
}

#[derive(Serialize, Debug, PartialEq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    Permission,
    UnknownGuest,
    GuestTimeout,
    GuestKick,
    FileKeep,
    VisitorsFull,
    Announcement,
    Intake,
    Features,
    UnknownChannel,
    TextOnly,
    Timer,
    VoiceOnly,
    VoiceLimit { max: i64 },
}

#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Write {
    pub kind: &'static str,
    pub body: Value,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct NewChannel {
    pub id: String,
    name: String,
    kind: String,
    pos: i64,
    pub restrict: bool,
    forums: bool,
}

impl NewChannel {
    pub fn write(self, max: usize) -> Result<Write, Refusal> {
        if self.kind == "forum" && !self.forums {
            return Err(Refusal::Permission);
        }
        let name = trim(&self.name).chars().take(max).collect::<String>();
        let mut body = json!({"id":self.id,"name":name,"kind":self.kind,"pos":self.pos});
        if self.restrict {
            body["restrict_view"] = true.into();
        }
        Ok(Write {
            kind: "channel",
            body,
        })
    }
}

fn fields(src: &Content, keep: &[&str]) -> Content {
    keep.iter()
        .filter_map(|k| src.get(*k).map(|v| ((*k).into(), v.clone())))
        .collect()
}

// Unlike extensible registers, settings and channels are rewritten from known fields only.
// An oversize extension planted by another author must not block our next write.
pub(super) fn known_channel(channel: &Content) -> Content {
    fields(
        channel,
        &[
            "name",
            "kind",
            "pos",
            "topic",
            "gone",
            "restrict_view",
            "restrict_send",
            "sensitive",
            "text_only",
            "slow",
        ],
    )
}

fn settings(src: &Content) -> Content {
    let mut out = fields(src, &["name", "color", "history"]);
    if let Some(system) = src.get("system").and_then(Value::as_object) {
        out.insert(
            "system".into(),
            fields(system, &["ch", "join", "leave"]).into(),
        );
    }
    out
}

fn features(mut old: Content, change: Content) -> Result<Value, Refusal> {
    let mut sw = switches::resolved_choices(Some(&old)).unwrap_or_default();
    let c = Content::from_iter([("sw".into(), Value::Object(change))]);
    let change = switches::switch_map(Some(&c)).ok_or(Refusal::Features)?;
    sw.extend(change.clone());
    if sw.len() > switches::SWITCHES_MAX {
        old.insert("sw_delta".into(), true.into());
        sw = change;
    }
    old.insert("sw".into(), sw.into());
    Ok(old.into())
}

fn member_list(mut out: Content, change: Content) -> Value {
    if let Some(id) = change.get("channel").and_then(Value::as_str) {
        let mut hidden = out
            .get("ch_hide")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if change.get("hide") == Some(&Value::Bool(true)) {
            hidden.insert(id.to_owned(), true.into());
        } else {
            hidden.remove(id);
        }
        out.insert("ch_hide".into(), hidden.into());
    } else if let Some(roles) = change.get("roles") {
        if let Some(list) = roles.as_array() {
            let mut seen = BTreeSet::new();
            let kept: Vec<_> = list
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| seen.insert(*id))
                .take(250)
                .collect();
            out.insert("allow_roles".into(), json!(kept));
        } else {
            out.remove("allow_roles");
        }
    } else {
        out.extend(fields(&change, &["hide"]));
    }
    out.into()
}

impl Facts {
    fn channel(&self) -> Option<&Content> {
        self.channel
            .as_ref()
            .filter(|c| c.get("gone") != Some(&Value::Bool(true)))
    }
    fn name(&self, name: &str) -> Value {
        trim(name)
            .chars()
            .take(self.name_max)
            .collect::<String>()
            .into()
    }
    fn edit(&self, id: String, mut patch: Content, via: Option<Content>) -> Result<Value, Refusal> {
        let channel = self.channel().ok_or(Refusal::UnknownChannel)?;
        let kind = channel
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("text");
        let text = rules::text_only_rules(self.rules) && kind == "text";
        if patch.contains_key("disappear_seconds") && self.perms & rules::CHANNELS == 0 {
            return Err(Refusal::Permission);
        }
        if patch.contains_key("text_only") && !text {
            return Err(Refusal::TextOnly);
        }
        if let Some(timer) = patch.get("disappear_seconds")
            && (kind == "voice" || !timer.as_f64().is_some_and(valid_setting))
        {
            return Err(Refusal::Timer);
        }
        if let Some(limit) = patch.get("userLimit") {
            if kind != "voice" {
                return Err(Refusal::VoiceOnly);
            }
            let max = self.voice_max.unwrap_or(USER_LIMIT_MAX).min(USER_LIMIT_MAX);
            if !int_of(limit).is_some_and(|n| user_limit_ok(n, max)) {
                return Err(Refusal::VoiceLimit { max });
            }
        }
        // A rename must not cast another vote on independent timer and user-limit registers.
        let mut out = known_channel(channel);
        if let Some(name) = patch.get("name").and_then(Value::as_str) {
            patch.insert("name".into(), self.name(name));
        }
        out.extend(patch);
        out.insert("id".into(), id.into());
        if out.get("topic").and_then(Value::as_str) == Some("") {
            out.remove("topic");
        }
        for k in ["restrict_view", "restrict_send", "sensitive", "text_only"] {
            if out.get(k) != Some(&Value::Bool(true)) || (k == "text_only" && !text) {
                out.remove(k);
            }
        }
        if out.get("slow").and_then(int_of).is_none_or(|n| n <= 0) {
            out.remove("slow");
        }
        if let Some(via) = via {
            out.insert("via".into(), via.into());
        }
        Ok(out.into())
    }
}

impl Command {
    pub fn resolve(self, mut facts: Facts) -> Result<Write, Refusal> {
        use Command::*;
        let can = |bits: u32| facts.perms & bits != 0;
        let manager = facts.owner || can(rules::automation_manager_bits(facts.rules));
        let allowed = match &self {
            Guest { g, action, .. } => {
                if !registers::is_guest_id(Some(&Value::String(g.clone()))) {
                    return Err(Refusal::UnknownGuest);
                }
                let (bit, refusal) = match action {
                    GuestAction::Disconnect => (rules::KICK, Refusal::GuestKick),
                    _ => (rules::TIMEOUT, Refusal::GuestTimeout),
                };
                if !facts.joined || !(facts.owner || can(bit)) {
                    return Err(refusal);
                }
                true
            }
            SetChannelIntake { .. } | SetAnnouncement { .. } => {
                can(rules::CHANNELS)
                    && facts
                        .channel()
                        .is_some_and(|c| c.get("kind").and_then(Value::as_str) != Some("voice"))
            }
            SetChannelFeatures { .. } => can(rules::CHANNELS) && facts.channel().is_some(),
            SetAutomationsPaused { .. } => manager,
            SetRoleMemory { .. } => manager && (facts.owner || facts.admins),
            AddChannel(_) => true,
            // The evaluator decides these writes in the event's causal state.
            SetName { .. } | SetHistory { .. } | SetSystem { .. } | EditChannel { .. } => true,
            _ => can(rules::SERVER),
        };
        if !allowed {
            return Err(Refusal::Permission);
        }
        let mut old = facts.current.take().unwrap_or_default();
        let (kind, body) = match self {
            Guest { g, action, now } => {
                let (field, until) = match action {
                    GuestAction::Pause => ("chat_until", now.saturating_add(600_000)),
                    GuestAction::Mute => ("muted_until", now.saturating_add(86_400_000)),
                    GuestAction::Unmute => ("muted_until", 0),
                    GuestAction::Disconnect => ("voice_until", now.saturating_add(600_000)),
                };
                old.insert("g".into(), g.into());
                old.insert(field.into(), until.into());
                ("guest_mod", old.into())
            }
            SetName { name, color } => {
                let mut next = settings(&old);
                next.insert("name".into(), facts.name(&name));
                if let Some(color) = color {
                    next.insert("color".into(), color.into());
                }
                ("settings", next.into())
            }
            SetHistory { history } => {
                let mut next = settings(&old);
                next.insert("history".into(), history.into());
                ("settings", next.into())
            }
            SetSystem { system } => {
                let mut next = settings(&old);
                next.insert("system".into(), system.into());
                ("settings", next.into())
            }
            SetStore { on, earlier } => ("store", emit::store(old.into(), on, earlier)),
            SetMemberList { change } => ("member_list", member_list(old, change)),
            SetColors { change } => {
                old.extend(fields(&change, &["banner", "name"]));
                ("colors", old.into())
            }
            SetFeatures { change } => ("features", features(old, change)?),
            SetChannelFeatures { ch, change } => {
                let mut next = features(old, change)?;
                next["ch"] = ch.into();
                ("chfeatures", next)
            }
            SetAnnouncement { ch, change } => {
                let c = registers::announcement_content(Some(&old), &ch, &change);
                if !registers::valid_announcement(&c) {
                    return Err(Refusal::Announcement);
                }
                ("annc", c.into())
            }
            SetChannelIntake { ch, change } => {
                let c = registers::intake_content(Some(&old), &ch, &change);
                if !registers::valid_intake(&c) {
                    return Err(Refusal::Intake);
                }
                ("intake", c.into())
            }
            SetFileKeep { keep } => {
                if !int_of(&keep).is_some_and(crate::files::valid_keep) {
                    return Err(Refusal::FileKeep);
                }
                old.insert("keep".into(), keep);
                ("files", old.into())
            }
            SetVisitors { change } => (
                "visitors",
                registers::visitors_content(Some(&old), &change)
                    .ok_or(Refusal::VisitorsFull)?
                    .into(),
            ),
            SetAutomationsPaused { paused } => {
                old.insert("paused".into(), paused.into());
                ("auto_state", old.into())
            }
            SetRoleMemory { memory } => {
                old.insert("memory".into(), memory.into());
                ("auto_state", old.into())
            }
            AddChannel(channel) => return channel.write(facts.name_max),
            EditChannel { ch, patch, via } => ("channel", facts.edit(ch, patch, via)?),
        };
        Ok(Write { kind, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The browser worker protocol comes from the exact Rust inputs and
    // output of serverCommand. No schema code ships in the WebAssembly.
    #[test]
    fn command_schema() {
        use crate::server::{layout, permissions, roles};

        fn schema<T: schemars::JsonSchema>() -> schemars::schema::Schema {
            let mut settings = schemars::r#gen::SchemaSettings::draft07();
            settings.inline_subschemas = true;
            settings.into_generator().subschema_for::<T>()
        }
        let expected = json!({
            "LayoutCommand": schema::<layout::Change>(),
            "LayoutFacts": schema::<layout::Layout>(),
            "LayoutResolution": schema::<Result<Vec<Write>, layout::Refusal>>(),
            "PermissionCommand": schema::<permissions::Action>(),
            "PermissionFacts": schema::<permissions::Facts>(),
            "PermissionResolution": schema::<Result<Vec<Write>, permissions::Refusal>>(),
            "RoleCommand": schema::<roles::Change>(),
            "RoleFacts": schema::<roles::Facts>(),
            "ServerCommand": schema::<Command>(),
            "ServerFacts": schema::<Facts>(),
            "ServerResolution": schema::<Result<Write, Refusal>>(),
        });
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/p2p/server_command.json");
        let saved = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
        if saved.as_ref() == Some(&expected) {
            return;
        }
        if std::env::var_os("UPDATE_FIXTURES").is_some() {
            std::fs::write(
                &path,
                serde_json::to_string_pretty(&expected).unwrap() + "\n",
            )
            .unwrap();
            return;
        }
        panic!(
            "Run UPDATE_FIXTURES=1 cargo test -p rchat-p2p --lib command_schema, \
             format assets/p2p/server_command.json and run bun scripts/p2p_bindings.ts"
        );
    }

    fn resolve(cmd: Value, perms: u32, current: Value, channel: Value) -> Result<Write, Refusal> {
        serde_json::from_value::<Command>(cmd)
            .unwrap()
            .resolve(Facts {
                rules: Some(6),
                perms,
                owner: false,
                joined: true,
                admins: false,
                name_max: 5,
                voice_max: Some(12),
                current: current.as_object().cloned(),
                channel: channel.as_object().cloned(),
            })
    }

    #[test]
    fn guest_actions_preserve_other_moderation_and_require_the_specific_permission() {
        let cmd = json!({"op":"guest","g":"abcdef0123456789","action":"disconnect","now":100});
        let old = json!({"muted_until":5000,"extra":1});
        assert_eq!(
            resolve(cmd.clone(), rules::TIMEOUT, old.clone(), Value::Null).unwrap_err(),
            Refusal::GuestKick
        );
        let out = resolve(cmd, rules::KICK, old, Value::Null).unwrap();
        assert_eq!(out.kind, "guest_mod");
        assert_eq!(
            out.body,
            json!({"g":"abcdef0123456789","voice_until":600100,"muted_until":5000,"extra":1})
        );
    }

    #[test]
    fn settings_hide_unknown_fields_but_extensible_registers_keep_them() {
        let old = json!({"name":"old","x":true,"system":{"ch":"a","x":123}});
        let next = resolve(
            json!({"op":"setName","name":" 🌿 River "}),
            rules::ALL,
            old,
            Value::Null,
        )
        .unwrap();
        assert_eq!(next.kind, "settings");
        assert_eq!(next.body, json!({"name":"🌿 Riv","system":{"ch":"a"}}));
        let old = json!({"earlier":true,"x":true});
        let cmd = json!({"op":"setStore","on":false,"earlier":true});
        assert_eq!(
            resolve(cmd.clone(), 0, old.clone(), Value::Null).unwrap_err(),
            Refusal::Permission
        );
        let next = resolve(cmd, rules::SERVER, old, Value::Null).unwrap();
        assert_eq!(next.body, json!({"on":false,"x":true}));
    }
    #[test]
    fn edits_require_the_current_channel_and_do_not_reapply_old_timers() {
        let old = json!({"name":"Before","kind":"text","disappear_seconds":300,"slow":2,"topic":"a","x":123});
        let cmd = json!({"op":"editChannel","ch":"x","patch":{"name":" Now ","topic":"","slow":0}});
        assert_eq!(
            resolve(cmd.clone(), rules::ALL, Value::Null, Value::Null).unwrap_err(),
            Refusal::UnknownChannel
        );
        let next = resolve(cmd, rules::ALL, Value::Null, old.clone()).unwrap();
        assert_eq!(next.body, json!({"name":"Now","id":"x","kind":"text"}));
        let timer = json!({"op":"editChannel","ch":"x","patch":{"disappear_seconds":300}});
        assert_eq!(
            resolve(timer.clone(), 0, Value::Null, old).unwrap_err(),
            Refusal::Permission
        );
        let voice = json!({"kind":"voice"});
        assert_eq!(
            resolve(timer, rules::ALL, Value::Null, voice.clone()).unwrap_err(),
            Refusal::Timer
        );
        let limit = json!({"op":"editChannel","ch":"x","patch":{"userLimit":13}});
        assert_eq!(
            resolve(limit, rules::ALL, Value::Null, voice).unwrap_err(),
            Refusal::VoiceLimit { max: 12 }
        );
    }
    #[test]
    fn a_channel_write_rechecks_its_target_and_keeps_future_choices() {
        let cmd = json!({"op":"setChannelFeatures","ch":"c","change":{"chat":true}});
        let old = json!({"sw":{"future":false}});
        for ch in [Value::Null, json!({"gone":true})] {
            assert_eq!(
                resolve(cmd.clone(), rules::ALL, old.clone(), ch).unwrap_err(),
                Refusal::Permission
            );
        }
        let next = resolve(cmd, rules::CHANNELS, old, json!({"kind":"voice"})).unwrap();
        assert_eq!(
            next.body,
            json!({"ch":"c","sw":{"future":false,"chat":true}})
        );
        let sw: Content = (0..switches::SWITCHES_MAX)
            .map(|i| (format!("flag{i}"), json!(true)))
            .collect();
        let next = resolve(
            json!({"op":"setFeatures","change":{"chat":false}}),
            rules::SERVER,
            json!({"sw":sw}),
            Value::Null,
        )
        .unwrap();
        assert_eq!(next.body, json!({"sw_delta":true,"sw":{"chat":false}}));
    }

    #[test]
    fn member_list_removals_and_role_changes_preserve_unrelated_channels() {
        let old = json!({"ch_hide":{"a":true,"b":true},"hide":true});
        let cmd = json!({"op":"setMemberList","change":{"channel":"a","hide":false}});
        let next = resolve(cmd, rules::SERVER, old, Value::Null).unwrap();
        assert_eq!(next.body, json!({"ch_hide":{"b":true},"hide":true}));
        let cmd = json!({"op":"setMemberList","change":{"roles":["b","a","b"]}});
        let next = resolve(cmd, rules::SERVER, next.body, Value::Null).unwrap();
        assert_eq!(next.body["allow_roles"], json!(["b", "a"]));
    }
}
