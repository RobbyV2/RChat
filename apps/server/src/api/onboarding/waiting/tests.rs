use axum::http::StatusCode;
use rchat_automation::onboarding::{Requirements, Rule, Rules};

use super::*;
use crate::api::access::perms::Perm;
use crate::api::onboarding::members::{AgreeReq, agree_rules, check_onboarding};
use crate::api::servers::join_server;
use crate::api::test_util::{add_member, each_db, mem_user};
use crate::db::NewUser;

async fn exec(db: &Db, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(db)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn one(db: &Db, sql: &str) -> i64 {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(db)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .try_get(0)
        .expect("a number")
}

/// Club, made by `alice`, with `kim` holding Kick through a role below `mgr`, who manages
/// channels; onboarding asks new members to agree to one rule, and a moderator approves them.
async fn club(state: &AppState) {
    let db = &state.db;
    exec(db, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)").await;
    exec(
        db,
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 1)",
    )
    .await;
    for name in ["alice", "kim", "mgr", "frank", "gail"] {
        NewUser::plain(name).at(1).add(db).await;
    }
    add_member(db, "club", "alice", 1, 0, 1).await;
    for name in ["kim", "mgr"] {
        add_member(db, "club", name, 0, 0, 1).await;
    }
    let role = |name: &str, perms: i64, position: i64| {
        format!(
            "INSERT INTO roles(server, name, color, perms, position) VALUES('club', '{name}', '#ffffff', {perms}, {position}) RETURNING id"
        )
    };
    let kick = one(db, &role("kickers", Perm::Kick as i64, 1)).await;
    let mgr = one(db, &role("managers", Perm::ManageChannels as i64, 2)).await;
    for (who, id) in [("kim", kick), ("mgr", mgr)] {
        exec(
            db,
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', '{who}', {id})"
            ),
        )
        .await;
    }
    let config = rchat_automation::onboarding::Onboarding {
        enabled: true,
        requirements: Requirements {
            approval: true,
            ..Requirements::default()
        },
        rules: Rules {
            version: 0,
            intro: String::new(),
            items: vec![Rule {
                id: "kind".into(),
                text: "Be kind".into(),
            }],
        },
        ..Default::default()
    };
    let _ = crate::api::onboarding::put_onboarding(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Path("club".to_string()),
        Json(config),
    )
    .await
    .expect("alice saves");
}

async fn join(state: &AppState, who: &str) {
    let _ = join_server(
        State(state.clone()),
        Authed(mem_user(who, false)),
        Path("club".to_string()),
        None,
    )
    .await
    .expect("joins");
}

async fn listed(
    state: &AppState,
    by: &str,
    query: &str,
) -> Result<(Vec<String>, Option<String>), ApiError> {
    list_waiting(
        State(state.clone()),
        Authed(mem_user(by, false)),
        Path("club".to_string()),
        RawQuery(Some(query.to_string())),
    )
    .await
    .map(|Paged(list, next)| (list.into_iter().map(|w| w.user.username).collect(), next))
}

async fn let_in(
    state: &AppState,
    by: &str,
    who: &str,
    anyway: bool,
) -> Result<MemberGate, ApiError> {
    admit(
        State(state.clone()),
        Authed(mem_user(by, false)),
        Path(("club".to_string(), who.to_string())),
        Some(Json(AdmitReq { anyway })),
    )
    .await
    .map(|Json(g)| g)
}

async fn send_back(state: &AppState, by: &str, who: &str) -> Result<MemberGate, ApiError> {
    hold(
        State(state.clone()),
        Authed(mem_user(by, false)),
        Path(("club".to_string(), who.to_string())),
        Some(Json(HoldReq {
            reason: Some("Spam links".into()),
        })),
    )
    .await
    .map(|Json(g)| g)
}

async fn gate(state: &AppState, who: &str) -> i64 {
    one(
        &state.db,
        &format!("SELECT gate FROM members WHERE server = 'club' AND username = '{who}'"),
    )
    .await
}

fn kinds(g: &MemberGate) -> Vec<String> {
    g.missing
        .iter()
        .map(|m| {
            serde_json::to_value(m).expect("json")["kind"]
                .as_str()
                .expect("kind")
                .to_string()
        })
        .collect()
}

#[tokio::test]
async fn kick_holders_page_through_the_waiting_list() {
    for (state, _db) in each_db("waiting_list").await {
        club(&state).await;
        join(&state, "frank").await;
        join(&state, "gail").await;
        assert_eq!(
            listed(&state, "mgr", "").await.expect_err("no Kick").0,
            StatusCode::FORBIDDEN
        );
        let (first, next) = listed(&state, "kim", "limit=1").await.expect("a page");
        assert_eq!(first, ["frank"]);
        let next = next.expect("more");
        let (second, last) = listed(&state, "kim", &format!("limit=1&cursor={next}"))
            .await
            .expect("the next page");
        assert_eq!((second, last), (vec!["gail".to_string()], None));
        assert_eq!(waiting_count(&state.db, "club").await.expect("count"), 2);
        let members = |q: &str| {
            let state = state.clone();
            let q = q.to_string();
            async move {
                crate::api::servers::list_members(
                    State(state),
                    crate::api::MaybeAuthed(Some(mem_user("alice", false))),
                    axum::http::HeaderMap::new(),
                    Path("club".to_string()),
                    RawQuery(Some(q)),
                )
                .await
                .map(|Paged(list, _)| {
                    list.into_iter()
                        .map(|m| m.user.username)
                        .collect::<Vec<_>>()
                })
                .expect("members")
            }
        };
        let shown = members("").await;
        assert!(shown.contains(&"kim".to_string()));
        assert!(
            !shown.contains(&"frank".to_string()),
            "a waiting member isn't listed"
        );
        assert!(members("q=fra&suggest=true").await.is_empty());
        let_in(&state, "kim", "frank", true).await.expect("in");
        assert!(members("").await.contains(&"frank".to_string()));
    }
}

#[tokio::test]
async fn let_in_ends_a_hold_and_counts_as_approval() {
    for (state, _db) in each_db("waiting_admit").await {
        club(&state).await;
        join(&state, "frank").await;
        let pending = let_in(&state, "kim", "frank", false).await.expect("let in");
        assert_eq!(pending.state, GateState::Pending, "the rules are left");
        assert_eq!(kinds(&pending), ["rules"]);
        let mut rx = state.hub.subscribe();
        let agreed = agree_rules(
            State(state.clone()),
            Authed(mem_user("frank", false)),
            Path("club".to_string()),
            Json(AgreeReq { version: 1 }),
        )
        .await
        .expect("agrees")
        .0;
        assert_eq!(agreed.state, GateState::In, "approval was given");
        let counts: Vec<i64> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|ev| match ev {
                WsEvent::PendingCount { server: _, count } => Some(count),
                _ => None,
            })
            .collect();
        assert_eq!(counts, [0]);

        join(&state, "gail").await;
        let anyway = let_in(&state, "kim", "gail", true).await.expect("anyway");
        assert_eq!(anyway.state, GateState::In);
        assert_eq!(
            one(&state.db, "SELECT COUNT(*) FROM audit_log WHERE action IN ('member.admit', 'member.admit_override')").await,
            2
        );
    }
}

#[tokio::test]
async fn a_hold_survives_checks_rejoins_and_the_switch() {
    for (state, _db) in each_db("waiting_hold").await {
        club(&state).await;
        join(&state, "frank").await;
        let_in(&state, "kim", "frank", true).await.expect("in");
        assert_eq!(
            send_back(&state, "kim", "mgr")
                .await
                .expect_err("mgr ranks above kim")
                .0,
            StatusCode::FORBIDDEN
        );
        let held = send_back(&state, "kim", "frank").await.expect("held");
        assert_eq!(
            (held.state, kinds(&held)),
            (GateState::Held, vec!["held".to_string()])
        );
        assert_eq!(gate(&state, "frank").await, 2);
        let checked = check_onboarding(
            State(state.clone()),
            Authed(mem_user("frank", false)),
            Path("club".to_string()),
        )
        .await
        .expect("checks")
        .0;
        assert_eq!(checked.state, GateState::Held);
        exec(
            &state.db,
            "UPDATE settings SET value = '0' WHERE key = 'server_onboarding'",
        )
        .await;
        crate::api::Settings::forget(&state.db);
        assert_eq!(listed(&state, "kim", "").await.expect("list").0, ["frank"]);
        let in_again = let_in(&state, "kim", "frank", false).await.expect("let in");
        assert_eq!(
            in_again.state,
            GateState::In,
            "with onboarding off a hold is all that waits"
        );
        assert_eq!(
            one(
                &state.db,
                "SELECT COUNT(*) FROM audit_log WHERE action = 'member.hold'"
            )
            .await,
            1
        );
        let held = send_back(&state, "alice", "mgr")
            .await
            .expect("the admin holds mgr");
        assert_eq!(held.state, GateState::Held);
        assert_eq!(
            crate::api::access::plain_member_perms(&state.db, "club", "mgr")
                .await
                .expect("rank")
                & Perm::ManageChannels as i64,
            Perm::ManageChannels as i64,
            "a held member keeps their rank"
        );
    }
}

async fn bulk(state: &AppState, by: &str, before: i64) -> Result<i64, ApiError> {
    admit_all(
        State(state.clone()),
        Authed(mem_user(by, false)),
        Path("club".into()),
        Json(AdmitAllReq { before }),
    )
    .await
    .map(|Json(r)| r.count)
}

#[tokio::test]
async fn bulk_admission_checks_kick_rank_holds_cutoff_and_one_audit() {
    for (state, _db) in each_db("waiting_bulk").await {
        club(&state).await;
        join(&state, "frank").await;
        join(&state, "gail").await;
        assert_eq!(
            bulk(&state, "mgr", i64::MAX).await.expect_err("no Kick").0,
            StatusCode::FORBIDDEN
        );
        send_back(&state, "kim", "gail").await.expect("hold");
        exec(&state.db, "UPDATE members SET gate=1 WHERE username='mgr'").await;
        exec(
            &state.db,
            "UPDATE members SET joined_at=50 WHERE username='frank'",
        )
        .await;
        assert_eq!(bulk(&state, "kim", 50).await.expect("cutoff"), 0);
        let mut rx = state.hub.subscribe();
        assert_eq!(bulk(&state, "kim", 51).await.expect("everyone"), 1);
        assert_eq!(gate(&state, "frank").await, 0);
        assert_eq!(gate(&state, "mgr").await, 1);
        assert_eq!(gate(&state, "gail").await, 2);
        assert_eq!(bulk(&state, "kim", i64::MAX).await.expect("repeat"), 0);
        assert_eq!(
            one(
                &state.db,
                "SELECT COUNT(*) FROM audit_log WHERE action='member.admit_all'"
            )
            .await,
            1
        );
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, WsEvent::MemberJoined { .. }))
        );
        assert!(events.iter().any(|e| matches!(e,WsEvent::MemberGate{username,state:GateState::In,..} if username=="frank")));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, WsEvent::PendingCount { count: 2, .. }))
        );
    }
}

#[tokio::test]
async fn bulk_admission_is_bounded_and_site_counts_are_private() {
    use crate::api::admin::gated_counts;
    for (state, _db) in each_db("waiting_cap").await {
        club(&state).await;
        for i in 0..501 {
            let name = format!("join{i:03}");
            NewUser::plain(&name).at(1).add(&state.db).await;
        }
        exec(&state.db,"INSERT INTO members(server,username,joined_at,gate) SELECT 'club', username, 1, 1 FROM users WHERE username LIKE 'join%'").await;
        exec(&state.db, "UPDATE members SET gate=3 WHERE username='mgr'").await;
        exec(&state.db, "UPDATE members SET gate=2 WHERE username='kim'").await;
        let get = |admin| gated_counts(State(state.clone()), Authed(mem_user("alice", admin)));
        assert_eq!(
            get(false).await.expect_err("admin only").0,
            StatusCode::NOT_FOUND
        );
        let Json(c) = get(true).await.expect("counts");
        assert_eq!((c.pending, c.held, c.rules_locked), (501, 1, 1));
        assert_eq!(bulk(&state, "alice", 2).await.expect("first"), 500);
        assert_eq!(gate(&state, "join500").await, 1);
        assert_eq!(bulk(&state, "alice", 2).await.expect("last"), 1);
        let Json(c) = get(true).await.expect("counts");
        assert_eq!((c.pending, c.held, c.rules_locked), (0, 1, 1));
    }
}
