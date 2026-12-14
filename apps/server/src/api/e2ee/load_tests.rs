//! The delivery service under concurrent load, on SQLite and on Postgres. Run with
//! `cargo test -p rchat-server --lib api::e2ee::load_tests -- --ignored` (set `TEST_POSTGRES_URL`
//! for Postgres).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::future::join_all;
use rchat_e2ee::client::{CommitOut, Device as MlsDevice};
use rchat_e2ee::codec::{Audience, RChatGroup};

use super::commit_tests::{issue_add, req, send};
use super::external::{ExternalReq, external_commit};
use super::group_tests::{device, gid_bytes, put};
use super::groups::Refused;
use super::tests::{Dev, each_db, register, session, user};
use super::upkeep::self_update;
use super::welcomes::{GroupInfoQuery, TreeQuery, WelcomesQuery, group_info, list_welcomes, tree};
use crate::e2ee::store::reserve_group;
use crate::limits::Limits;
use crate::state::AppState;

const PEERS: usize = 200;
const CROWD: u8 = 50;

fn binding(space: &str) -> RChatGroup {
    RChatGroup {
        instance: "localhost".to_string(),
        audience: Audience::Dm,
        space_id: gid_bytes(space),
        generation: 1,
        compliance: false,
        public: false,
        compliance_key: Vec::new(),
    }
}

fn roomy(state: AppState) -> AppState {
    state.with_limits(Arc::new(Limits {
        e2ee_devices_per_account: 30,
        e2ee_device_changes_per_day: 100,
        e2ee_resyncs_per_day: 1,
        e2ee_tree_fetches_per_hour: 3_600,
        ..Limits::default()
    }))
}

/// A DM between `a` and `b` with an encrypted space, and a group of it `creator` is asked to
/// make. Returns the group id and its binding.
async fn dm_group(
    state: &AppState,
    a: &str,
    b: &str,
    n: usize,
    creator: &str,
) -> (String, RChatGroup) {
    let t = state.clock.unix();
    let dm: i64 = sqlx::query_scalar("INSERT INTO dms(user_a, user_b) VALUES($1, $2) RETURNING id")
        .bind(a)
        .bind(b)
        .fetch_one(&state.db)
        .await
        .expect("dm");
    let space = format!("{:032x}", n + 1);
    sqlx::query("INSERT INTO e2ee_spaces(id, dm_id, generation, state, created_by, created_at, updated_at) VALUES($1, $2, 1, 'on', $3, $4, $4)")
        .bind(&space)
        .bind(dm)
        .bind(a)
        .bind(t)
        .execute(&state.db)
        .await
        .expect("space");
    let mut conn = state.db.acquire().await.expect("conn");
    let gid = reserve_group(&mut conn, &space, "dm", None, false, t)
        .await
        .expect("reserved");
    sqlx::query("UPDATE e2ee_groups SET request_kind = 'create', request_device = $2, request_at = $3 WHERE id = $1")
        .bind(&gid)
        .bind(creator)
        .bind(t)
        .execute(&mut *conn)
        .await
        .expect("asked");
    (gid, binding(&space))
}

async fn ds_pub(state: &AppState) -> Vec<u8> {
    crate::e2ee::ds_keys(&state.db)
        .await
        .expect("keys")
        .signer
        .public()
}

/// The Welcome waiting for `dev` in `gid` and the tree it joins with, as the device fetches them.
async fn welcome_of(state: &AppState, dev: &Dev, name: &str, gid: &str) -> (Vec<u8>, Vec<u8>) {
    let welcome = list_welcomes(
        State(state.clone()),
        device(dev, name),
        Query(WelcomesQuery { after: 0 }),
    )
    .await
    .expect("welcomes")
    .0
    .into_iter()
    .find(|w| w.group_id == gid)
    .expect("a Welcome");
    let res = tree(
        State(state.clone()),
        device(dev, name),
        Path(gid.to_string()),
        Query(TreeQuery {
            epoch: welcome.epoch,
        }),
    )
    .await
    .expect("tree");
    let t = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .expect("body");
    (
        URL_SAFE_NO_PAD.decode(&welcome.data).expect("part"),
        t.to_vec(),
    )
}

fn named(i: usize) -> String {
    format!("p{i:03}")
}

async fn two_hundred_joins(state: AppState) {
    let state = roomy(state);
    let t = state.clock.unix();
    user(&state, "alice").await;
    let mut alice = Dev::new("alice", 1);
    register(
        &state,
        session(&state, "alice", "ta", 0),
        alice.body(t, None),
    )
    .await
    .expect("alice's device");
    let ds = ds_pub(&state).await;
    let alice_id = alice.id.clone();
    let mut peers = Vec::new();
    let mut groups = Vec::new();
    for i in 0..PEERS {
        let name = named(i);
        user(&state, &name).await;
        let mut dev = Dev::new(&name, 2 + i as u8);
        register(
            &state,
            session(&state, &name, &format!("t{i}"), 0),
            dev.body(t, None),
        )
        .await
        .expect("peer's device");
        let (gid, ext) = dm_group(&state, "alice", &name, i, &alice_id).await;
        let made = alice
            .mls
            .create_group(gid_bytes(&gid), &ext, &ds)
            .expect("group");
        peers.push(dev);
        groups.push((gid, made));
    }
    let created = join_all(
        groups
            .iter()
            .map(|(gid, made)| put(&state, device(&alice, "alice"), gid, made)),
    )
    .await;
    assert!(created.iter().all(Result::is_ok), "every group made");
    let mut commits = Vec::new();
    for ((gid, _), dev) in groups.iter().zip(peers.iter_mut()) {
        let g = gid_bytes(gid);
        let add = issue_add(&state, gid, 0, dev).await;
        alice.mls.stage(&g, &add.message).expect("staged");
        let made = alice
            .mls
            .commit_refs(&g, &[hex::decode(&add.r#ref).expect("ref")], false)
            .expect("commit");
        commits.push((gid.clone(), add, made));
    }
    let sent =
        join_all(commits.iter().map(|(gid, add, made)| {
            send(&state, &alice, "alice", gid, req(0, add.id, &[add], made))
        }))
        .await;
    assert!(sent.iter().all(Result::is_ok), "every Add accepted");
    let fetched = join_all(peers.iter().zip(groups.iter()).enumerate().map(
        |(i, (dev, (gid, _)))| {
            let state = state.clone();
            async move { welcome_of(&state, dev, &named(i), gid).await }
        },
    ))
    .await;
    for (((gid, _), dev), (part, t)) in groups.iter().zip(peers.iter_mut()).zip(fetched) {
        dev.mls.join_welcome(&part, &t).expect("joined");
        assert_eq!(dev.mls.epoch(&gid_bytes(gid)), Some(1));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "load"]
async fn two_hundred_concurrent_joins_hold() {
    each_db("e2ee_load_joins", two_hundred_joins).await;
}

fn name_of(i: u8) -> &'static str {
    if i <= CROWD / 2 { "alice" } else { "bob" }
}

/// One DM group of `CROWD` devices, all at epoch 1.
async fn crowd(state: &AppState) -> (Vec<Dev>, String) {
    let t = state.clock.unix();
    user(state, "alice").await;
    user(state, "bob").await;
    let mut devs: Vec<Dev> = (1..=CROWD).map(|i| Dev::new(name_of(i), i)).collect();
    for (i, dev) in devs.iter_mut().enumerate() {
        let name = name_of(i as u8 + 1);
        register(
            state,
            session(state, name, &format!("t{i}"), 0),
            dev.body(t, None),
        )
        .await
        .expect("device");
    }
    let (gid, ext) = dm_group(state, "alice", "bob", 0, &devs[0].id).await;
    let g = gid_bytes(&gid);
    let ds = ds_pub(state).await;
    let made = devs[0].mls.create_group(g, &ext, &ds).expect("group");
    put(state, device(&devs[0], "alice"), &gid, &made)
        .await
        .expect("live");
    let mut adds = Vec::new();
    for dev in devs.iter_mut().skip(1) {
        adds.push(issue_add(state, &gid, 0, dev).await);
    }
    for add in &adds {
        devs[0].mls.stage(&g, &add.message).expect("staged");
    }
    let refs: Vec<Vec<u8>> = adds
        .iter()
        .map(|a| hex::decode(&a.r#ref).expect("ref"))
        .collect();
    let made = devs[0].mls.commit_refs(&g, &refs, false).expect("commit");
    let after = adds.iter().map(|a| a.id).max().unwrap_or(0);
    let all: Vec<_> = adds.iter().collect();
    send(state, &devs[0], "alice", &gid, req(0, after, &all, &made))
        .await
        .map_err(|_| "refused")
        .expect("added");
    devs[0].mls.confirm(&g).expect("confirmed");
    let gid_ref = &gid;
    let fetched = join_all(devs.iter().enumerate().skip(1).map(|(i, dev)| async move {
        welcome_of(state, dev, name_of(i as u8 + 1), gid_ref).await
    }))
    .await;
    for (dev, (part, t)) in devs.iter_mut().skip(1).zip(fetched) {
        dev.mls.join_welcome(&part, &t).expect("joined");
    }
    (devs, gid)
}

async fn last_id(state: &AppState, gid: &str) -> i64 {
    sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM e2ee_handshakes WHERE group_id = $1")
        .bind(gid)
        .fetch_one(&state.db)
        .await
        .expect("last id")
}

async fn epoch_of(state: &AppState, gid: &str) -> i64 {
    sqlx::query_scalar("SELECT epoch FROM e2ee_groups WHERE id = $1")
        .bind(gid)
        .fetch_one(&state.db)
        .await
        .expect("epoch")
}

/// Every device but the winner drops its own commit and takes the winner's.
fn follow(devs: &mut [Dev], g: &[u8; 16], winner: usize, commit: &[u8], mine: &[usize]) {
    for (i, dev) in devs.iter_mut().enumerate() {
        if i == winner {
            continue;
        }
        if mine.contains(&i) {
            dev.mls.discard(g);
        }
        dev.mls.stage(g, commit).expect("staged");
        dev.mls.merge(g).expect("merged");
    }
}

async fn fifty_committers(state: AppState) {
    let state = roomy(state);
    let (mut devs, gid) = crowd(&state).await;
    let g = gid_bytes(&gid);
    let slots = join_all(devs.iter().enumerate().map(|(i, dev)| {
        self_update(
            State(state.clone()),
            device(dev, name_of(i as u8 + 1)),
            Path(gid.clone()),
        )
    }))
    .await;
    let opened = slots.iter().filter(|s| s.is_ok()).count();
    assert_eq!(opened, 1, "one slot at a time");
    for s in slots.iter().filter_map(|s| s.as_ref().err()) {
        assert!(s.status().is_client_error(), "{:?}", s.status());
    }
    let start = epoch_of(&state, &gid).await;
    let mut left: Vec<usize> = (0..devs.len()).collect();
    while !left.is_empty() {
        let epoch = epoch_of(&state, &gid).await;
        let after = last_id(&state, &gid).await;
        let made: Vec<(usize, CommitOut)> = left
            .iter()
            .map(|&i| (i, devs[i].mls.self_update(&g, &[]).expect("update")))
            .collect();
        let results = join_all(made.iter().map(|(i, m)| {
            send(
                &state,
                &devs[*i],
                name_of(*i as u8 + 1),
                &gid,
                req(epoch, after, &[], m),
            )
        }))
        .await;
        let mut winners = Vec::new();
        for ((i, _), r) in made.iter().zip(&results) {
            match r {
                Ok(_) => winners.push(*i),
                Err(Refused::Stale { .. }) => {}
                Err(Refused::Changed { .. }) => panic!("no removal was issued"),
                Err(Refused::Error(e)) => panic!("refused: {:?} {}", e.status(), e.error()),
            }
        }
        assert_eq!(winners.len(), 1, "exactly one commit takes each epoch");
        let winner = winners[0];
        let commit = &made
            .iter()
            .find(|(i, _)| *i == winner)
            .expect("winner")
            .1
            .commit;
        devs[winner].mls.confirm(&g).expect("confirmed");
        follow(&mut devs, &g, winner, commit, &left);
        left.retain(|i| *i != winner);
    }
    assert_eq!(epoch_of(&state, &gid).await, start + i64::from(CROWD));
    // Resyncs that lose a race don't count toward the day's resyncs (one here).
    let mut left: Vec<usize> = (1..=20).collect();
    while !left.is_empty() {
        let Json(info) = group_info(
            State(state.clone()),
            device(&devs[0], "alice"),
            Path(gid.clone()),
            Query(GroupInfoQuery { resync: None }),
        )
        .await
        .expect("info");
        let gi = URL_SAFE_NO_PAD.decode(&info.group_info).expect("info");
        let t = URL_SAFE_NO_PAD.decode(&info.tree).expect("tree");
        let mut fresh: Vec<(usize, MlsDevice, CommitOut)> = left
            .iter()
            .map(|&i| {
                let mut d = MlsDevice::new(
                    devs[i].mls.identity().clone(),
                    Some(devs[i].mls.signer_secret()),
                )
                .expect("device");
                let out = d.external_join(&gi, &t).expect("join");
                (i, d, out)
            })
            .collect();
        let results = join_all(fresh.iter().map(|(i, _, out)| {
            external_commit(
                State(state.clone()),
                device(&devs[*i], name_of(*i as u8 + 1)),
                Path(gid.clone()),
                Json(ExternalReq {
                    epoch: info.epoch,
                    commit: URL_SAFE_NO_PAD.encode(&out.commit),
                    group_info: URL_SAFE_NO_PAD.encode(&out.group_info),
                }),
            )
        }))
        .await;
        let mut winners = Vec::new();
        for ((i, _, _), r) in fresh.iter().zip(&results) {
            match r {
                Ok(_) => winners.push(*i),
                Err(Refused::Stale { .. }) => {}
                Err(Refused::Changed { .. }) => panic!("no removal was issued"),
                Err(Refused::Error(e)) => panic!("resync refused: {:?} {}", e.status(), e.error()),
            }
        }
        assert_eq!(winners.len(), 1, "exactly one resync takes each epoch");
        let winner = winners[0];
        let (_, mut d, out) = fresh.remove(
            fresh
                .iter()
                .position(|(i, _, _)| *i == winner)
                .expect("winner"),
        );
        d.confirm(&g).expect("confirmed");
        devs[winner].mls = d;
        follow(&mut devs, &g, winner, &out.commit, &[]);
        left.retain(|i| *i != winner);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "load"]
async fn fifty_concurrent_committers_hold() {
    each_db("e2ee_load_commits", fifty_committers).await;
}
