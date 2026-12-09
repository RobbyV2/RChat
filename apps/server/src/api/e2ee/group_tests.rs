use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use rchat_e2ee::codec::{Audience, RChatGroup};
use sqlx::Row;

use super::E2eeDevice;
use super::groups::{GroupPut, get_group, put_group};
use super::tests::{Dev, b64, refused, register, session, state_of, user};
use crate::api::instance::Peer;
use crate::api::test_util::done;
use crate::e2ee::store::{Views, group_row, reserve_group};
use crate::state::AppState;

const SPACE: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

/// Alice and Bob, a DM space between them, a registered device each, and a group of the space
/// Alice's device is asked to create.
pub(super) async fn world(tag: &str) -> (AppState, std::path::PathBuf, Dev, Dev, String) {
    let (state, path) = state_of(tag).await;
    let t = state.clock.unix();
    for name in ["alice", "bob", "carol"] {
        user(&state, name).await;
    }
    let dm: i64 =
        sqlx::query_scalar("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
            .fetch_one(&state.db)
            .await
            .expect("dm");
    sqlx::query("INSERT INTO e2ee_spaces(id, dm_id, generation, state, created_by, created_at, updated_at) VALUES($1, $2, 1, 'on', 'alice', $3, $3)")
        .bind(SPACE)
        .bind(dm)
        .bind(t)
        .execute(&state.db)
        .await
        .expect("space");
    let mut alice = Dev::new("alice", 1);
    let mut bob = Dev::new("bob", 2);
    register(
        &state,
        session(&state, "alice", "ta", 0),
        alice.body(t, None),
    )
    .await
    .expect("alice's device");
    register(&state, session(&state, "bob", "tb", 0), bob.body(t, None))
        .await
        .expect("bob's device");
    let gid = {
        let mut conn = state.db.acquire().await.expect("conn");
        reserve_group(&mut conn, SPACE, "dm", None, false, t)
            .await
            .expect("reserved")
    };
    sqlx::query("UPDATE e2ee_groups SET request_kind = 'create', request_device = $2, request_at = $3 WHERE id = $1")
        .bind(&gid)
        .bind(&alice.id)
        .bind(t)
        .execute(&state.db)
        .await
        .expect("asked");
    (state, path, alice, bob, gid)
}

pub(super) fn binding() -> RChatGroup {
    RChatGroup {
        instance: "localhost".to_string(),
        audience: Audience::Dm,
        space_id: [0x5a; 16],
        generation: 1,
        compliance: false,
        public: false,
        compliance_key: Vec::new(),
    }
}

pub(super) fn gid_bytes(gid: &str) -> [u8; 16] {
    hex::decode(gid).expect("hex").try_into().expect("16 bytes")
}

pub(super) fn device(dev: &Dev, name: &str) -> E2eeDevice {
    E2eeDevice {
        id: dev.id.clone(),
        username: name.to_string(),
        state: "pending".to_string(),
        _on: super::E2eeOn(()),
    }
}

pub(super) async fn put(
    state: &AppState,
    who: E2eeDevice,
    gid: &str,
    made: &(Vec<u8>, Vec<u8>),
) -> Result<i64, crate::api::ApiError> {
    put_group(
        State(state.clone()),
        Peer(None),
        HeaderMap::new(),
        who,
        Path(gid.to_string()),
        Json(GroupPut {
            group_info: b64(&made.0),
            tree: b64(&made.1),
        }),
    )
    .await
    .map(|Json(out)| out.epoch)
}

/// The group as `dev` makes it with `ext` and the delivery key `ds`, in a fresh MLS state.
fn made(dev: &Dev, gid: &str, ext: &RChatGroup, ds: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut fresh =
        rchat_e2ee::client::Device::new(dev.mls.identity().clone(), Some(dev.mls.signer_secret()))
            .expect("device");
    fresh.create_group(gid_bytes(gid), ext, ds).expect("group")
}

#[tokio::test]
async fn group_binding_checked_on_create() {
    let (state, path, alice, _bob, gid) = world("e2ee_group_binding").await;
    let ds = crate::e2ee::ds_keys(&state.db)
        .await
        .expect("keys")
        .signer
        .public();
    let invalid = || Some((StatusCode::BAD_REQUEST, "Invalid group".to_string()));
    let wrong = [
        RChatGroup {
            generation: 2,
            ..binding()
        },
        RChatGroup {
            audience: Audience::Everyone,
            ..binding()
        },
        RChatGroup {
            compliance: true,
            compliance_key: rchat_e2ee::ds::DsSigner::from_secret(&[7; 32]).public(),
            ..binding()
        },
        RChatGroup {
            public: true,
            ..binding()
        },
        RChatGroup {
            instance: "example.com".to_string(),
            ..binding()
        },
        RChatGroup {
            space_id: [0x5b; 16],
            ..binding()
        },
    ];
    for ext in &wrong {
        let res = put(
            &state,
            device(&alice, "alice"),
            &gid,
            &made(&alice, &gid, ext, &ds),
        )
        .await;
        assert_eq!(refused(res), invalid(), "{ext:?}");
    }
    let other_ds = rchat_e2ee::ds::DsSigner::from_secret(&[9; 32]).public();
    let res = put(
        &state,
        device(&alice, "alice"),
        &gid,
        &made(&alice, &gid, &binding(), &other_ds),
    )
    .await;
    assert_eq!(refused(res), invalid());
    let problems: i64 = sqlx::query_scalar(
        "SELECT count FROM e2ee_problems WHERE group_id = $1 AND kind = 'binding'",
    )
    .bind(&gid)
    .fetch_one(&state.db)
    .await
    .expect("counted");
    assert_eq!(problems, 7);
    assert_eq!(
        group_row(&state.db, &gid)
            .await
            .expect("row")
            .map(|g| g.state),
        Some("creating".to_string())
    );
    let epoch = put(
        &state,
        device(&alice, "alice"),
        &gid,
        &made(&alice, &gid, &binding(), &ds),
    )
    .await
    .expect("live");
    assert_eq!(epoch, 0);
    let row = group_row(&state.db, &gid)
        .await
        .expect("row")
        .expect("group");
    assert_eq!((row.state.as_str(), row.epoch, row.leaves), ("live", 0, 1));
    let leaf = sqlx::query("SELECT leaf, device_id FROM e2ee_leaves WHERE group_id = $1")
        .bind(&gid)
        .fetch_one(&state.db)
        .await
        .expect("leaf");
    assert_eq!(
        (
            leaf.try_get::<i64, _>(0).expect("leaf"),
            leaf.try_get::<String, _>(1).expect("device")
        ),
        (0, alice.id.clone())
    );
    let Json(seen) = get_group(
        State(state.clone()),
        device(&alice, "alice"),
        Path(gid.clone()),
    )
    .await
    .expect("seen");
    assert_eq!((seen.epoch, seen.pending_for_me), (0, false));
    let dm: i64 = sqlx::query_scalar("SELECT id FROM dms WHERE user_a = 'alice'")
        .fetch_one(&state.db)
        .await
        .expect("dm");
    assert_eq!(
        (seen.generation, seen.dm_id, seen.dm_users.clone()),
        (1, Some(dm), vec!["alice".to_string(), "bob".to_string()])
    );
    done(state, path).await;
}

#[tokio::test]
async fn only_the_requested_creator_may_create() {
    let (state, path, alice, bob, gid) = world("e2ee_group_creator").await;
    let ds = crate::e2ee::ds_keys(&state.db)
        .await
        .expect("keys")
        .signer
        .public();
    sqlx::query("INSERT INTO e2ee_pending(group_id, device_id, op, reason, due_at, created_at) VALUES($1, $2, 'add', 'join', 0, 0)")
        .bind(&gid)
        .bind(&bob.id)
        .execute(&state.db)
        .await
        .expect("pending");
    let bobs = made(&bob, &gid, &binding(), &ds);
    assert_eq!(
        refused(put(&state, device(&bob, "bob"), &gid, &bobs).await),
        Some((
            StatusCode::CONFLICT,
            "The group is already set up".to_string()
        ))
    );
    let Json(waiting) = get_group(State(state.clone()), device(&bob, "bob"), Path(gid.clone()))
        .await
        .expect("a pending device sees it");
    assert!(waiting.pending_for_me);
    let carol = Dev::new("carol", 3);
    let stranger = refused(put(&state, device(&carol, "carol"), &gid, &bobs).await);
    let missing = refused(put(&state, device(&carol, "carol"), &"00".repeat(16), &bobs).await);
    assert_eq!(
        stranger,
        Some((StatusCode::NOT_FOUND, "Not found".to_string()))
    );
    assert_eq!(stranger, missing);
    assert_eq!(
        refused(
            get_group(
                State(state.clone()),
                device(&carol, "carol"),
                Path(gid.clone())
            )
            .await
        ),
        stranger
    );
    let first = made(&alice, &gid, &binding(), &ds);
    let second = made(&alice, &gid, &binding(), &ds);
    let (a, b) = tokio::join!(
        put(&state, device(&alice, "alice"), &gid, &first),
        put(&state, device(&alice, "alice"), &gid, &second),
    );
    let mut outcomes = [a.map_err(|e| e.status()), b.map_err(|e| e.status())];
    outcomes.sort_by_key(|o| o.is_err());
    assert_eq!(outcomes, [Ok(0), Err(StatusCode::CONFLICT)]);
    let leaves: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_leaves WHERE group_id = $1")
        .bind(&gid)
        .fetch_one(&state.db)
        .await
        .expect("count");
    assert_eq!(leaves, 1);
    done(state, path).await;
}

#[tokio::test]
async fn views_reload_on_newer_epoch() {
    let (state, path, alice, _bob, gid) = world("e2ee_group_views").await;
    let ds = crate::e2ee::ds_keys(&state.db)
        .await
        .expect("keys")
        .signer
        .public();
    put(
        &state,
        device(&alice, "alice"),
        &gid,
        &made(&alice, &gid, &binding(), &ds),
    )
    .await
    .expect("live");
    let other = Views::default();
    let (epoch, view) = other.load(&state.db, &gid).await.expect("loaded");
    assert_eq!((epoch, view.epoch()), (0, 0));
    let (_, mut moved) = Views::shared().load(&state.db, &gid).await.expect("loaded");
    let mut ann = rchat_e2ee::client::Device::new(
        rchat_e2ee::codec::Identity {
            kind: rchat_e2ee::codec::Kind::Device,
            username: "bob".to_string(),
            device_id: "0b".repeat(16),
        },
        None,
    )
    .expect("device");
    let kp = ann
        .key_packages(1, false, state.clock.unix() as u64, 56)
        .expect("package")
        .remove(0);
    let keys = crate::e2ee::ds_keys(&state.db).await.expect("keys");
    let (proposed, _) = moved.add_proposal(&kp, &keys.signer).expect("proposal");
    moved.store_proposal(&proposed.message).expect("stored");
    sqlx::query("UPDATE e2ee_groups SET epoch = 1, public_state = $2 WHERE id = $1")
        .bind(&gid)
        .bind(moved.save())
        .execute(&state.db)
        .await
        .expect("written by another copy");
    let (epoch, view) = other.load(&state.db, &gid).await.expect("reloaded");
    assert_eq!(epoch, 1);
    assert_eq!(view.pending().expect("pending").len(), 1);
    done(state, path).await;
}
