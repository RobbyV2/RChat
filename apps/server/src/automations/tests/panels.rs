use axum::Json;
use axum::extract::{Path, State};
use serde_json::json;

use super::*;
use crate::api::automations::post_role_panel;
use crate::api::presses::{PressReq, press_component};

async fn panel_posts(w: &World, id: i64) -> Vec<i64> {
    sqlx::query("SELECT m.id FROM messages m JOIN automation_posts p ON p.message_id = m.id WHERE m.author = $1 AND p.components IS NOT NULL ORDER BY m.id")
        .bind(format!("@auto:{id}"))
        .fetch_all(w.db())
        .await
        .expect("posts")
        .iter()
        .map(|r| r.try_get(0).expect("id"))
        .collect()
}

async fn holds(w: &World, who: &str, role: i64) -> bool {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM user_roles WHERE username = '{who}' AND role_id = {role}"),
    )
    .await
        == 1
}

fn locked_body(fans: i64, general: i64, locked: bool) -> String {
    json!({
        "name": "Roles",
        "options": {"locked": locked},
        "trigger": {"type": "component", "panel": "roles"},
        "actions": [{"aid": "p", "type": "post_panel", "channel": general, "text": "Pick your roles"}],
        "kit": {"kit": "role_panel", "mode": {"kind": "toggle"}, "roles": [{"role": fans, "label": "Fans"}], "style": "buttons"}
    })
    .to_string()
}

#[tokio::test]
async fn a_posted_role_panel_gives_its_roles_and_posting_again_replaces_it() {
    for w in worlds("panels_post").await {
        crate::db::NewUser::plain("dave").add(w.db()).await;
        add_member(w.db(), "club", "dave", 0, 0, 1).await;
        let fans = int(w.db(), "INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'fans', '#ffffff', 0, 1) RETURNING id").await;
        let id = save(
            &w,
            Some("alice"),
            json!({
                "name": "Roles",
                "trigger": {"type": "component", "panel": "roles"},
                "actions": [{"aid": "p", "type": "post_panel", "channel": w.general, "text": "Pick your roles"}],
                "kit": {"kit": "role_panel", "mode": {"kind": "toggle"}, "roles": [{"role": fans, "label": "Fans"}], "style": "buttons"}
            }),
        )
        .await;
        let post = |who: &'static str| {
            post_role_panel(
                State(w.state.clone()),
                as_user(who),
                Path(("club".to_string(), id)),
            )
        };
        let Err(e) = post("carol").await else {
            panic!("carol doesn't manage automations");
        };
        assert_eq!(e.status().as_u16(), 403);
        let lock = |on: bool| {
            format!("UPDATE automations SET body = $1 WHERE id = {id}")
                .replace("$1", &format!("'{}'", locked_body(fans, w.general, on)))
        };
        exec(w.db(), &lock(true)).await;
        w.state.automations.cache.forget("club");
        let Err(e) = post("bob").await else {
            panic!("bob manages automations but the panel is locked");
        };
        assert_eq!(e.status().as_u16(), 403);
        exec(w.db(), &lock(false)).await;
        w.state.automations.cache.forget("club");
        let _ = post("alice").await.expect("alice posts it");
        let first = panel_posts(&w, id).await;
        assert_eq!(first.len(), 1);
        let _ = post("alice").await.expect("again");
        let second = panel_posts(&w, id).await;
        assert_eq!(second.len(), 1, "the earlier panel is taken away");
        assert_ne!(first, second);

        let press = |who: &'static str, message: i64| {
            press_component(
                State(w.state.clone()),
                Path((message, "role-0".to_string())),
                as_user(who),
                Json(PressReq { values: vec![] }),
            )
        };
        let _ = press("carol", second[0]).await.expect("carol presses");
        assert!(holds(&w, "carol", fans).await, "the button gives its role");
        exec(
            w.db(),
            &format!(
                "UPDATE roles SET perms = {} WHERE id = {fans}",
                Perm::Kick as i64
            ),
        )
        .await;
        w.state.automations.cache.forget("club");
        let _ = press("dave", second[0]).await.expect("dave presses");
        assert!(
            !holds(&w, "dave", fans).await,
            "a role that gained Kick isn't given"
        );
        w.done().await;
    }
}
