use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::commit_tests::{issue_add, live, req, send};
use super::group_tests::{device, gid_bytes};
use super::tests::{Dev, refused, register, session};
use super::welcomes::{TreeQuery, WelcomesQuery, delete_welcome, group_info, list_welcomes, tree};
use crate::api::test_util::done;
use crate::e2ee::trees;
use crate::limits::Limits;
use crate::state::AppState;
use crate::ws::WsEvent;

async fn tree_of(
    state: &AppState,
    dev: &Dev,
    name: &str,
    gid: &str,
    epoch: i64,
) -> Result<Vec<u8>, crate::api::ApiError> {
    let res = tree(
        State(state.clone()),
        device(dev, name),
        Path(gid.to_string()),
        Query(TreeQuery { epoch }),
    )
    .await?;
    Ok(axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .expect("body")
        .to_vec())
}

#[tokio::test]
async fn welcomes_are_trimmed_per_device_and_join() {
    let (state, path, alice, mut bob, gid, mut mls) = live("e2ee_welcomes").await;
    let state = state.with_limits(Arc::new(Limits {
        e2ee_tree_fetches_per_hour: 1,
        ..Limits::default()
    }));
    let g = gid_bytes(&gid);
    let mut other = Dev::new("bob", 3);
    let t = state.clock.unix();
    register(
        &state,
        session(&state, "bob", "tb3", 0),
        other.body(t, None),
    )
    .await
    .expect("bob's other device");
    let first = issue_add(&state, &gid, 0, &mut bob).await;
    let second = issue_add(&state, &gid, 0, &mut other).await;
    for issued in [&first, &second] {
        mls.stage(&g, &issued.message).expect("staged");
    }
    let refs: Vec<Vec<u8>> = [&first, &second]
        .iter()
        .map(|i| hex::decode(&i.r#ref).expect("ref"))
        .collect();
    let made = mls.commit_refs(&g, &refs, false).expect("commit");
    let mut rx = state.hub.subscribe();
    send(
        &state,
        &alice,
        "alice",
        &gid,
        req(0, second.id, &[&first, &second], &made),
    )
    .await
    .map_err(|_| "refused")
    .expect("accepted");
    mls.confirm(&g).expect("confirmed");
    let events: Vec<WsEvent> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    for dev in [&bob, &other] {
        assert!(events.iter().any(|e| matches!(e,
            WsEvent::E2eeWelcome { group, epoch: 1, device_id, username, .. }
                if *group == gid && *device_id == dev.id && username == "bob")));
    }
    for dev in [&mut bob, &mut other] {
        let page = list_welcomes(
            State(state.clone()),
            device(dev, "bob"),
            Query(WelcomesQuery { after: 0 }),
        )
        .await
        .expect("welcomes");
        assert_eq!(page.0.len(), 1);
        let welcome = &page.0[0];
        let part = URL_SAFE_NO_PAD.decode(&welcome.data).expect("part");
        assert!((6_800..=7_000).contains(&part.len()), "{}", part.len());
        let joined_tree = tree_of(&state, dev, "bob", &gid, welcome.epoch)
            .await
            .expect("tree");
        let joined = dev.mls.join_welcome(&part, &joined_tree).expect("joined");
        assert_eq!(joined.gid, g);
        assert_eq!(dev.mls.epoch(&g), Some(1));
        tree_of(&state, dev, "bob", &gid, welcome.epoch)
            .await
            .expect("a repeat within the pace");
        assert_eq!(
            refused(tree_of(&state, dev, "bob", &gid, welcome.epoch).await).map(|r| r.0),
            Some(StatusCode::TOO_MANY_REQUESTS)
        );
        let _ = delete_welcome(State(state.clone()), device(dev, "bob"), Path(welcome.id))
            .await
            .expect("deleted");
        assert_eq!(
            refused(tree_of(&state, dev, "bob", &gid, welcome.epoch).await),
            Some((StatusCode::NOT_FOUND, "Not found".to_string()))
        );
    }
    let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_trees WHERE group_id = $1")
        .bind(&gid)
        .fetch_one(&state.db)
        .await
        .expect("count");
    assert_eq!(kept, 0, "no Welcome waits, so no tree is kept");
    let stranger = Dev::new("carol", 4);
    let none = group_info(
        State(state.clone()),
        device(&stranger, "carol"),
        Path(gid.clone()),
        Query(super::welcomes::GroupInfoQuery { resync: None }),
    )
    .await;
    assert_eq!(
        refused(none),
        Some((StatusCode::NOT_FOUND, "Not found".to_string()))
    );
    let info = group_info(
        State(state.clone()),
        device(&alice, "alice"),
        Path(gid.clone()),
        Query(super::welcomes::GroupInfoQuery { resync: None }),
    )
    .await
    .expect("info")
    .0;
    assert_eq!(info.epoch, 1);
    done(state, path).await;
}

#[tokio::test]
async fn a_dropped_tree_is_rebuilt_from_a_checkpoint() {
    let (state, path, alice, mut bob, gid, mut mls) = live("e2ee_tree_rebuild").await;
    let g = gid_bytes(&gid);
    let first = issue_add(&state, &gid, 0, &mut bob).await;
    mls.stage(&g, &first.message).expect("staged");
    let made = mls
        .commit_refs(&g, &[hex::decode(&first.r#ref).expect("ref")], false)
        .expect("commit");
    send(
        &state,
        &alice,
        "alice",
        &gid,
        req(0, first.id, &[&first], &made),
    )
    .await
    .map_err(|_| "refused")
    .expect("epoch 1");
    mls.confirm(&g).expect("confirmed");
    let mut after = first.id;
    for epoch in 1..3 {
        let made = mls.self_update(&g, &[]).expect("update");
        send(&state, &alice, "alice", &gid, req(epoch, after, &[], &made))
            .await
            .map_err(|_| "refused")
            .expect("updated");
        mls.confirm(&g).expect("confirmed");
        after = sqlx::query_scalar("SELECT MAX(id) FROM e2ee_handshakes WHERE group_id = $1")
            .bind(&gid)
            .fetch_one(&state.db)
            .await
            .expect("id");
    }
    let mut late = Dev::new("bob", 5);
    let t = state.clock.unix();
    register(&state, session(&state, "bob", "tb5", 0), late.body(t, None))
        .await
        .expect("bob's late device");
    let add = issue_add(&state, &gid, 3, &mut late).await;
    mls.stage(&g, &add.message).expect("staged");
    let made = mls
        .commit_refs(&g, &[hex::decode(&add.r#ref).expect("ref")], false)
        .expect("commit");
    send(
        &state,
        &alice,
        "alice",
        &gid,
        req(3, add.id, &[&add], &made),
    )
    .await
    .map_err(|_| "refused")
    .expect("epoch 4");
    let kinds: Vec<(i64, String)> =
        sqlx::query_as("SELECT epoch, kind FROM e2ee_trees WHERE group_id = $1 ORDER BY epoch")
            .bind(&gid)
            .fetch_all(&state.db)
            .await
            .expect("trees");
    assert_eq!(
        kinds,
        [(1, "checkpoint".to_string()), (4, "cache".to_string())]
    );
    let saved = trees::tree_at(&state.db, &gid, 4, 0)
        .await
        .expect("read")
        .expect("kept");
    sqlx::query("DELETE FROM e2ee_trees WHERE group_id = $1 AND epoch = 4")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("dropped");
    let rebuilt = trees::tree_at(&state.db, &gid, 4, 0)
        .await
        .expect("read")
        .expect("rebuilt");
    assert_eq!(rebuilt, saved);
    let part = super::welcomes::list_welcomes(
        State(state.clone()),
        device(&late, "bob"),
        Query(WelcomesQuery { after: 0 }),
    )
    .await
    .expect("welcomes")
    .0
    .remove(0);
    let joined = late
        .mls
        .join_welcome(&URL_SAFE_NO_PAD.decode(&part.data).expect("part"), &rebuilt)
        .expect("joined with the rebuilt tree");
    assert_eq!(joined.gid, g);
    sqlx::query("DELETE FROM e2ee_trees WHERE group_id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("all gone");
    assert_eq!(
        trees::tree_at(&state.db, &gid, 4, 0).await.expect("read"),
        None
    );
    done(state, path).await;
}

#[tokio::test]
async fn the_tree_store_stays_within_its_budget() {
    let (state, path, _alice, _bob, gid, _mls) = live("e2ee_tree_budget").await;
    let mut conn = state.db.acquire().await.expect("conn");
    for (epoch, kind) in [
        (1, "checkpoint"),
        (2, "cache"),
        (3, "cache"),
        (70, "checkpoint"),
    ] {
        sqlx::query("INSERT INTO e2ee_trees(group_id, epoch, tree, group_info, bytes, kind, created_at) VALUES($1, $2, $3, $3, 1000, $4, 0)")
            .bind(&gid)
            .bind(epoch)
            .bind(vec![0u8; 10])
            .bind(kind)
            .execute(&mut *conn)
            .await
            .expect("tree");
    }
    for epoch in [2, 3, 75] {
        sqlx::query("INSERT INTO e2ee_welcomes(device_id, group_id, epoch, data, created_at) SELECT id, $1, $2, $3, 0 FROM e2ee_devices LIMIT 1")
            .bind(&gid)
            .bind(epoch)
            .bind(vec![1u8])
            .execute(&mut *conn)
            .await
            .expect("welcome");
    }
    drop(conn);
    trees::prune(&state.db, &gid, 2_500).await.expect("pruned");
    let kept: Vec<i64> =
        sqlx::query_scalar("SELECT epoch FROM e2ee_trees WHERE group_id = $1 ORDER BY epoch")
            .bind(&gid)
            .fetch_all(&state.db)
            .await
            .expect("kept");
    assert_eq!(kept, [1, 70], "caches go first");
    done(state, path).await;
}
