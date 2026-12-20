use super::*;
use crate::api::{
    instance_audit::Entry,
    oauth::{authorize::tests::pin, token::tests::signed_in},
    test_util::{
        each_db, each_db_one_connection,
        identity::{call, register},
    },
};
use axum::http::StatusCode;
use serde_json::json;

fn context(grant: i64, app: &str) -> Context {
    Context {
        app: app.into(),
        owner: "alice".into(),
        grant,
        defaults: &["friends"],
        posted: Cell::default(),
        checked: RefCell::default(),
    }
}
fn write(grant: i64, app: &str) -> Activity {
    Activity {
        ctx: context(grant, app),
        action: "send_channel_message",
        read: false,
        place: Some("channels/1".into()),
        target: Some("150".into()),
    }
}

#[tokio::test]
async fn counts_reads_only_for_the_application_and_preserves_actor_attribution() {
    for (state, temp) in each_db_one_connection("grant_reads").await {
        let state = pin(state);
        let (http, session, app, _, tokens) = signed_in(&state).await;
        let access = tokens["access_token"].as_str().unwrap();
        let grant: i64 = sqlx::query_scalar("SELECT id FROM grants WHERE app_id=$1")
            .bind(&app)
            .fetch_one(&state.db)
            .await
            .unwrap();
        for token in [access, session.as_str(), access] {
            assert_eq!(
                call(&http, "GET", "/friends", token, json!({})).await.0,
                StatusCode::OK
            );
        }
        let reads: Vec<(String, i64)> =
            sqlx::query_as("SELECT scope,count FROM grant_reads WHERE grant_id=$1")
                .bind(grant)
                .fetch_all(&state.db)
                .await
                .unwrap();
        assert_eq!(reads, vec![("friends".to_owned(), 2)]);
        let mut conn = state.db.acquire().await.unwrap();
        let mut details = Map::new();
        CURRENT
            .scope(
                context(grant, &app),
                via(&mut conn, Some("alice"), &mut details),
            )
            .await
            .unwrap();
        assert_eq!(details["via"], app);
        assert_eq!(details["via_name"], "Reading list");
        details.clear();
        CURRENT
            .scope(
                context(grant, &app),
                via(&mut conn, Some("bob"), &mut details),
            )
            .await
            .unwrap();
        assert!(details.is_empty());
        drop(conn);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn detail_limits_fold_oldest_and_keep_daily_counts_until_the_sweep() {
    for (state, temp) in each_db("activity_limits").await {
        let state = pin(state);
        let (http, _, app, _, _) = signed_in(&state).await;
        let now = state.clock.unix();
        let grant: i64 = sqlx::query_scalar("SELECT id FROM grants WHERE app_id=$1")
            .bind(&app)
            .fetch_one(&state.db)
            .await
            .unwrap();
        sqlx::query("WITH RECURSIVE sequence_rows(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM sequence_rows WHERE i<10000)
          INSERT INTO grant_activity(grant_id,at,action,place) SELECT $1,$2,'post','channels/2' FROM sequence_rows")
            .bind(grant).bind(now-10).execute(&state.db).await.unwrap();
        sqlx::query("UPDATE applications SET activity_rows=10000 WHERE id=$1")
            .bind(&app)
            .execute(&state.db)
            .await
            .unwrap();
        write(grant, &app).save(&state).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM grant_activity WHERE grant_id=$1")
            .bind(grant)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(n, 10000);
        let folded: (String, i64) =
            sqlx::query_as("SELECT place,count FROM grant_activity_days WHERE grant_id=$1")
                .bind(grant)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(folded, ("channels/2".into(), 1));
        sqlx::query("UPDATE applications SET activity_rows=1000000 WHERE id=$1")
            .bind(&app)
            .execute(&state.db)
            .await
            .unwrap();
        for _ in 0..2 {
            write(grant, &app).save(&state).await.unwrap();
        }
        let totals: i64 = sqlx::query_scalar(
            "SELECT count FROM grant_activity_days WHERE grant_id=$1 AND place='channels/1'",
        )
        .bind(grant)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(totals, 2);
        sweep(&state.db, now - 1).await.unwrap();
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM grant_activity WHERE grant_id=$1")
            .bind(grant)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(n, 1);
        let remaining: i64 =
            sqlx::query_scalar("SELECT activity_rows FROM applications WHERE id=$1")
                .bind(&app)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(remaining, 990001);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn admin_audit_masks_other_staff_even_inside_structured_details() {
    for (state, temp) in each_db("grant_audit_mask").await {
        let state = pin(state);
        let (http, _, _, _, _) = signed_in(&state).await;
        register(&http, "bob").await;
        sqlx::query("UPDATE users SET is_site_admin=1 WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        let entry = |action: &str, actor: &str| Entry {
            id: 1,
            at: 0,
            actor: Some(actor.into()),
            action: action.into(),
            target: Some("Bob".into()),
            detail: json!({"names":["bob","alice"],"n":2,"owner":"@Bob"}),
        };
        let mut rows = vec![
            entry("server.create", "bob"),
            entry("site_admin.add", "alice"),
            entry("branding.change", "alice"),
        ];
        mask_admins(&state.db, "alice", &mut rows).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].actor.as_deref(), Some("a site admin"));
        assert_eq!(rows[0].target.as_deref(), Some("a site admin"));
        assert_eq!(rows[0].detail["names"], json!(["a site admin", "alice"]));
        assert_eq!(rows[0].detail["n"], 2);
        assert_eq!(rows[1].actor.as_deref(), Some("alice"));
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn sent_messages_link_to_the_new_reply_instead_of_the_thread_root() {
    for (state, temp) in each_db("activity_reply").await {
        let state = pin(state);
        let (http, _, app, _, _) = signed_in(&state).await;
        let grant: i64 = sqlx::query_scalar("SELECT id FROM grants WHERE app_id=$1")
            .bind(&app)
            .fetch_one(&state.db)
            .await
            .unwrap();
        let mut activity = write(grant, &app);
        activity.action = "send_thread_message";
        let _ = activity
            .run(state.clone(), async {
                posted(176);
                Response::default()
            })
            .await;
        let target: String =
            sqlx::query_scalar("SELECT target FROM grant_activity WHERE grant_id=$1")
                .bind(grant)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(target, "176");
        drop(http);
        temp.done(state).await;
    }
}
