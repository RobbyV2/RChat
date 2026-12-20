use super::*;
use crate::api::{
    automations::post_role_panel,
    giveaways::{end_giveaway, get_giveaway, reroll_giveaway},
    presses::{PressReq, press_component},
};
use axum::{
    Json,
    extract::{Path, State},
};

async fn giveaway(w: &World) -> i64 {
    let deadline = now(w.db()).await + 3600;
    let automation=save(w,Some("alice"),json!({
        "name":"Prize draw","trigger":{"type":"component","panel":"giveaway"},
        "actions":[{"aid":"give","type":"post_giveaway"}],
        "kit":{"kit":"giveaway","prize":"A scarf","winners":1,"ends_at":deadline,"channel":w.general}
    })).await;
    let _ = post_role_panel(
        State(w.state.clone()),
        as_user("alice"),
        Path(("club".to_string(), automation)),
    )
    .await
    .expect("post giveaway");
    int(w.db(), "SELECT message_id FROM giveaways").await
}

async fn enter(w: &World, id: i64, user: &str) {
    let _ = press_component(
        State(w.state.clone()),
        Path((id, "giveaway_enter".into())),
        as_user(user),
        Json(PressReq { values: vec![] }),
    )
    .await
    .expect("entry");
}

#[tokio::test]
async fn giveaway_managers_end_and_reroll_with_a_verifiable_seed() {
    for w in worlds("giveaway_reroll").await {
        let id = giveaway(&w).await;
        let message = || {
            text(
                w.db(),
                "SELECT content FROM messages WHERE id=(SELECT message_id FROM giveaways)",
            )
        };
        assert!(
            message()
                .await
                .expect("giveaway post")
                .starts_with("Giveaway - A scarf\n\n1 winner - Ends")
        );
        for name in ["alice", "bob", "carol", "carol"] {
            enter(&w, id, name).await
        }
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM component_entries").await,
            3
        );
        let _ = press_component(
            State(w.state.clone()),
            Path((id, "giveaway_leave".into())),
            as_user("alice"),
            Json(PressReq { values: vec![] }),
        )
        .await
        .expect("leave");
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM component_entries").await,
            2
        );
        enter(&w, id, "alice").await;
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM component_entries").await,
            3
        );
        assert!(
            end_giveaway(State(w.state.clone()), Path(id), as_user("carol"))
                .await
                .is_err()
        );
        exec(
            w.db(),
            "DELETE FROM members WHERE server='club' AND username='carol'",
        )
        .await;
        let _ = end_giveaway(State(w.state.clone()), Path(id), as_user("bob"))
            .await
            .expect("end now");
        let read = || get_giveaway(State(w.state.clone()), Path(id), as_user("alice"));
        let Json(first) = read().await.expect("first draw");
        assert_eq!(first.round, 1);
        assert!(first.closed && first.entered);
        let hex = first.seed.expect("seed");
        let seed = rchat_automation::giveaway::seed_from_hex(&hex).expect("hex");
        assert_eq!(
            first.winners,
            rchat_automation::giveaway::draw(&["bob".into(), "alice".into()], 1, &seed)
        );
        assert!(
            text(
                w.db(),
                "SELECT details FROM audit_log WHERE action='giveaway.end'"
            )
            .await
            .expect("audit")
            .contains(&hex)
        );
        assert!(
            text(
                w.db(),
                "SELECT detail FROM automation_runs ORDER BY id DESC LIMIT 1"
            )
            .await
            .expect("run")
            .contains(&hex)
        );
        assert!(
            end_giveaway(State(w.state.clone()), Path(id), as_user("bob"))
                .await
                .is_err()
        );
        let _ = reroll_giveaway(State(w.state.clone()), Path(id), as_user("bob"))
            .await
            .expect("reroll");
        let Json(second) = read().await.expect("second draw");
        assert_eq!(second.round, 2);
        assert!(
            message()
                .await
                .expect("rerolled post")
                .starts_with("Giveaway - A scarf\n\nEnded - Draw 2 - Congratulations,")
        );
        assert_eq!(second.winners.len(), 1);
        assert_ne!(first.winners, second.winners);
        assert_ne!(second.winners, ["carol"]);
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM audit_log WHERE action='giveaway.reroll'"
            )
            .await,
            1
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM messages WHERE reply_to IS NOT NULL"
            )
            .await,
            2
        );
        w.done().await;
    }
}

#[tokio::test]
async fn giveaway_deadline_runs_once_with_the_site_switch_off_and_the_rule_deleted() {
    for w in worlds("giveaway_finish").await {
        let id = giveaway(&w).await;
        enter(&w, id, "carol").await;
        exec(w.db(), "DELETE FROM automations").await;
        switch(&w, "automations", false).await;
        exec(w.db(), "UPDATE giveaways SET ends_at=0").await;
        exec(
            w.db(),
            "UPDATE automation_jobs SET due_at=0 WHERE kind='finish'",
        )
        .await;
        let settings = Settings::cached(w.db()).await;
        let claim = queue::claim(w.db(), &Claimable::of(&settings), 1)
            .await
            .expect("claim");
        let job = &claim.jobs[0];
        assert_eq!(job.kind, Kind::Finish);
        for _ in 0..2 {
            assert_eq!(exec::run(&w.state, job, claim.now).await, RunOutcome::Done);
        }
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM component_entries WHERE username='carol' AND won_in=1"
            )
            .await,
            1
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM messages WHERE reply_to IS NOT NULL"
            )
            .await,
            1
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM audit_log WHERE action='giveaway.end'"
            )
            .await,
            1
        );
        w.done().await;
    }
}
