use std::collections::BTreeMap;

use axum::Json;
use axum::extract::{Path, State};
use serde_json::json;

use super::*;
use crate::api::commands::{RunCommandReq, list, run};
use crate::automations::press::{FeedbackBody, FeedbackKind};

fn args(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

async fn ran(
    w: &World,
    who: &str,
    command: &str,
    channel: i64,
    given: &[(&str, &str)],
) -> Result<FeedbackBody, crate::api::ApiError> {
    run(
        State(w.state.clone()),
        as_user(who),
        Path(("Club".to_string(), command.to_string())),
        Json(RunCommandReq {
            channel_id: channel,
            args: args(given),
        }),
    )
    .await
    .map(|Json(b)| b)
}

/// Text as read, without the word joiners that keep template values inert.
fn plain(text: &str) -> String {
    text.replace('\u{2060}', "")
}

fn status(e: crate::api::ApiError) -> u16 {
    e.status().as_u16()
}

#[tokio::test]
async fn a_member_lists_and_runs_a_command_and_hears_back_alone() {
    for w in worlds("commands_run").await {
        let w = World {
            state: w.state.with_limits(Arc::new(Limits {
                automation_command_runs_per_minute: 4,
                ..Limits::default()
            })),
            ..w
        };
        let fans = int(w.db(), "INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'fans', '#ffffff', 0, 1) RETURNING id").await;
        let thanks = save(
            &w,
            Some("alice"),
            json!({
                "name": "Thanks",
                "trigger": {"type": "command", "name": "thanks", "description": "Thank someone", "args": [{"name": "who", "type": "member", "required": true}]},
                "actions": [
                    {"aid": "n", "type": "notify", "text": "Thanks sent to {args.who}"},
                    {"aid": "p", "type": "send_message", "channel": "here", "text": "Thanks {args.who}!"}
                ]
            }),
        )
        .await;
        save(
            &w,
            Some("alice"),
            json!({
                "name": "Team",
                "trigger": {"type": "command", "name": "team", "args": [{"name": "team", "type": "choice", "required": true, "options": [{"label": "Fans", "role": fans}]}]},
                "actions": [{"aid": "r", "type": "add_role", "role": {"arg": "team"}}]
            }),
        )
        .await;

        let staff = int(w.db(), "INSERT INTO channels(server, name, kind, restrict_view, created_at) VALUES('club', 'staff', 'text', 1, 1) RETURNING id").await;
        save(
            &w,
            Some("alice"),
            json!({
                "name": "Escalate",
                "trigger": {"type": "command", "name": "escalate", "channels": {"only": [{"channel": staff}, {"channel": w.general}]}},
                "actions": [{"aid": "p", "type": "send_message", "channel": {"channel": staff}, "text": "Someone needs help"}]
            }),
        )
        .await;
        let Json(listed) = list(
            State(w.state.clone()),
            as_user("carol"),
            Path("club".to_string()),
        )
        .await
        .expect("carol lists");
        let names: Vec<&str> = listed.commands.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["escalate", "team", "thanks"]);
        assert_eq!(
            listed.commands[0].channels,
            Some(vec![w.general]),
            "a channel carol can't view isn't named"
        );
        let Json(theirs) = list(
            State(w.state.clone()),
            as_user("alice"),
            Path("club".to_string()),
        )
        .await
        .expect("alice lists");
        assert_eq!(theirs.commands[0].channels, Some(vec![w.general, staff]));
        let escalated = ran(&w, "carol", "escalate", w.general, &[])
            .await
            .expect("carol escalates");
        assert_eq!(
            escalated.jump, None,
            "no jump into a channel carol can't read"
        );
        let t = &listed.commands[2];
        assert_eq!(
            (
                t.automation_id,
                t.description.as_str(),
                t.args[0].kind.as_str(),
                t.channels.clone()
            ),
            (thanks, "Thank someone", "member", None)
        );

        let answer = ran(&w, "carol", "thanks", w.general, &[("who", "@Bob")])
            .await
            .expect("carol runs it");
        assert_eq!(answer.kind, FeedbackKind::Command);
        assert_eq!(plain(&answer.text), "Thanks sent to bob");
        assert!(answer.only_you);
        let jump = answer.jump.expect("the post");
        assert_eq!(jump.channel_id, w.general);
        assert_eq!(
            text(
                w.db(),
                &format!(
                    "SELECT content FROM messages WHERE id = {}",
                    jump.message_id.expect("message")
                )
            )
            .await
            .as_deref()
            .map(plain)
            .as_deref(),
            Some("Thanks bob!")
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM notices WHERE username = 'carol' AND seen = 0"
            )
            .await,
            0,
            "the answer is not left as an unseen notice"
        );

        for (given, field) in [
            (vec![], "who"),
            (vec![("who", "nobody")], "who"),
            (vec![("who", "bob"), ("extra", "1")], "extra"),
        ] {
            let Err(e) = ran(&w, "carol", "thanks", w.general, &given).await else {
                panic!("{given:?} doesn't fit");
            };
            assert_eq!(status(e), 400, "{field}");
        }
        let Err(e) = ran(&w, "carol", "nope", w.general, &[]).await else {
            panic!("no such command");
        };
        assert_eq!(status(e), 404);

        let _ = ran(&w, "carol", "team", w.general, &[("team", "Fans")])
            .await
            .expect("carol picks Fans");
        assert_eq!(
            int(
                w.db(),
                &format!(
                    "SELECT COUNT(*) FROM user_roles WHERE username = 'carol' AND role_id = {fans}"
                )
            )
            .await,
            1,
            "the choice gives its role"
        );
        let _ = ran(&w, "carol", "thanks", w.general, &[("who", "bob")])
            .await
            .expect("the fourth run of the minute; refused runs don't count");
        let Err(e) = ran(&w, "carol", "thanks", w.general, &[("who", "bob")]).await else {
            panic!("four runs a minute");
        };
        assert_eq!(status(e), 429);
        w.done().await;
    }
}

#[tokio::test]
async fn a_member_argument_is_a_member_the_runner_may_see() {
    for w in worlds("commands_hidden_members").await {
        save(
            &w,
            Some("alice"),
            json!({
                "name": "Thanks",
                "trigger": {"type": "command", "name": "thanks", "args": [{"name": "who", "type": "member", "required": true}]},
                "actions": [{"aid": "n", "type": "notify", "text": "Thanks sent to {args.who}"}]
            }),
        )
        .await;
        ran(&w, "carol", "thanks", w.general, &[("who", "bob")])
            .await
            .expect("carol sees the member list");
        exec(
            w.db(),
            "UPDATE servers SET hide_members = 1 WHERE name = 'club'",
        )
        .await;
        let refusal = |e: crate::api::ApiError| {
            let shown = format!("{e:?}");
            (status(e), shown)
        };
        let Err(member) = ran(&w, "carol", "thanks", w.general, &[("who", "bob")]).await else {
            panic!("carol can't see bob in a hidden member list");
        };
        let Err(nobody) = ran(&w, "carol", "thanks", w.general, &[("who", "nobody")]).await else {
            panic!("no such member");
        };
        assert_eq!(
            refusal(member),
            refusal(nobody),
            "a member and a stranger alike"
        );
        let answer = ran(&w, "alice", "thanks", w.general, &[("who", "bob")])
            .await
            .expect("the owner sees the list");
        assert_eq!(plain(&answer.text), "Thanks sent to bob");
        w.done().await;
    }
}

#[tokio::test]
async fn replies_keep_utf16_spans_across_notices_and_repeated_runs() {
    for w in worlds("command_spans").await {
        save(&w, Some("alice"), json!({
            "name": "Private code",
            "trigger": {"type": "command", "name": "code", "args": [{"name": "value", "type": "text", "required": true, "max": 250}]},
            "actions": [
                {"aid": "a", "type": "notify", "text": "🙂 {args.value}"},
                {"aid": "b", "type": "notify", "text": "🦊 Again {args.value}!"}
            ]
        })).await;
        let mut events = w.state.hub.subscribe();
        for value in ["@first", "@second"] {
            let answer = ran(&w, "carol", "code", w.general, &[("value", value)])
                .await
                .expect("code");
            assert_eq!(answer.spans.len(), 2);
            assert_eq!(
                plain(&answer.text),
                format!("🙂 {value}\n🦊 Again {value}!")
            );
            let units: Vec<u16> = answer.text.encode_utf16().collect();
            for span in &answer.spans {
                assert_eq!(span.arg, "args.value");
                let rendered = String::from_utf16(&units[span.start as usize..span.end as usize])
                    .expect("span");
                assert_eq!(plain(&rendered), value);
            }
            while let Ok(ev) = events.try_recv() {
                assert!(
                    !matches!(ev, WsEvent::Notice { .. }),
                    "inline reply announced twice"
                );
            }
            assert_eq!(
                int(
                    w.db(),
                    "SELECT COUNT(*) FROM notices WHERE username = 'carol' AND seen = 0"
                )
                .await,
                0
            );
        }
        assert_eq!(int(w.db(), "SELECT COUNT(*) FROM notices WHERE username = 'carol' AND seen = 1 AND command_key IS NOT NULL AND spans IS NOT NULL").await, 4);
        // A worker that receives the same event later has no live HTTP caller.
        assert!(!crate::automations::commands::answering("command:late"));
        w.done().await;
    }
}
