use axum::http::{HeaderMap, StatusCode};
use rchat_automation::onboarding::{Choice, Pick, Question, Requirements, Rule, Rules, When};
use serde_json::json;

use super::*;
use crate::api::MaybeAuthed;
use crate::api::servers::{end_membership, join_server};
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

/// Club, made by `alice`, with `artists` and `musicians` roles a question gives, and its
/// onboarding: one rule and one required question asked before joining. `frank` is an account
/// that isn't a member.
struct Club {
    state: AppState,
    artists: i64,
    musicians: i64,
}

fn choice(id: &str, role: i64) -> Choice {
    Choice {
        id: id.into(),
        label: id.into(),
        roles: vec![Id::Num(role)],
        ..Choice::default()
    }
}

impl Club {
    async fn new(state: AppState) -> Club {
        let db = &state.db;
        exec(db, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)").await;
        exec(
            db,
            "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 1)",
        )
        .await;
        exec(db, "UPDATE servers SET system_channel_id = (SELECT id FROM channels WHERE server = 'club') WHERE name = 'club'").await;
        for name in ["alice", "frank"] {
            NewUser::plain(name).at(1).add(db).await;
        }
        add_member(db, "club", "alice", 1, 0, 1).await;
        let role = |name: &str| {
            format!(
                "INSERT INTO roles(server, name, color, perms, position) VALUES('club', '{name}', '#ffffff', 0, 1) RETURNING id"
            )
        };
        let artists = one(db, &role("artists")).await;
        let musicians = one(db, &role("musicians")).await;
        let club = Club {
            state,
            artists,
            musicians,
        };
        club.save(Requirements::default()).await;
        club
    }

    async fn save(&self, requirements: Requirements) {
        let config = Onboarding {
            enabled: true,
            requirements,
            rules: Rules {
                version: 0,
                intro: String::new(),
                items: vec![Rule {
                    id: "kind".into(),
                    text: "Be kind".into(),
                }],
            },
            questions: vec![Question {
                id: "why".into(),
                title: "Why are you here?".into(),
                kind: Pick::Single,
                required: true,
                when: When::Before,
                options: vec![choice("art", self.artists), choice("music", self.musicians)],
                ..Question::default()
            }],
            ..Onboarding::default()
        };
        let _ = crate::api::onboarding::put_onboarding(
            State(self.state.clone()),
            Authed(mem_user("alice", false)),
            Path("club".to_string()),
            Json(config),
        )
        .await
        .expect("alice saves");
    }

    async fn join(
        &self,
        sent: Option<serde_json::Value>,
    ) -> Result<crate::api::ServerDetail, ApiError> {
        let body = json!({ "onboarding": sent });
        join_server(
            State(self.state.clone()),
            Authed(mem_user("frank", false)),
            Path("club".to_string()),
            Some(Json(serde_json::from_value(body).expect("a join"))),
        )
        .await
        .map(|Json(d)| d)
    }

    async fn gate(&self) -> i64 {
        one(
            &self.state.db,
            "SELECT gate FROM members WHERE server = 'club' AND username = 'frank'",
        )
        .await
    }

    async fn roles(&self) -> Vec<i64> {
        sqlx::query("SELECT role_id FROM user_roles WHERE server = 'club' AND username = 'frank' ORDER BY role_id")
            .fetch_all(&self.state.db)
            .await
            .expect("roles")
            .iter()
            .map(|r| r.get::<i64, _>(0))
            .collect()
    }

    async fn notices(&self) -> i64 {
        one(
            &self.state.db,
            "SELECT COUNT(*) FROM messages WHERE kind = 'join' AND author = 'frank'",
        )
        .await
    }

    async fn agree(&self, version: u32) -> Result<MyOnboarding, ApiError> {
        agree_rules(
            State(self.state.clone()),
            Authed(mem_user("frank", false)),
            Path("club".to_string()),
            Json(AgreeReq { version }),
        )
        .await
        .map(|Json(m)| m)
    }

    async fn answer(&self, picks: serde_json::Value) -> Result<MyOnboarding, ApiError> {
        put_answers(
            State(self.state.clone()),
            Authed(mem_user("frank", false)),
            Path("club".to_string()),
            Json(serde_json::from_value(json!({ "answers": picks })).expect("answers")),
        )
        .await
        .map(|Json(m)| m)
    }

    async fn leave(&self) {
        let mut conn = self.state.db.acquire().await.expect("conn");
        end_membership(
            &mut conn,
            "club",
            "frank",
            crate::automations::members::Left::Leave,
            self.state.clock.unix(),
        )
        .await
        .expect("leave")
        .expect("a member");
    }
}

fn kinds(missing: &[Missing]) -> Vec<String> {
    missing
        .iter()
        .map(|m| {
            serde_json::to_value(m).expect("json")["kind"]
                .as_str()
                .expect("kind")
                .to_string()
        })
        .collect()
}

fn joined_events(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> (usize, Vec<GateState>) {
    let mut joined = 0;
    let mut gates = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        match ev {
            WsEvent::MemberJoined { server: _, member } if member.user.username == "frank" => {
                joined += 1
            }
            WsEvent::MemberGate {
                server: _,
                username: _,
                state,
                missing: _,
            } => gates.push(state),
            _ => {}
        }
    }
    (joined, gates)
}

#[tokio::test]
async fn a_joiner_who_agrees_and_answers_first_is_in_at_once() {
    for (state, _db) in each_db("onb_join_ready").await {
        let club = Club::new(state).await;
        let mut rx = club.state.hub.subscribe();
        let detail = club
            .join(Some(
                json!({ "rules_version": 1, "answers": { "why": ["art"] } }),
            ))
            .await
            .expect("joins");
        assert_eq!(detail.gate, None);
        assert_eq!(club.gate().await, 0);
        assert_eq!(club.roles().await, [club.artists]);
        assert_eq!(club.notices().await, 1);
        assert_eq!(joined_events(&mut rx).0, 1);
    }
}

#[tokio::test]
async fn a_joiner_waits_until_they_agree_and_answer() {
    for (state, _db) in each_db("onb_join_steps").await {
        let club = Club::new(state).await;
        let mut rx = club.state.hub.subscribe();
        let detail = club.join(None).await.expect("joins");
        let gate = detail.gate.expect("waiting");
        assert_eq!(gate.state, GateState::Pending);
        assert_eq!(kinds(&gate.missing), ["rules", "questions"]);
        assert_eq!((club.gate().await, club.notices().await), (1, 0));
        assert_eq!(joined_events(&mut rx), (0, vec![GateState::Pending]));

        let stale = club.agree(0).await.expect_err("an old version");
        assert_eq!(stale.0, StatusCode::CONFLICT);
        let agreed = club.agree(1).await.expect("agrees");
        assert_eq!(
            (agreed.state, kinds(&agreed.missing)),
            (GateState::Pending, vec!["questions".to_string()])
        );
        let bad = club
            .answer(json!({ "why": ["art", "music"] }))
            .await
            .expect_err("two picks");
        assert_eq!(bad.0, StatusCode::BAD_REQUEST);
        let answered = club
            .answer(json!({ "why": ["art"] }))
            .await
            .expect("answers");
        assert_eq!(answered.state, GateState::In);
        assert_eq!(answered.roles_added, [club.artists]);
        assert_eq!((club.gate().await, club.notices().await), (0, 1));
        assert_eq!(
            joined_events(&mut rx),
            (1, vec![GateState::Pending, GateState::In])
        );

        let me = crate::api::onboarding::get_onboarding(
            State(club.state.clone()),
            MaybeAuthed(Some(mem_user("frank", false))),
            HeaderMap::new(),
            Path("club".to_string()),
        )
        .await
        .expect("reads")
        .0
        .me
        .expect("a member reads their own");
        assert_eq!((me.state, me.rules_version), (GateState::In, Some(1)));
    }
}

#[tokio::test]
async fn changed_answers_take_back_only_what_onboarding_gave() {
    for (state, _db) in each_db("onb_answers_roles").await {
        let club = Club::new(state).await;
        club.join(Some(
            json!({ "rules_version": 1, "answers": { "why": ["art"] } }),
        ))
        .await
        .expect("joins");
        exec(
            &club.state.db,
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', 'frank', {})",
                club.musicians
            ),
        )
        .await;
        let changed = club
            .answer(json!({ "why": ["music"] }))
            .await
            .expect("answers");
        assert_eq!(
            (changed.roles_added, changed.roles_removed),
            (vec![], vec![club.artists])
        );
        assert_eq!(club.roles().await, [club.musicians]);
        let none = club.answer(json!({})).await.expect("answers");
        assert!(
            none.roles_removed.is_empty(),
            "a role given another way stays"
        );
        assert_eq!(club.roles().await, [club.musicians]);
        exec(
            &club.state.db,
            &format!(
                "UPDATE roles SET perms = {} WHERE id = {}",
                crate::api::access::perms::Perm::Kick as i64,
                club.artists
            ),
        )
        .await;
        exec(
            &club.state.db,
            "UPDATE server_onboarding SET owner = 'nobody'",
        )
        .await;
        let refused = club
            .answer(json!({ "why": ["art"] }))
            .await
            .expect("answers");
        assert!(
            refused.roles_added.is_empty(),
            "a role with permissions isn't given"
        );
    }
}

#[tokio::test]
async fn waiting_times_pass_on_the_sweep() {
    for (state, _db) in each_db("onb_sweep").await {
        let clock = crate::clock::Clock::fixed(crate::db::now());
        let club = Club::new(state.with_clock(clock.clone())).await;
        club.save(Requirements {
            member_minutes: 10,
            ..Requirements::default()
        })
        .await;
        let gate = club
            .join(Some(
                json!({ "rules_version": 1, "answers": { "why": ["art"] } }),
            ))
            .await
            .expect("joins")
            .gate
            .expect("waits");
        assert_eq!(kinds(&gate.missing), ["member_time"]);
        assert_eq!(admit_due(&club.state).await.expect("sweep"), 0);
        clock.advance(11 * 60);
        assert_eq!(admit_due(&club.state).await.expect("sweep"), 1);
        assert_eq!((club.gate().await, club.notices().await), (0, 1));
        assert_eq!(admit_due(&club.state).await.expect("sweep"), 0);
    }
}

#[tokio::test]
async fn made_memberships_and_the_site_switch_ask_nothing() {
    for (state, _db) in each_db("onb_managed").await {
        let club = Club::new(state).await;
        let staff = mem_user("root", true);
        let admin = staff.staff().expect("a site admin");
        NewUser::plain("root").at(1).add(&club.state.db).await;
        exec(
            &club.state.db,
            "UPDATE users SET is_site_admin = 1 WHERE username = 'root'",
        )
        .await;
        crate::api::servers::add_for(&club.state, admin, "club", "frank", &[])
            .await
            .expect("added");
        assert_eq!(club.gate().await, 0);
        club.leave().await;
        exec(
            &club.state.db,
            "UPDATE settings SET value = '0' WHERE key = 'server_onboarding'",
        )
        .await;
        crate::api::Settings::forget(&club.state.db);
        assert_eq!(club.join(None).await.expect("joins").gate, None);
        assert_eq!(club.gate().await, 0);
    }
}

#[tokio::test]
async fn a_rejoin_keeps_rules_answers_and_a_hold() {
    for (state, _db) in each_db("onb_rejoin").await {
        let club = Club::new(state).await;
        club.join(Some(
            json!({ "rules_version": 1, "answers": { "why": ["art"] } }),
        ))
        .await
        .expect("joins");
        club.leave().await;
        assert_eq!(club.roles().await, Vec::<i64>::new());
        assert_eq!(club.join(None).await.expect("rejoins").gate, None);
        assert_eq!(
            club.roles().await,
            [club.artists],
            "the answer gives it again"
        );
        club.leave().await;
        exec(
            &club.state.db,
            "UPDATE member_onboarding SET hold_kind = 'moderator', held_by = 'alice', held_at = 5",
        )
        .await;
        let gate = club.join(None).await.expect("rejoins").gate.expect("held");
        assert_eq!(gate.state, GateState::Held);
        assert_eq!(club.gate().await, 2);
        let checked = check_onboarding(
            State(club.state.clone()),
            Authed(mem_user("frank", false)),
            Path("club".to_string()),
        )
        .await
        .expect("checks")
        .0;
        assert_eq!(
            checked.state,
            GateState::Held,
            "only a moderator lets them in"
        );
    }
}

#[tokio::test]
async fn answers_are_sealed_while_the_server_seals() {
    for (state, _db) in crate::api::test_util::each_db_keyed("onb_sealed").await {
        let club = Club::new(state).await;
        let _ = crate::api::servers::update_server(
            State(club.state.clone()),
            Authed(mem_user("alice", false)),
            Path("club".to_string()),
            Json(serde_json::from_value(json!({ "seal": true })).expect("patch")),
        )
        .await
        .expect("sealing on");
        club.join(Some(
            json!({ "rules_version": 1, "answers": { "why": ["art"] } }),
        ))
        .await
        .expect("joins");
        let (plain, sealed): (String, Option<Vec<u8>>) = sqlx::query_as(
            "SELECT answers, sealed FROM member_onboarding WHERE username = 'frank'",
        )
        .fetch_one(&club.state.db)
        .await
        .expect("the row");
        assert_eq!(plain, "{}");
        assert!(sealed.is_some_and(|r| !r.is_empty()));
        let changed = club
            .answer(json!({ "why": ["music"] }))
            .await
            .expect("answers");
        assert_eq!(
            changed.roles_removed,
            [club.artists],
            "the sealed answers were read"
        );
        let mine = club
            .answer(json!({ "why": ["music"] }))
            .await
            .expect("again");
        assert_eq!(
            mine.answers.get("why").map(Vec::as_slice),
            Some(&["music".to_string()][..])
        );
    }
}

#[tokio::test]
async fn asking_again_locks_who_is_behind_but_never_staff() {
    for (state, _db) in each_db("onb_reprompt").await {
        let club = Club::new(state).await;
        let db = &club.state.db;
        for name in ["kim", "pat"] {
            NewUser::plain(name).at(1).add(db).await;
            add_member(db, "club", name, 0, 0, 1).await;
        }
        let kick = one(db, &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'mods', '#ffffff', {}, 3) RETURNING id", crate::api::access::perms::Perm::Kick as i64)).await;
        exec(
            db,
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', 'kim', {kick})"
            ),
        )
        .await;
        club.join(Some(
            json!({ "rules_version": 1, "answers": { "why": ["art"] } }),
        ))
        .await
        .expect("joins");
        let ask = |hold: bool| {
            crate::api::onboarding::reprompt(
                State(club.state.clone()),
                Authed(mem_user("alice", false)),
                Path("club".to_string()),
                Some(Json(crate::api::onboarding::RepromptReq { hold })),
            )
        };
        let asked = ask(true).await.expect("asks").0;
        assert_eq!(asked.rules_version, 2);
        let gates: Vec<(String, i64)> = sqlx::query_as(
            "SELECT username, gate FROM members WHERE server = 'club' ORDER BY username",
        )
        .fetch_all(db)
        .await
        .expect("gates");
        assert_eq!(
            gates,
            [("alice", 0), ("frank", 3), ("kim", 0), ("pat", 3)].map(|(n, g)| (n.to_string(), g))
        );
        let mine = |who: &str| {
            let who = who.to_string();
            let state = club.state.clone();
            async move {
                crate::api::onboarding::get_onboarding(
                    State(state),
                    MaybeAuthed(Some(mem_user(&who, false))),
                    HeaderMap::new(),
                    Path("club".to_string()),
                )
                .await
                .expect("reads")
                .0
                .me
                .expect("a member")
            }
        };
        let kim = mine("kim").await;
        assert_eq!(
            (kim.state, kim.rules_due),
            (GateState::In, Some(2)),
            "a banner for staff"
        );
        let pat = mine("pat").await;
        assert_eq!((pat.state, pat.rules_due), (GateState::Rules, Some(2)));
        let agreed = agree_rules(
            State(club.state.clone()),
            Authed(mem_user("pat", false)),
            Path("club".to_string()),
            Json(AgreeReq { version: 2 }),
        )
        .await
        .expect("agrees")
        .0;
        assert_eq!((agreed.state, agreed.rules_due), (GateState::In, None));
        assert!(
            agreed.missing.is_empty(),
            "a member who was there is asked nothing else"
        );
        exec(db, "DELETE FROM server_onboarding").await;
        exec(db, "INSERT INTO server_onboarding(server, enabled, config, updated_at) VALUES('club', 1, '{\"enabled\":true}', 0)").await;
        assert_eq!(
            ask(false).await.err().map(|e| e.0),
            Some(StatusCode::BAD_REQUEST)
        );
    }
}
