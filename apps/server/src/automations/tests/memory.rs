use super::*;
use crate::api::ApiError;
use crate::api::automations::{RoleMemoryReq, list_automations, set_role_memory};
use axum::Json;
use axum::extract::{Path, State};

async fn role(w: &World, name: &str, perms: i64, position: i64) -> i64 {
    int(w.db(), &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', '{name}', '#ffffff', {perms}, {position}) RETURNING id")).await
}

async fn give(w: &World, who: &str, role: i64) {
    exec(
        w.db(),
        &format!(
            "INSERT INTO user_roles(server, username, role_id) VALUES('club', '{who}', {role})"
        ),
    )
    .await;
}

async fn held(w: &World, who: &str) -> Vec<i64> {
    let rows = sqlx::query(
        "SELECT role_id FROM user_roles WHERE server = 'club' AND username = $1 ORDER BY role_id",
    )
    .bind(who)
    .fetch_all(w.db())
    .await
    .expect("roles");
    rows.iter().map(|r| r.try_get(0).expect("id")).collect()
}

async fn leave(w: &World, who: &str) {
    let _ = crate::api::servers::leave_server(
        State(w.state.clone()),
        as_user(who),
        Path("club".into()),
    )
    .await
    .expect("left");
}

async fn rejoin(w: &World, who: &str) {
    let _ = crate::api::servers::join_server(
        State(w.state.clone()),
        as_user(who),
        Path("club".into()),
        None,
    )
    .await
    .expect("joined");
}

async fn turn(w: &World, who: &str, on: bool) -> Result<Option<String>, ApiError> {
    set_role_memory(
        State(w.state.clone()),
        as_user(who),
        Path("club".into()),
        Json(RoleMemoryReq { on }),
    )
    .await
    .map(|Json(a)| a.role_memory)
}

#[tokio::test]
async fn members_who_rejoin_get_back_the_roles_they_may_pick_themselves() {
    for w in worlds("role_memory_back").await {
        let fans = role(&w, "fans", 0, 1).await;
        let helpers = role(&w, "helpers", Perm::Kick as i64, 2).await;
        give(&w, "carol", fans).await;
        give(&w, "carol", helpers).await;
        leave(&w, "carol").await;
        rejoin(&w, "carol").await;
        assert!(
            held(&w, "carol").await.is_empty(),
            "off: nothing comes back"
        );

        give(&w, "carol", fans).await;
        give(&w, "carol", helpers).await;
        let Err(not_admin) = turn(&w, "bob", true).await else {
            panic!("bob can't manage admins");
        };
        assert_eq!(not_admin.status().as_u16(), 403);
        assert_eq!(
            turn(&w, "alice", true).await.expect("on"),
            Some("alice".into())
        );
        let Json(listed) = list_automations(
            State(w.state.clone()),
            as_user("alice"),
            Path("club".into()),
        )
        .await
        .expect("list");
        assert_eq!(listed.role_memory.as_deref(), Some("alice"));
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM audit_log WHERE action = 'server.role_memory' AND actor = 'alice'").await,
            1
        );
        leave(&w, "carol").await;
        assert_eq!(
            text(
                w.db(),
                "SELECT roles FROM role_memory WHERE server = 'club' AND username = 'carol'"
            )
            .await
            .as_deref(),
            Some(format!("[{fans},{helpers}]").as_str())
        );
        rejoin(&w, "carol").await;
        assert_eq!(
            held(&w, "carol").await,
            vec![fans],
            "a role with permissions never comes back on its own"
        );
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM role_memory").await,
            0,
            "used once"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn kept_roles_last_thirty_days_and_need_the_owner() {
    for w in worlds("role_memory_limits").await {
        let fans = role(&w, "fans", 0, 1).await;
        turn(&w, "alice", true).await.expect("on");
        give(&w, "carol", fans).await;
        leave(&w, "carol").await;
        exec(
            w.db(),
            &format!(
                "UPDATE role_memory SET left_at = left_at - {} WHERE username = 'carol'",
                (crate::automations::memory::ROLE_MEMORY_DAYS + 1) * 86_400
            ),
        )
        .await;
        rejoin(&w, "carol").await;
        assert!(held(&w, "carol").await.is_empty(), "too long ago");

        give(&w, "bob", fans).await;
        leave(&w, "bob").await;
        turn(&w, "alice", false).await.expect("off");
        rejoin(&w, "bob").await;
        assert!(
            !held(&w, "bob").await.contains(&fans),
            "off when they come back: nothing comes back"
        );

        turn(&w, "alice", true).await.expect("on");
        let swept = crate::db::sweep_stale_at(&w.state.db, &w.state.limits, now(w.db()).await)
            .await
            .expect("sweep");
        assert_eq!(swept.role_memory, 0);
        give(&w, "carol", fans).await;
        leave(&w, "carol").await;
        let later = now(w.db()).await + (crate::automations::memory::ROLE_MEMORY_DAYS + 1) * 86_400;
        let swept = crate::db::sweep_stale_at(&w.state.db, &w.state.limits, later)
            .await
            .expect("sweep");
        assert_eq!(swept.role_memory, 1, "the sweep drops what is past keeping");
        w.done().await;
    }
}

#[tokio::test]
async fn a_kick_keeps_no_roles() {
    for w in worlds("role_memory_kick").await {
        let fans = role(&w, "fans", 0, 1).await;
        turn(&w, "alice", true).await.expect("on");
        give(&w, "carol", fans).await;
        leave(&w, "carol").await;
        assert_eq!(int(w.db(), "SELECT COUNT(*) FROM role_memory").await, 1);
        rejoin(&w, "carol").await;
        assert_eq!(held(&w, "carol").await, vec![fans]);
        let _ = crate::api::servers::kick_member(
            State(w.state.clone()),
            as_user("alice"),
            Path("club".into()),
            Json(read(serde_json::json!({"username": "carol"}))),
        )
        .await
        .expect("kicked");
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM role_memory").await,
            0,
            "a kick keeps nothing"
        );
        rejoin(&w, "carol").await;
        assert!(held(&w, "carol").await.is_empty());
        w.done().await;
    }
}
