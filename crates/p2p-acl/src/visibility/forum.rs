//! Forum metadata is a projection of the signed records still held on this device.
//! The browser, a restored offline copy and the native bridge all read this projection.

use super::*;
use crate::{
    facts::{ChanFacts, after_role_denies},
    reach::Set,
    rules::{CHANNELS, MESSAGES, channel_perms, perms_q, reads_history},
};

const MAX: i64 = i32::MAX as i64;

fn version(op: &ContentEv) -> Option<i64> {
    match op.field("v") {
        None => Some(0),
        Some(v) => v.as_i64().filter(|v| (0..=MAX).contains(v)),
    }
}

fn moderator(f: &dyn ChanFacts, actor: &str, ch: &str) -> bool {
    f.owner(actor)
        || perms_q(f, actor) & CHANNELS != 0
        || channel_perms(f, actor, ch, None, false) & MESSAGES != 0
}

fn allows_type(kind: &str, config: &Content, has: &Value, is_mod: bool) -> bool {
    config
        .get("types")
        .and_then(Value::as_array)
        .is_some_and(|types| types.iter().any(|t| t == kind))
        && match kind {
            "announcement" => is_mod && (has["text"] == true || has["attachment"] == true),
            "poll" => has["poll"] == true,
            "question" => has["text"] == true,
            "link" => has["link"] == true,
            "media" => has["media"] == true,
            "discussion" => has["text"] == true || has["attachment"] == true,
            _ => false,
        }
}

// A reply is judged against the post below its signed counter. Concurrent
// operations do not retroactively lock replies that predate the lock.
fn open_below(initial: bool, history: &[(i64, bool)], v: i64) -> bool {
    let n = history.partition_point(|(at, _)| *at < v);
    n == 0 && initial || n > 0 && history[n - 1].1
}

impl Vis<'_> {
    fn forum_actor(&self, op: &ContentEv, ch: &str) -> Option<bool> {
        let state = self.state_of(op);
        let f = state.facts(self.ix);
        if !f.mem(&op.a)
            || !can_send(&*f, &op.a, ch, None)
            || f.timeout(&op.a).is_some_and(|end| end > op.ts as f64)
            || f.channel(ch)?.get("kind")? != "forum"
        {
            return None;
        }
        if f.owner(&op.a) {
            return Some(true);
        }
        if !moderator(&*f, &op.a, ch) {
            return Some(false);
        }
        let after = after_role_denies(self.ix, f, &op.a, &|d| {
            self.fe.in_s(d) && self.fe.is_eff_i(d) && self.frontier(op, d)
        });
        Some(moderator(&after.facts, &op.a, ch))
    }

    pub(crate) fn forum_summary(
        &self,
        m: &ContentEv,
        me: Option<&str>,
        bodiless: &Set<Id>,
    ) -> Option<Value> {
        let ch = m.text("ch")?;
        let f = self.v.s.facts(self.ix);
        if f.channel(ch)?.get("kind")? != "forum" || bodiless.contains(&m.id) {
            return None;
        }
        let options = f.forum(ch)?;
        let joined = f
            .setting()
            .is_some_and(|s| s.get("history").is_some_and(|h| h != "shared"));
        let whole = me.is_none_or(|who| reads_history(&*f, who, ch, joined, None));
        let held = |op: &ContentEv| {
            op.text("ch") == Some(ch)
                && !bodiless.contains(&op.id)
                && self.visible(op)
                && (whole || me.is_some_and(|who| self.in_history(op, who)))
        };
        let root = match m.field("thread") {
            Some(Value::String(id)) => match self.v.by_id(id) {
                Some(r) if &*r.t == "msg" && r.field("thread").is_none() => r.as_ref(),
                _ => return Some(Value::Null),
            },
            Some(_) => return Some(Value::Null),
            None => m,
        };
        if !held(root) || !held(m) || me.is_some_and(|who| !can_view(&*f, who, ch, None)) {
            return Some(Value::Null);
        }
        let Some(author_mod) = self.forum_actor(root, ch) else {
            return Some(Value::Null);
        };
        let at_root = self.state_of(root);
        let past = at_root.facts(self.ix);
        let Some(start) = past.forum(ch) else {
            return Some(Value::Null);
        };
        if !author_mod {
            let allowed = match start.get("posting").and_then(Value::as_str) {
                Some("moderators") => false,
                Some("roles") => start
                    .get("post_roles")
                    .and_then(Value::as_array)
                    .is_some_and(|roles| {
                        let held = past.holds(&root.a);
                        roles
                            .iter()
                            .filter_map(Value::as_str)
                            .any(|id| held.contains(id))
                    }),
                _ => true,
            };
            if !allowed {
                return Some(Value::Null);
            }
        }
        let mut votes = HashMap::new();
        for op in self.v.aimed(&m.id) {
            let Some(v) = version(op) else { continue };
            if &*op.t != "vote" || !held(op) || !self.after(m, op) {
                continue;
            }
            if op.a == m.a || self.forum_actor(op, ch).is_none() {
                continue;
            }
            let stamp = (v, op.ts, op.id.as_ref());
            if let Some(value @ -1..=1) = op.field("val").and_then(Value::as_i64)
                && votes.get(&op.a).is_none_or(|(old, _)| *old < stamp)
            {
                votes.insert(&op.a, (stamp, value));
            }
        }
        let mut ups = 0;
        let mut downs = 0;
        let mut mine = 0;
        let mut next = 1;
        let mode = options
            .get("votes")
            .and_then(Value::as_str)
            .unwrap_or("off");
        for (who, ((v, _, _), value)) in votes {
            let value = if mode == "off" || (mode == "up" && value < 0) {
                0
            } else {
                value
            };
            ups += i64::from(value == 1);
            downs += i64::from(value == -1);
            if me == Some(who) {
                mine = value;
                next = (v + 1).min(MAX);
            }
        }
        let mut data = json!({"votes":{"ups":ups,"downs":downs,"mine":mine,"next":next}});
        // The compact record contains presence flags only, never message text.
        let has = json!({
            "text":root.field("forum_text").and_then(Value::as_bool).unwrap_or(true),
            "link":root.on("forum_link"),
            "media":root.on("forum_media"),
            "attachment":root.on("forum_attachment"),
            "poll":root.on("poll"),
        });
        let ptype = root
            .text("ptype")
            .or_else(|| start.get("default_type").and_then(Value::as_str))
            .unwrap_or("discussion");
        let mut tags = vec![];
        if let Some(ids) = root
            .field("tags")
            .and_then(Value::as_array)
            .filter(|ids| ids.len() <= 5)
            && let Some(available) = start.get("tags").and_then(Value::as_array)
        {
            for id in ids {
                if id.is_string()
                    && !tags.contains(id)
                    && available
                        .iter()
                        .any(|t| t["id"] == *id && (author_mod || t["mod"] != true))
                {
                    tags.push(id.clone());
                }
            }
        }
        if !allows_type(ptype, &start, &has, author_mod)
            || tags.is_empty() && start.get("require_tag") == Some(&Value::Bool(true))
        {
            return Some(Value::Null);
        }
        let closed =
            ptype == "announcement" && root.field("allow_replies") == Some(&Value::Bool(false));
        let title = root
            .text("title")
            .map(str::trim)
            .filter(|s| {
                !s.is_empty() && s.chars().count() <= 150 && !s.chars().any(char::is_control)
            })
            .unwrap_or("Untitled post");
        let mut state = json!({
            "author": &*root.a,"title":title,"ptype":ptype,"tags":tags,
            "answer":null,"pin":null,"faq":null,"wiki":false,"locked":false,"archived":false,
            "closed":if closed {json!({"by":&*root.a})}else{Value::Null},
            "slow":start.get("reply_slowmode").and_then(Value::as_i64).unwrap_or(0)
        });
        let mut edits = vec![];
        for op in self.v.aimed(&root.id) {
            if !matches!(&*op.t, "fpost" | "wedit" | "edit") || !held(op) || !self.after(root, op) {
                continue;
            }
            let Some(v) = version(op) else { continue };
            let Some(is_mod) = self.forum_actor(op, ch) else {
                continue;
            };
            edits.push(((v, op.ts, op.id.as_ref()), op, is_mod));
        }
        edits.sort_by_key(|(stamp, ..)| *stamp);
        let mut seen = vec![];
        let mut highest = 0;
        let mut history = vec![];
        let mut wiki_edit = None;
        let mut editor = None;
        let reply = |key: &str| {
            self.v
                .by_id(key)
                .filter(|r| &*r.t == "msg" && r.text("thread") == Some(&*root.id) && held(r))
        };
        for group in edits.chunk_by(|a, b| a.0.0 == b.0.0) {
            let before = state.clone();
            for &((v, _, id), op, is_mod) in group {
                let at = self.state_of(op);
                let facts = at.facts(self.ix);
                let author = op.a == root.a;
                if &*op.t == "fpost" {
                    if !author && !is_mod {
                        continue;
                    }
                    let Some(fields) = op.field("f").and_then(Value::as_object) else {
                        continue;
                    };
                    let Some(config) = facts.forum(ch) else {
                        continue;
                    };
                    if !apply(
                        &mut state,
                        &before,
                        fields,
                        &op.a,
                        is_mod,
                        &config,
                        &has,
                        |id| reply(id).is_some(),
                    ) {
                        continue;
                    }
                } else {
                    if !op.on("forum_text") || !switches_at(&*facts, ch).on("edits") {
                        continue;
                    }
                    if &*op.t == "edit" {
                        if author {
                            wiki_edit = None;
                            editor = None;
                        }
                        continue;
                    }
                    if root.on("poll")
                        || !(author
                            || is_mod
                            || before["wiki"] == true && before["locked"] == false)
                    {
                        continue;
                    }
                    wiki_edit = Some(id);
                    editor = Some(&*op.a);
                }
                highest = v;
                seen.push(id);
            }
            history.push((
                group[0].0.0,
                state["locked"] == false && state["closed"].is_null(),
            ));
        }
        let allowed = |r: &ContentEv| {
            self.forum_actor(r, ch).is_some_and(|is_mod| {
                is_mod || open_below(!closed, &history, version(r).unwrap_or(0))
            })
        };
        if root.id != m.id {
            return Some(if allowed(m) { data } else { Value::Null });
        }
        if state["ptype"] != "question"
            || !state["answer"]
                .as_str()
                .and_then(reply)
                .is_some_and(|r| allowed(r))
        {
            state["answer"] = Value::Null;
        }
        let tags = options.get("tags").and_then(Value::as_array);
        if let Some(ids) = state["tags"].as_array_mut() {
            ids.retain(|id| tags.is_some_and(|tags| tags.iter().any(|tag| tag["id"] == *id)));
        }
        data["post"] = json!({
            "state":state, "has":has, "next":(highest+1).min(MAX),
            "seen":seen.into_iter().rev().take(8).collect::<Vec<_>>(),
            "held":null, "wikiEdit":wiki_edit, "editor":editor
        });
        Some(data)
    }
}

#[allow(clippy::too_many_arguments)]
fn apply(
    state: &mut Value,
    before: &Value,
    fields: &Content,
    actor: &str,
    is_mod: bool,
    config: &Content,
    has: &Value,
    reply: impl Fn(&str) -> bool,
) -> bool {
    let mut changed = false;
    for (key, value) in fields {
        let unlocked = is_mod || before["locked"] == false;
        let valid = match key.as_str() {
            "pin" | "faq" if is_mod => {
                value.is_null()
                    || value
                        .as_i64()
                        .is_some_and(|n| (0..if key == "pin" { 5 } else { 50 }).contains(&n))
            }
            "locked" if is_mod => value.is_boolean(),
            "slow" if is_mod => value.as_i64().is_some_and(|n| (0..=21_600).contains(&n)),
            "wiki" | "archived" => value.is_boolean(),
            "answer" if before["ptype"] == "question" => {
                value.is_null() || value.as_str().is_some_and(&reply)
            }
            "ptype" if unlocked => value
                .as_str()
                .is_some_and(|t| allows_type(t, config, has, is_mod)),
            "title" if unlocked => value.as_str().is_some_and(|s| {
                !s.trim().is_empty() && s.chars().count() <= 150 && !s.chars().any(char::is_control)
            }),
            "closed" if unlocked => {
                let closed = &before["closed"];
                if value == true && closed.is_null() {
                    state["closed"] = json!({"by":actor});
                    changed = true;
                } else if value == false && !closed.is_null() && (is_mod || closed["by"] == actor) {
                    state["closed"] = Value::Null;
                    changed = true;
                }
                false
            }
            "tags" if unlocked => value.as_array().is_some_and(|ids| {
                let prior = before["tags"].as_array();
                let Some(tags) = config.get("tags").and_then(Value::as_array) else {
                    return false;
                };
                ids.len() <= 5
                    && (!ids.is_empty() || config.get("require_tag") != Some(&Value::Bool(true)))
                    && ids.iter().enumerate().all(|(i, id)| {
                        id.is_string()
                            && !ids[..i].contains(id)
                            && tags.iter().any(|t| t["id"] == *id)
                    })
                    && (is_mod
                        || tags.iter().all(|t| {
                            t["mod"] != true
                                || ids.contains(&t["id"])
                                    == prior.is_some_and(|old| old.contains(&t["id"]))
                        }))
            }),
            _ => false,
        };
        if valid {
            if key == "ptype" && value != "question" {
                state["answer"] = Value::Null;
            }
            state[key] = value.clone();
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_only_controls_replies_above_its_counter() {
        let history = [(2, false), (4, true)];
        assert!(open_below(true, &history, 2));
        assert!(!open_below(true, &history, 3));
        assert!(!open_below(true, &history, 4));
        assert!(open_below(true, &history, 5));
        assert!(!open_below(false, &[], 1));
    }

    #[test]
    fn type_changes_cannot_bypass_locks_requirements_or_moderated_tags() {
        let config = json!({"types":["discussion","question","media","announcement"],"tags":[{"id":"a","mod":true}]});
        let has = json!({"text":true,"media":false});
        let mut state = json!({"locked":true,"tags":["a"],"ptype":"question","answer":"reply"});
        let update = |s: &mut Value, is_mod: bool, change: Value| {
            let before = s.clone();
            apply(
                s,
                &before,
                change.as_object().unwrap(),
                "author",
                is_mod,
                config.as_object().unwrap(),
                &has,
                |_| true,
            )
        };
        assert!(!update(
            &mut state,
            false,
            json!({"ptype":"discussion","tags":[]})
        ));
        assert!(!update(&mut state, true, json!({"ptype":"media"})));
        assert!(update(&mut state, true, json!({"locked":false})));
        assert!(!update(
            &mut state,
            false,
            json!({"ptype":"announcement","tags":[]})
        ));
        assert!(update(&mut state, false, json!({"ptype":"discussion"})));
        assert_eq!(state["tags"], json!(["a"]));
        assert!(state["answer"].is_null());
    }
}
