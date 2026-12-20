use super::*;
use crate::api::audit::{self, Action, Actor, Entry};
use crate::api::onboarding::waiting;
use axum::Json;
use axum::extract::{Path, State};

async fn safety(w: &World) -> i64 {
    save(
        w,
        Some("alice"),
        json!({
            "name": "Staff safety",
            "options": {"locked": true},
            "trigger": {"type":"staff_action_rate", "actions":["ban","kick","channel_delete","role_delete"], "count": 1, "minutes":2},
            "actions": [{"aid": "q", "type":"quarantine", "reason":"Too many actions"}]
        }),
    )
    .await
}

async fn record(w: &World, who: &str, action: Action) {
    audit::record(
        &mut w.db().acquire().await.unwrap(),
        Entry::new("club", &Actor::test_user(who), action),
    )
    .await
    .expect("audit");
}

#[tokio::test]
async fn staff_safety_counts_only_eligible_events_and_restores_a_full_admin_in_one_step() {
    for w in worlds("staff_safety").await {
        let id = safety(&w).await;
        let db = w.db();
        exec(
            db,
            "UPDATE members SET is_admin = 1 WHERE server = 'club' AND username = 'bob'",
        )
        .await;
        let kick = |name: &str| {
            crate::api::servers::kick_member(
                State(w.state.clone()),
                as_user("bob"),
                Path("club".into()),
                Json(read(json!({"username":name}))),
            )
        };
        let recent = now(db).await;
        crate::db::NewUser::plain("dave").add(db).await;
        add_member(db, "club", "dave", 0, 0, recent).await;
        let _ = kick("dave").await.expect("a recent member");
        exec(
            db,
            &format!(
                "UPDATE servers SET raid_until = {} WHERE name = 'club'",
                recent + 600
            ),
        )
        .await;
        let _ = kick("carol").await.expect("an old member in a raid");
        exec(
            db,
            "UPDATE servers SET raid_until = NULL WHERE name = 'club'",
        )
        .await;
        audit::record(
            &mut db.acquire().await.unwrap(),
            Entry::new("club", &Actor::test_staff(), Action::RoleDelete),
        )
        .await
        .unwrap();
        audit::record(
            &mut db.acquire().await.unwrap(),
            Entry::new("club", &Actor::test_user("bob"), Action::MemberBan)
                .automation(id, "Safety"),
        )
        .await
        .unwrap();
        assert_eq!(
            int(db, "SELECT COUNT(*) FROM audit_log WHERE staff_action = 1").await,
            0
        );
        record(&w, "bob", Action::RoleDelete).await;
        assert!(ran(&w, id).await.is_empty(), "the threshold is exclusive");
        record(&w, "bob", Action::ChannelDelete).await;
        assert_eq!(ran(&w, id).await.len(), 1);
        assert_eq!(last_run(&w, id).await.0, "ok");
        let standing = "SELECT 100 * gate + 10 * is_admin + (SELECT COUNT(*) FROM user_roles WHERE server = 'club' AND username = 'bob') FROM members WHERE server = 'club' AND username = 'bob'";
        assert_eq!(int(db, standing).await, 200);
        let snapshot = "SELECT hold_snapshot FROM member_onboarding WHERE server = 'club' AND username = 'bob'";
        let saved: Value =
            serde_json::from_str(&text(db, snapshot).await.expect("snapshot")).unwrap();
        assert_eq!(saved, json!({"is_admin":true,"perms":0, "roles":[w.mods]}));
        for action in ["member.admin_revoke", "role.unassign", "member.hold"] {
            let (actor, automation, _) = audited(&w, action).await;
            assert_eq!(actor, Some(format!("@auto:{id}")));
            assert_eq!(automation, Some(id));
        }
        let path = || Path(("club".into(), "bob".into()));
        assert!(
            waiting::admit(State(w.state.clone()), as_user("alice"), path(), None)
                .await
                .is_err()
        );
        let restore =
            |by: &str| waiting::restore_quarantine(State(w.state.clone()), as_user(by), path());
        assert!(restore("bob").await.is_err());
        crate::db::NewUser::plain("erin").add(db).await;
        add_member(db, "club", "erin", 1, Perm::ManageAdmins as i64, 1).await;
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(10), restore("erin"))
                .await
                .expect("checks the grant within the restore transaction")
                .is_err(),
            "restoring a full admin needs all rights"
        );
        assert_eq!(int(db, standing).await, 200);
        let _ = restore("alice").await.expect("restore as the creator");
        assert_eq!(int(db, standing).await, 11);
        assert_eq!(text(db, snapshot).await, None);
        assert_eq!(
            audited(&w, "member.restore").await.0.as_deref(),
            Some("alice")
        );
        assert!(restore("alice").await.is_err());
        w.done().await;
    }
}

#[tokio::test]
async fn staff_safety_never_quarantines_its_creator_or_owner() {
    for w in worlds("staff_safety_owner").await {
        let id = safety(&w).await;
        record(&w, "alice", Action::RoleDelete).await;
        record(&w, "alice", Action::RoleDelete).await;
        assert_eq!(ran(&w, id).await.len(), 1);
        assert_eq!(
            int(
                w.db(),
                "SELECT gate FROM members WHERE server = 'club' AND username = 'alice'"
            )
            .await,
            0
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM member_onboarding WHERE hold_snapshot IS NOT NULL"
            )
            .await,
            0
        );
        w.done().await;
    }
}
