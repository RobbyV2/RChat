//! A dry run: what an automation would do on a sample event, with nothing done and nothing
//! recorded. Hosted servers and P2P rooms answer the builder's "Try it" with it.

use rchat_perms::Mask;
use serde::{Deserialize, Serialize};

use crate::detect::{Detectors, Env, Memory};
use crate::eval::{self, Event, Id, Verdict};
use crate::model::Automation;
use crate::validate::Compiled;

/// One action of a dry run: what it is, how long after the run it comes, and the permissions
/// its owner lacks for it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Planned {
    pub aid: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// Seconds after the run began.
    pub after: u32,
    /// By the names the role editor shows; empty when the owner may run it.
    pub lacking: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct DryRun {
    pub verdict: Verdict,
    /// Every action in order when it would fire; none otherwise.
    pub actions: Vec<Planned>,
}

/// What `a` would do on `ev` for an owner who holds `owner_bits`: the verdict, read on detector
/// windows of its own (nothing observed before, no cooldown kept after), and each action with
/// what the owner lacks for it.
pub fn dry_run(
    id: &Id,
    a: &Automation,
    c: &Compiled,
    ev: &Event,
    env: impl Env,
    owner_bits: Mask,
) -> DryRun {
    let mut memory = Memory::new(1);
    let mut stores = Detectors {
        memory: &mut memory,
        scope: "",
        env,
    };
    let verdict = eval::fires(id, a, c, ev, &mut stores);
    let actions = match verdict.fires {
        true => a
            .actions
            .iter()
            .zip(&c.action_needs)
            .map(|(x, needs)| Planned {
                aid: x.aid.clone(),
                kind: x.kind.name().to_string(),
                after: x.after,
                lacking: needs
                    .lacking(owner_bits)
                    .names()
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            })
            .collect(),
        false => Vec::new(),
    };
    DryRun { verdict, actions }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::{Content, Member, Met};
    use crate::grants::KICK;
    use crate::schedule::{Clock, Day};
    use crate::validate::{Caps, validate};

    struct Quiet;

    impl Env for Quiet {
        fn draw(&mut self) -> u8 {
            0
        }

        fn local(&self, _tz: &str, _at: i64) -> Option<(Day, Clock)> {
            None
        }
    }

    fn said(text: &str) -> Event {
        Event {
            kind: "message_sent".into(),
            at: 100,
            channel: Some(Id::Num(3)),
            member: Some(Member {
                name: "carol".into(),
                ..Member::default()
            }),
            content: Some(Content {
                text: Some(text.into()),
                ..Content::default()
            }),
            ..Event::default()
        }
    }

    #[test]
    fn a_dry_run_says_what_would_run_and_what_the_owner_lacks_without_keeping_a_cooldown() {
        let a: Automation = serde_json::from_value(serde_json::json!({
            "name": "Spam",
            "trigger": {"type": "message_sent"},
            "conditions": [
                {"type": "keywords", "list": ["spam"]},
                {"type": "cooldown", "seconds": 60, "per": "member"}
            ],
            "actions": [
                {"aid": "k", "type": "kick"},
                {"aid": "n", "type": "notify", "text": "Bye", "after": 30}
            ]
        }))
        .expect("automation");
        let c = validate(&a, &Caps::default()).expect("valid");
        let id = Id::Num(1);
        let ran = dry_run(&id, &a, &c, &said("buy spam now"), Quiet, 0);
        assert!(ran.verdict.fires);
        assert_eq!(
            ran.verdict
                .conditions
                .iter()
                .map(|x| (x.name.as_str(), x.met))
                .collect::<Vec<_>>(),
            [("keywords", Met::Yes), ("cooldown", Met::Yes)]
        );
        assert_eq!(
            ran.actions,
            [
                Planned {
                    aid: "k".into(),
                    kind: "kick".into(),
                    after: 0,
                    lacking: vec!["Kick".into()],
                },
                Planned {
                    aid: "n".into(),
                    kind: "notify".into(),
                    after: 30,
                    lacking: vec![],
                },
            ]
        );
        let again = dry_run(&id, &a, &c, &said("buy spam now"), Quiet, KICK);
        assert!(again.verdict.fires, "no cooldown was kept from the first");
        assert!(again.actions.iter().all(|x| x.lacking.is_empty()));
        let quiet = dry_run(&id, &a, &c, &said("hello"), Quiet, KICK);
        assert!(!quiet.verdict.fires);
        assert!(quiet.actions.is_empty());
        assert_eq!(quiet.verdict.conditions[0].met, Met::No);
    }
}
