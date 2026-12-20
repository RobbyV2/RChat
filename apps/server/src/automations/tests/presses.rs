use axum::Json;
use axum::extract::{Path, State};
use serde_json::{Value, json};

use super::*;
use crate::api::presses::{PressReq, press_component};
use crate::automations::press::{CANT_CHANGE, FeedbackBody, FeedbackKind, NOT_RUNNING};

async fn fixed(w: &mut World) {
    w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
}

async fn role(w: &World, name: &str, perms: i64, position: i64) -> i64 {
    int(w.db(), &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', '{name}', '#ffffff', {perms}, {position}) RETURNING id")).await
}

async fn holds(w: &World, who: &str, role: i64) -> bool {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM user_roles WHERE server = 'club' AND username = '{who}' AND role_id = {role}"),
    )
    .await
        == 1
}

async fn audits(w: &World, action: &str, id: i64) -> i64 {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM audit_log WHERE server = 'club' AND action = '{action}' AND actor = '@auto:{id}' AND automation_id = {id}"),
    )
    .await
}

/// An automation of alice that answers a message in general with `components`.
fn panel(w: &World, components: Value) -> Value {
    json!({
        "name": "Roles",
        "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
        "actions": [{"aid": "p", "type": "send_message", "channel": {"channel": w.general}, "text": "Pick", "components": components}]
    })
}

fn role_button(cid: &str, role: i64) -> Value {
    json!({"type": "button", "cid": cid, "label": cid, "do": "role", "role": role})
}

/// Posts the panel of `id` and answers the post's id.
async fn posted(w: &World, id: i64) -> i64 {
    send(w, "bob", w.general, "panel please").await;
    queue::run_due(&w.state).await.expect("run");
    let posts = posts_of(w, id).await;
    assert_eq!(posts.len(), 1, "the panel is posted");
    posts[0].0
}

async fn press(
    w: &World,
    who: &str,
    message: i64,
    cid: &str,
    values: &[&str],
) -> Result<FeedbackBody, crate::api::ApiError> {
    press_component(
        State(w.state.clone()),
        Path((message, cid.to_string())),
        as_user(who),
        Json(PressReq {
            values: values.iter().map(|v| v.to_string()).collect(),
        }),
    )
    .await
    .map(|Json(f)| f)
}

fn said(f: &FeedbackBody) -> &str {
    f.text.as_str()
}

#[tokio::test]
async fn a_role_button_gives_and_takes_the_role_as_the_automation_and_answers_the_presser() {
    for mut w in worlds("press_roles").await {
        fixed(&mut w).await;
        let fans = role(&w, "fans", 0, 1).await;
        let id = save(
            &w,
            Some("alice"),
            panel(
                &w,
                json!([[role_button("fans", fans), {"type": "button", "cid": "site", "label": "Site", "do": "link", "url": "https://example.com"}]]),
            ),
        )
        .await;
        let message = posted(&w, id).await;
        let shown =
            crate::api::messages::load_message(w.db(), message, crate::api::messages::Quotes::Skip)
                .await
                .expect("load")
                .expect("message");
        assert_eq!(shown.components.len(), 1, "the post carries its components");
        assert_eq!(shown.components[0][0].cid(), "fans");

        let given = press(&w, "carol", message, "fans", &[])
            .await
            .expect("press");
        assert_eq!(given.kind, FeedbackKind::Roles);
        assert_eq!(said(&given), "You have the role fans now.");
        assert!(given.only_you && !given.more);
        assert!(holds(&w, "carol", fans).await);
        assert_eq!(
            audits(&w, "role.assign", id).await,
            1,
            "given as the automation"
        );
        let again = press(&w, "carol", message, "fans", &[])
            .await
            .expect("again");
        assert_eq!(
            again, given,
            "a repeat within 2 seconds answers as the first did"
        );
        assert!(holds(&w, "carol", fans).await);
        assert_eq!(audits(&w, "role.assign", id).await, 1);

        w.state.clock.advance(3);
        let taken = press(&w, "carol", message, "fans", &[])
            .await
            .expect("press");
        assert_eq!(said(&taken), "You don't have the role fans any more.");
        assert!(!holds(&w, "carol", fans).await);
        assert_eq!(audits(&w, "role.unassign", id).await, 1);

        for cid in ["site", "nope"] {
            let refused = press(&w, "carol", message, cid, &[]).await.expect_err(cid);
            assert_eq!(refused.status().as_u16(), 404, "{cid}");
        }
        let said = send(&w, "carol", w.general, "not a panel").await;
        let plain = press(&w, "carol", said, "fans", &[])
            .await
            .expect_err("plain");
        assert_eq!(
            plain.status().as_u16(),
            404,
            "only automation posts take presses"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_role_is_given_only_within_mention_everyone_unless_the_panel_says_so() {
    for mut w in worlds("press_grant").await {
        fixed(&mut w).await;
        let helpers = role(&w, "helpers", Perm::Kick as i64, 1).await;
        let id = save(
            &w,
            Some("alice"),
            panel(&w, json!([[role_button("helpers", helpers)]])),
        )
        .await;
        let message = posted(&w, id).await;
        let refused = press(&w, "carol", message, "helpers", &[])
            .await
            .expect("press");
        assert_eq!(said(&refused), "That role can't be given here any more.");
        assert!(!holds(&w, "carol", helpers).await);

        let kit = save(
            &w,
            Some("alice"),
            json!({
                "name": "Helpers",
                "trigger": {"type": "component", "panel": "helpers"},
                "actions": [{"aid": "p", "type": "post_panel", "channel": w.general, "text": "Pick"}],
                "kit": {"kit": "role_panel", "mode": {"kind": "toggle"}, "roles": [{"role": helpers, "label": "Helpers", "may_give": true}]}
            }),
        )
        .await;
        let post = int(
            w.db(),
            &format!("INSERT INTO messages(channel_id, author, content, created_at, webhook_name) VALUES({}, '@auto:{kit}', 'Pick', 1, 'Helpers') RETURNING id", w.general),
        )
        .await;
        let components = json!([[role_button("helpers", helpers)]]).to_string();
        exec(
            w.db(),
            &format!("INSERT INTO automation_posts(message_id, server, components) VALUES({post}, 'club', '{components}')"),
        )
        .await;
        let given = press(&w, "carol", post, "helpers", &[])
            .await
            .expect("press");
        assert_eq!(said(&given), "You have the role helpers now.");
        assert!(holds(&w, "carol", helpers).await, "the panel may give it");
        w.done().await;
    }
}

#[tokio::test]
async fn a_run_button_runs_the_automations_whose_component_trigger_names_it() {
    for mut w in worlds("press_run").await {
        fixed(&mut w).await;
        let id = save(
            &w,
            Some("alice"),
            panel(
                &w,
                json!([
                    [{"type": "button", "cid": "go", "label": "Go", "do": "run"}],
                    [{"type": "select", "cid": "vote", "max": 1, "options": [{"value": "a", "label": "A"}, {"value": "b", "label": "B"}]}]
                ]),
            ),
        )
        .await;
        let message = posted(&w, id).await;
        let runs_on = |panel: &str, text: &str| {
            json!({
                "name": format!("On {panel}"),
                "trigger": {"type": "component", "panel": panel},
                "actions": [{"aid": "s", "type": "send_message", "channel": {"channel": w.general}, "text": text}]
            })
        };
        let go = save(&w, Some("alice"), runs_on("go", "Going")).await;
        let other = save(&w, Some("alice"), runs_on("stop", "Stopping")).await;
        let vote = save(&w, Some("alice"), runs_on("vote", "Voted {member}")).await;
        let ran = press(&w, "carol", message, "go", &[]).await.expect("press");
        assert_eq!(ran.kind, FeedbackKind::Run);
        assert!(!ran.more, "it finished within the press");
        assert_eq!(posts_of(&w, go).await.len(), 1);
        assert!(posts_of(&w, other).await.is_empty(), "another panel's");
        assert!(posts_of(&w, vote).await.is_empty());
        let had = runs(&w, go).await;
        assert_eq!(had[0].1["job"], "event");

        let voted = press(&w, "carol", message, "vote", &["b"])
            .await
            .expect("vote");
        assert_eq!(voted.kind, FeedbackKind::Run);
        assert_eq!(posts_of(&w, vote).await.len(), 1);
        let bad = press(&w, "carol", message, "vote", &["c"])
            .await
            .expect_err("bad");
        assert_eq!(
            bad.status().as_u16(),
            404,
            "an option the menu doesn't offer"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn presses_are_limited_and_only_members_who_are_let_in_may_press() {
    for mut w in worlds("press_limits").await {
        fixed(&mut w).await;
        let fans = role(&w, "fans", 0, 1).await;
        let options: Vec<Value> = (0..11)
            .map(|i| json!({"value": format!("o{i}"), "label": format!("Option {i}")}))
            .collect();
        let id = save(
            &w,
            Some("alice"),
            panel(
                &w,
                json!([
                    [role_button("fans", fans)],
                    [{"type": "select", "cid": "many", "max": 1, "options": options}]
                ]),
            ),
        )
        .await;
        let message = posted(&w, id).await;
        for i in 0..10 {
            let value = format!("o{i}");
            press(&w, "carol", message, "many", &[value.as_str()])
                .await
                .expect("within the limit");
        }
        let limited = press(&w, "carol", message, "many", &["o10"])
            .await
            .expect_err("limited");
        assert_eq!(limited.status().as_u16(), 429);
        assert_eq!(limited.error(), "Too many presses");
        press(&w, "bob", message, "many", &["o10"])
            .await
            .expect("per account");
        w.state.clock.advance(11);
        press(&w, "carol", message, "many", &["o10"])
            .await
            .expect("after the window");

        exec(
            w.db(),
            "UPDATE members SET gate = 1 WHERE server = 'club' AND username = 'carol'",
        )
        .await;
        let waiting = press(&w, "carol", message, "fans", &[])
            .await
            .expect_err("waiting");
        assert!(waiting.status().is_client_error(), "{}", waiting.error());
        assert!(!holds(&w, "carol", fans).await);
        exec(
            w.db(),
            "UPDATE members SET gate = 0 WHERE server = 'club' AND username = 'carol'",
        )
        .await;

        exec(
            w.db(),
            "UPDATE servers SET automations_paused = 1, automations_version = automations_version + 1 WHERE name = 'club'",
        )
        .await;
        w.state.automations.cache.forget("club");
        let paused = press(&w, "carol", message, "fans", &[])
            .await
            .expect("paused");
        assert_eq!(said(&paused), NOT_RUNNING);
        assert!(!holds(&w, "carol", fans).await);
        exec(
            w.db(),
            "UPDATE servers SET automations_paused = 0, automations_version = automations_version + 1 WHERE name = 'club'",
        )
        .await;
        w.state.automations.cache.forget("club");

        exec(
            w.db(),
            &format!("UPDATE automations SET owner = 'bob' WHERE id = {id}"),
        )
        .await;
        exec(
            w.db(),
            "UPDATE servers SET automations_version = automations_version + 1 WHERE name = 'club'",
        )
        .await;
        w.state.automations.cache.forget("club");
        w.state.clock.advance(3);
        let cant = press(&w, "carol", message, "fans", &[])
            .await
            .expect("cant");
        assert_eq!(said(&cant), CANT_CHANGE, "its owner can't give roles");
        assert!(!holds(&w, "carol", fans).await);

        switch(&w, "automations", false).await;
        w.state.clock.advance(3);
        let off = press(&w, "carol", message, "fans", &[])
            .await
            .expect_err("off");
        assert_eq!(off.status().as_u16(), 404);
        assert!(
            off.reason().is_some(),
            "it says the site turned automations off"
        );
        assert!(!holds(&w, "carol", fans).await);
        switch(&w, "automations", true).await;
        let limits = crate::limits::Limits {
            component_presses_per_10s: 1,
            ..(*w.state.limits).clone()
        };
        let strict = World {
            state: w.state.clone().with_limits(Arc::new(limits)),
            ..w
        };
        strict.state.clock.advance(11);
        press(&strict, "bob", message, "many", &["o2"])
            .await
            .expect("the first");
        let one = press(&strict, "bob", message, "many", &["o3"])
            .await
            .expect_err("the setting");
        assert_eq!(
            one.status().as_u16(),
            429,
            "the instance's setting sets the limit"
        );
        strict.done().await;
    }
}

#[tokio::test]
async fn an_alert_moderation_button_uses_the_presser_rights() {
    for mut w in worlds("press_alert_moderation").await {
        fixed(&mut w).await;
        let id = save(
            &w,
            Some("alice"),
            panel(
                &w,
                json!([[{"type": "button", "cid": "run", "label": "Run", "do": "run"}]]),
            ),
        )
        .await;
        let post = int(
            w.db(),
            &format!(
                "INSERT INTO messages(channel_id, author, content, created_at, webhook_name) VALUES({}, '@auto:{}', 'Alert', 1, 'Alerts') RETURNING id",
                w.general, id
            ),
        ).await;
        let components = json!([[{
            "type": "button",
            "cid": "unban",
            "label": "Unban",
            "do": "moderation",
            "action": "unban",
            "target": "carol"
        }]])
        .to_string();
        exec(
            w.db(),
            &format!(
                "INSERT INTO automation_posts(message_id, server, components) VALUES({}, 'club', '{}')",
                post,
                components.replace('\'', "''")
            ),
        ).await;
        // Bob has Kick and Delete messages, but deliberately no Ban permission.
        let refused = press(&w, "bob", post, "unban", &[])
            .await
            .expect_err("without Ban");
        assert_eq!(refused.status().as_u16(), 403);
        w.done().await;
    }
}
