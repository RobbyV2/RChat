use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;

use super::commit_tests::{live, req, send};
use super::group_tests::{device, gid_bytes};
use super::tests::{Dev, refused};
use super::upkeep::{
    MembersQuery, ProblemReq, ProblemsQuery, admin_problems, leave, members, problem, rejoin,
    self_update,
};
use crate::api::Authed;
use crate::api::test_util::{done, mem_user};
use crate::limits::Limits;
use crate::state::AppState;

async fn slot(
    state: &AppState,
    dev: &Dev,
    gid: &str,
) -> Result<(i64, i64, Vec<String>), crate::api::ApiError> {
    self_update(
        State(state.clone()),
        device(dev, "alice"),
        Path(gid.to_string()),
    )
    .await
    .map(|Json(s)| (s.epoch, s.after, s.refs))
}

#[tokio::test]
async fn self_updates_take_a_slot_and_are_paced() {
    let (state, path, alice, _bob, gid, mut mls) = live("e2ee_self_update").await;
    let state = state.with_limits(Arc::new(Limits {
        e2ee_rotations_per_day: 1,
        ..Limits::default()
    }));
    let g = gid_bytes(&gid);
    for epoch in 0..2 {
        let (at, after, refs) = slot(&state, &alice, &gid).await.expect("a slot");
        assert_eq!((at, refs.len()), (epoch, 0));
        assert_eq!(
            refused(slot(&state, &alice, &gid).await),
            Some((StatusCode::CONFLICT, "Try again".to_string())),
            "one slot at a time"
        );
        let made = mls.self_update(&g, &[]).expect("update");
        send(&state, &alice, "alice", &gid, req(at, after, &[], &made))
            .await
            .map_err(|_| "refused")
            .expect("updated");
        mls.confirm(&g).expect("confirmed");
    }
    assert_eq!(
        refused(slot(&state, &alice, &gid).await).map(|r| r.0),
        Some(StatusCode::TOO_MANY_REQUESTS)
    );
    let bob = Dev::new("bob", 2);
    let stranger = self_update(State(state.clone()), device(&bob, "bob"), Path(gid.clone())).await;
    assert_eq!(
        refused(stranger),
        Some((StatusCode::NOT_FOUND, "Not found".to_string()))
    );
    done(state, path).await;
}

#[tokio::test]
async fn leaving_is_housekeeping_and_rejoining_is_paced() {
    let (state, path, alice, _bob, gid, _mls) = live("e2ee_leave").await;
    let state = state.with_limits(Arc::new(Limits {
        e2ee_device_changes_per_day: 3,
        ..Limits::default()
    }));
    let who = || device(&alice, "alice");
    assert_eq!(
        refused(rejoin(State(state.clone()), who(), Path(gid.clone())).await),
        Some((
            StatusCode::BAD_REQUEST,
            "This device didn't leave the group".to_string()
        ))
    );
    let _ = leave(State(state.clone()), who(), Path(gid.clone()))
        .await
        .expect("left");
    let row: (String, i64, String) = sqlx::query_as(
        "SELECT op, urgent, reason FROM e2ee_pending WHERE group_id = $1 AND device_id = $2",
    )
    .bind(&gid)
    .bind(&alice.id)
    .fetch_one(&state.db)
    .await
    .expect("pending");
    assert_eq!(row, ("remove".to_string(), 0, "left".to_string()));
    let _ = rejoin(State(state.clone()), who(), Path(gid.clone()))
        .await
        .expect("rejoined");
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_left WHERE group_id = $1")
        .bind(&gid)
        .fetch_one(&state.db)
        .await
        .expect("count");
    assert_eq!(left, 0);
    for _ in 0..5 {
        let _ = leave(State(state.clone()), who(), Path(gid.clone()))
            .await
            .expect("leaving is never paced");
    }
    let _ = rejoin(State(state.clone()), who(), Path(gid.clone()))
        .await
        .expect("a second rejoin");
    let _ = leave(State(state.clone()), who(), Path(gid.clone())).await;
    assert_eq!(
        refused(rejoin(State(state.clone()), who(), Path(gid.clone())).await).map(|r| r.0),
        Some(StatusCode::TOO_MANY_REQUESTS),
        "the registration of the world counted too"
    );
    done(state, path).await;
}

#[tokio::test]
async fn problems_are_counted_paced_and_listed_for_the_site_admin_only() {
    let (state, path, alice, _bob, gid, _mls) = live("e2ee_problems").await;
    let state = state.with_limits(Arc::new(Limits {
        e2ee_problems_per_day: 1,
        ..Limits::default()
    }));
    let report = |kind: &str, detail: String| {
        let state = state.clone();
        let who = device(&alice, "alice");
        let gid = gid.clone();
        let kind = kind.to_string();
        async move {
            problem(
                State(state),
                who,
                Path(gid),
                Json(ProblemReq {
                    kind,
                    epoch: 0,
                    detail,
                }),
            )
            .await
            .map(|_| ())
        }
    };
    assert_eq!(
        refused(report("other", String::new()).await).map(|r| r.0),
        Some(StatusCode::BAD_REQUEST)
    );
    assert_eq!(
        refused(report("decrypt", "x".repeat(501)).await).map(|r| r.0),
        Some(StatusCode::BAD_REQUEST)
    );
    report("decrypt", "x".repeat(500)).await.expect("counted");
    assert_eq!(
        refused(report("decrypt", String::new()).await).map(|r| r.0),
        Some(StatusCode::TOO_MANY_REQUESTS)
    );
    let list = |admin: bool| {
        let state = state.clone();
        async move {
            admin_problems(
                State(state),
                Authed(mem_user("root", admin)),
                Query(ProblemsQuery { offset: None }),
            )
            .await
            .map(|Json(l)| {
                l.iter()
                    .map(|p| (p.group_id.clone(), p.kind.clone(), p.count))
                    .collect::<Vec<_>>()
            })
        }
    };
    assert_eq!(
        refused(list(false).await),
        Some((StatusCode::NOT_FOUND, "Not found".to_string()))
    );
    assert_eq!(
        list(true).await.expect("listed"),
        [(gid.clone(), "decrypt".to_string(), 1)]
    );
    done(state, path).await;
}

#[tokio::test]
async fn the_member_list_is_for_devices_in_the_group() {
    let (state, path, alice, bob, gid, _mls) = live("e2ee_members").await;
    let res = members(
        State(state.clone()),
        device(&alice, "alice"),
        Path(gid.clone()),
        Query(MembersQuery { cursor: None }),
    )
    .await
    .expect("members");
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .expect("body");
    let page: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(
        page,
        serde_json::json!({"members": [{"leaf": 0, "username": "alice", "device_id": alice.id, "kind": "device"}], "guests": 0})
    );
    let pending = members(
        State(state.clone()),
        device(&bob, "bob"),
        Path(gid.clone()),
        Query(MembersQuery { cursor: None }),
    )
    .await;
    assert_eq!(
        refused(pending).map(|r| r.0),
        Some(StatusCode::NOT_FOUND),
        "waiting to be added is not being in"
    );
    done(state, path).await;
}
