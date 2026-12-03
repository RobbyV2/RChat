//! The verdict of a server's guards on one message or join: which guards fire, whether one blocks
//! it and with what message, and which of their actions run afterwards as reactions. A hosted
//! server calls it in the send and join paths; a P2P device calls it to warn its sender, to hide
//! what its reader asked to hide, and in its runners.

use crate::eval::{self, Checked, Event, Id, Scanned, Stores};
use crate::model::{ActionKind, Automation};
use crate::schedule::{Clock, Day};
use crate::validate::Compiled;
use serde::{Deserialize, Serialize};

/// The longest rule message a block answers with, in characters.
pub const RULE_MESSAGE_MAX: usize = 150;

/// One guard of a server, compiled.
pub struct Guard<'a> {
    pub id: &'a Id,
    pub automation: &'a Automation,
    pub compiled: &'a Compiled,
}

/// A guard that fired, and what of it runs after the verdict: `queued` at once as a reaction
/// (punishments, notices, logs), `after_post` once the message is stored, with its id.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Fired {
    pub id: Id,
    /// It has a `block` action.
    pub blocks: bool,
    /// The `aid`s of its actions that run as a reaction whatever the verdict.
    pub queued: Vec<String>,
    /// The `aid`s of its actions that run once the message is posted.
    pub after_post: Vec<String>,
    pub conditions: Vec<Checked>,
}

/// What the guards say: whether the message may be stored, the message of the first guard that
/// blocks it, and every guard that fired, in the order they ran.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Verdict {
    pub allow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_message: Option<String>,
    #[serde(default)]
    pub fired: Vec<Fired>,
}

impl Default for Verdict {
    fn default() -> Verdict {
        Verdict {
            allow: true,
            rule_message: None,
            fired: Vec::new(),
        }
    }
}

impl Verdict {
    /// Whether a rule matched it at all: a P2P sender is warned and a reader who asked hides it.
    pub fn flagged(&self) -> bool {
        !self.fired.is_empty()
    }
}

/// The rule message a `block` answers with: trimmed, cut to `RULE_MESSAGE_MAX` characters, none
/// when blank.
pub fn rule_message(text: &str) -> Option<String> {
    let cut: String = text.trim().chars().take(RULE_MESSAGE_MAX).collect();
    let cut = cut.trim_end().to_string();
    (!cut.is_empty()).then_some(cut)
}

/// Runs `guards` in the order given (a server passes them in id order) on `ev`. Automations that
/// are not guards are passed over. The first guard that fires with a `block` decides the rule
/// message; every guard that fires keeps its queued actions, so a block never loses a
/// punishment another guard asked for.
pub fn verdict(
    guards: &[Guard<'_>],
    ev: &Event,
    scanned: Option<&Scanned>,
    stores: &mut impl Stores,
) -> Verdict {
    let mut out = Verdict::default();
    for g in guards.iter().filter(|g| g.compiled.guard) {
        let v = eval::fires_scanned(g.id, g.automation, g.compiled, ev, scanned, stores);
        if !v.fires {
            continue;
        }
        let actions = &g.automation.actions;
        let block = actions.iter().find_map(|a| match &a.kind {
            ActionKind::Block { message, .. } if !a.after_post => Some(message),
            _ => None,
        });
        if let Some(message) = block
            && out.allow
        {
            out.allow = false;
            out.rule_message = rule_message(message);
        }
        out.fired.push(Fired {
            id: g.id.clone(),
            blocks: block.is_some(),
            queued: actions
                .iter()
                .filter(|a| !a.after_post && !matches!(a.kind, ActionKind::Block { .. }))
                .map(|a| a.aid.clone())
                .collect(),
            after_post: actions
                .iter()
                .filter(|a| a.after_post)
                .map(|a| a.aid.clone())
                .collect(),
            conditions: v.conditions,
        });
    }
    out
}

/// The windows of a check that sees only the message itself: a P2P sender's or reader's device,
/// which keeps no windows of other members. Rates and copies count this message alone, cooldowns
/// are ready, chances never draw and the instance's profanity list is not there.
pub struct Alone {
    pub local: Option<(Day, Clock)>,
}

impl Stores for Alone {
    fn sends(&mut self, _member: &str, _channel: Option<&Id>, _at: i64, _seconds: u32) -> usize {
        1
    }

    fn copies(&mut self, _member: &str, _text: &str, _at: i64, _seconds: u32) -> usize {
        1
    }

    fn ready(&mut self, _key: &str, _at: i64, _seconds: u32) -> bool {
        true
    }

    fn ran(&mut self, _key: &str, _at: i64) {}

    fn draw(&mut self) -> u8 {
        100
    }

    fn local(&self, _tz: &str, _at: i64) -> Option<(Day, Clock)> {
        self.local
    }

    fn profane(&self, _text: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::{Author, Content, Member};
    use crate::validate::{Caps, GuardSet, validate};

    fn body(v: serde_json::Value) -> Automation {
        serde_json::from_value(v).expect("automation")
    }

    fn words(list: &[&str], actions: serde_json::Value) -> Automation {
        body(serde_json::json!({
            "name": "Words",
            "trigger": {"type": "message_sent", "channels": "all", "guard": true},
            "conditions": [{"type": "keywords", "list": list}],
            "actions": actions,
        }))
    }

    fn sent(text: &str, author: Author) -> Event {
        Event {
            kind: "message_sent".into(),
            at: 1000,
            channel: Some(Id::Num(5)),
            member: match author {
                Author::Member => Some(Member {
                    name: "carol".into(),
                    ..Member::default()
                }),
                _ => None,
            },
            author,
            content: Some(Content {
                text: Some(text.into()),
                ..Content::default()
            }),
            ..Event::default()
        }
    }

    fn run(list: &[(i64, Automation)], ev: &Event, scan: bool) -> Verdict {
        let caps = Caps::default();
        let compiled: Vec<(Id, &Automation, Compiled)> = list
            .iter()
            .map(|(id, a)| (Id::Num(*id), a, validate(a, &caps).expect("valid")))
            .collect();
        let guards: Vec<Guard<'_>> = compiled
            .iter()
            .map(|(id, a, c)| Guard {
                id,
                automation: a,
                compiled: c,
            })
            .collect();
        let pairs: Vec<(Id, &Automation)> = list.iter().map(|(id, a)| (Id::Num(*id), a)).collect();
        let set = GuardSet::of(&pairs, &caps).expect("set");
        let text = ev
            .content
            .as_ref()
            .and_then(|c| c.text.clone())
            .unwrap_or_default();
        let scanned = Scanned::of(&set.scan(&text));
        verdict(
            &guards,
            ev,
            scan.then_some(&scanned),
            &mut Alone { local: None },
        )
    }

    #[test]
    fn the_first_block_wins_and_every_guard_keeps_its_punishments() {
        let spam = words(
            &["free nitro"],
            serde_json::json!([
                {"aid": "b", "type": "block", "message": "  No spam here.  "},
                {"aid": "t", "type": "timeout", "seconds": 60},
            ]),
        );
        let trap = words(
            &["nitro"],
            serde_json::json!([
                {"aid": "b", "type": "block", "message": "Trap"},
                {"aid": "k", "type": "ban", "purge_hours": 24},
                {"aid": "r", "type": "reply", "text": "hi", "after_post": true},
            ]),
        );
        let quiet = words(
            &["hello"],
            serde_json::json!([{"aid": "k", "type": "kick"}]),
        );
        let list = [(3, spam), (7, trap), (9, quiet)];
        for scan in [false, true] {
            let v = run(&list, &sent("get FREE nitro", Author::Member), scan);
            assert!(!v.allow);
            assert_eq!(v.rule_message.as_deref(), Some("No spam here."));
            assert!(v.flagged());
            let fired: Vec<(&Id, bool, &[String], &[String])> = v
                .fired
                .iter()
                .map(|f| (&f.id, f.blocks, &f.queued[..], &f.after_post[..]))
                .collect();
            assert_eq!(
                fired,
                [
                    (&Id::Num(3), true, &["t".to_string()][..], &[][..]),
                    (
                        &Id::Num(7),
                        true,
                        &["k".to_string()][..],
                        &["r".to_string()][..]
                    ),
                ]
            );
            let fine = run(&list, &sent("hello there", Author::Member), scan);
            assert!(fine.allow);
            assert_eq!(fine.rule_message, None);
            assert_eq!(fine.fired.len(), 1);
            let none = run(&list, &sent("nothing", Author::Member), scan);
            assert!(!none.flagged());
        }
    }

    #[test]
    fn a_guard_reads_a_guests_message_but_nothing_else_fires_for_a_guest() {
        let trap = words(
            &["nitro"],
            serde_json::json!([{"aid": "b", "type": "block", "message": ""}, {"aid": "k", "type": "kick"}]),
        );
        let v = run(&[(1, trap)], &sent("nitro", Author::Guest), true);
        assert!(!v.allow);
        assert_eq!(v.rule_message, None);
        let reaction = body(serde_json::json!({
            "name": "Hi",
            "trigger": {"type": "message_sent"},
            "actions": [{"aid": "r", "type": "notify", "text": "hi"}],
        }));
        assert!(!eval::triggered(
            &reaction.trigger,
            &sent("x", Author::Guest)
        ));
    }

    #[test]
    fn an_encrypted_message_matches_no_content_condition() {
        let trap = words(
            &["nitro"],
            serde_json::json!([{"aid": "b", "type": "block", "message": "x"}]),
        );
        let mut ev = sent("nitro", Author::Member);
        ev.content = Some(Content {
            encrypted: true,
            ..Content::default()
        });
        assert!(run(&[(1, trap)], &ev, true).allow);
    }

    #[test]
    fn a_rule_message_is_trimmed_and_cut() {
        assert_eq!(rule_message("   "), None);
        assert_eq!(rule_message(" Be kind "), Some("Be kind".into()));
        let long = "a".repeat(200);
        assert_eq!(
            rule_message(&long).map(|m| m.chars().count()),
            Some(RULE_MESSAGE_MAX)
        );
    }
}
