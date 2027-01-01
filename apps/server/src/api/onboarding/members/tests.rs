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
        let mut sweep = AdmissionSweep::default();
        assert_eq!(sweep.admit_due(&club.state).await.expect("sweep"), 0);
        clock.advance(11 * 60);
        assert_eq!(sweep.admit_due(&club.state).await.expect("sweep"), 1);
        assert_eq!((club.gate().await, club.notices().await), (0, 1));
        assert_eq!(sweep.admit_due(&club.state).await.expect("sweep"), 0);
    }
}

#[tokio::test]
async fn unanswered_questions_cannot_block_a_later_page_of_waiting_members() {
    for (state, temp) in each_db("onb_sweep_pages").await {
        let clock = crate::clock::Clock::fixed(crate::db::now());
        let club = Club::new(state.with_clock(clock.clone())).await;
        club.save(Requirements {
            member_minutes: 10,
            ..Requirements::default()
        })
        .await;
        club.join(Some(
            json!({ "rules_version": 1, "answers": { "why": ["art"] } }),
        ))
        .await
        .expect("join");
        let db = &club.state.db;
        NewUser::plain("bob").at(1).add(db).await;
        let Json(bob) = join_server(
            State(club.state.clone()),
            Authed(mem_user("bob", false)),
            Path("club".to_string()),
            None,
        )
        .await
        .expect("join without answering");
        assert_eq!(bob.gate.expect("waiting").state, GateState::Pending);
        exec(
            db,
            "UPDATE members SET joined_at = (SELECT joined_at FROM members WHERE server = 'club' AND username = 'frank') WHERE server = 'club' AND username = 'bob'",
        )
        .await;
        clock.advance(11 * 60);
        let mut sweep = AdmissionSweep::default();
        assert_eq!(sweep.page(&club.state, 1).await.expect("first"), 0);
        assert_eq!(sweep.page(&club.state, 1).await.expect("second"), 1);
        assert_eq!((club.gate().await, club.notices().await), (0, 1));
        assert!(sweep.after.is_none());
        assert_eq!(
            one(
                db,
                "SELECT gate FROM members WHERE server = 'club' AND username = 'bob'"
            )
            .await,
            1
        );
        temp.done(club.state).await;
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

impl Club {
    async fn guide(&self, name: &str) -> MyOnboarding {
        crate::api::onboarding::get_onboarding(
            State(self.state.clone()),
            MaybeAuthed(Some(mem_user(name, false))),
            HeaderMap::new(),
            Path("club".to_string()),
        )
        .await
        .expect("read guide")
        .0
        .me
        .expect("a member")
    }

    async fn configure_guide(&self) -> (i64, i64, i64) {
        let db = &self.state.db;
        let general = one(
            db,
            "SELECT id FROM channels WHERE server='club' AND name='general'",
        )
        .await;
        let arts = one(
            db,
            "INSERT INTO channels(server,name,created_at) VALUES('club','arts',1) RETURNING id",
        )
        .await;
        let music = one(
            db,
            "INSERT INTO channels(server,name,created_at) VALUES('club','music',1) RETURNING id",
        )
        .await;
        let mut c = config_of(&mut db.acquire().await.unwrap(), "club")
            .await
            .unwrap()
            .unwrap()
            .0;
        c.default_channels = vec![Id::Num(general)];
        c.questions[0].options[0].channels = vec![Id::Num(arts)];
        c.welcome = serde_json::from_value(json!({
            "message": "Welcome to Club",
            "todos": [
                {"id":"read","kind":"read_channel","channel":general,"text":"Read general"},
                {"id":"hello","kind":"post_in","channel":general,"text":"Introduce yourself"},
                {"id":"role","kind":"pick_roles","text":"Choose a role"},
                {"id":"draw","kind":"custom","text":"Draw a picture"}
            ]
        }))
        .unwrap();
        let _ = crate::api::onboarding::put_onboarding(
            State(self.state.clone()),
            Authed(mem_user("alice", false)),
            Path("club".to_string()),
            Json(c),
        )
        .await
        .expect("save guide");
        (general, arts, music)
    }
}

#[tokio::test]
async fn new_members_start_with_defaults_and_answers_and_control_their_own_list() {
    use guide::{ChannelMode, ChannelPicks, pick_channels};
    for (state, _db) in each_db("onb_channels").await {
        let club = Club::new(state).await;
        let (general, arts, music) = club.configure_guide().await;
        let private = one(&club.state.db, "INSERT INTO channels(server,name,restrict_view,created_at) VALUES('club','private',1,1) RETURNING id").await;
        assert_eq!(club.guide("alice").await.mode, ChannelMode::All);
        club.join(Some(json!({"rules_version":1,"answers":{"why":["art"]}})))
            .await
            .expect("join");
        let initial = club.guide("frank").await;
        assert_eq!(initial.mode, ChannelMode::Picked);
        assert_eq!(initial.picked, [general, arts]);
        let picks = |mode, show, hide| {
            pick_channels(
                State(club.state.clone()),
                Authed(mem_user("frank", false)),
                Path("club".to_string()),
                Json(ChannelPicks { mode, show, hide }),
            )
        };
        for unknown in [private, -1] {
            let refused = picks(ChannelMode::Picked, vec![music, unknown], vec![general])
                .await
                .unwrap_err();
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
            assert_eq!(refused.error(), "Unknown channel");
        }
        assert_eq!(club.guide("frank").await.picked, [general, arts]);
        let changed = picks(ChannelMode::Picked, vec![music], vec![general])
            .await
            .unwrap()
            .0;
        assert_eq!(changed.picked, [arts, music]);
        assert_eq!(
            club.answer(json!({"why":["music"]})).await.unwrap().picked,
            [music]
        );
        let all = picks(ChannelMode::All, vec![], vec![]).await.unwrap().0;
        assert_eq!(all.mode, ChannelMode::All);
        assert_eq!(all.picked, [music]);
        club.leave().await;
        club.join(None).await.expect("rejoin");
        assert_eq!(club.guide("frank").await.mode, ChannelMode::All);
        assert_eq!(club.guide("frank").await.picked, [music]);
    }
}

#[tokio::test]
async fn the_welcome_is_seen_once_and_only_custom_items_can_be_checked_off() {
    use guide::{complete_todo, see_welcome};
    for (state, _db) in each_db("onb_guide").await {
        let club = Club::new(state).await;
        let (general, _, _) = club.configure_guide().await;
        assert!(!club.guide("alice").await.welcome_due);
        let viewed = || {
            see_welcome(
                State(club.state.clone()),
                Authed(mem_user("frank", false)),
                Path("club".to_string()),
            )
        };
        let complete = |id: &str| {
            complete_todo(
                State(club.state.clone()),
                Authed(mem_user("frank", false)),
                Path(("club".to_string(), id.to_string())),
            )
        };
        club.join(None).await.expect("waiting");
        assert_eq!(viewed().await.unwrap_err().status(), StatusCode::FORBIDDEN);
        assert_eq!(
            complete("draw").await.unwrap_err().status(),
            StatusCode::FORBIDDEN
        );
        club.agree(1).await.expect("agree");
        let joined = club.answer(json!({"why":["art"]})).await.unwrap();
        assert!(joined.welcome_due);
        assert_eq!(joined.welcome_seen_at, None);
        assert_eq!(joined.todos, ["role"]);
        let welcome = viewed().await.unwrap().0;
        assert!(!welcome.welcome_due);
        assert!(welcome.welcome_seen_at.is_some());
        assert_eq!(
            viewed().await.unwrap().0.welcome_seen_at,
            welcome.welcome_seen_at
        );
        for id in ["hello", "read", "role", "unknown"] {
            assert_eq!(
                complete(id).await.unwrap_err().status(),
                StatusCode::BAD_REQUEST
            );
        }
        for _ in 0..2 {
            assert_eq!(complete("draw").await.unwrap().0.todos, ["role", "draw"]);
        }
        let db = &club.state.db;
        exec(db, &format!("INSERT INTO read_state(username,scope,last_read) VALUES('frank','c{general}',1) ON CONFLICT(username,scope) DO UPDATE SET last_read=1")).await;
        exec(db, &format!("INSERT INTO messages(channel_id,author,content,created_at) VALUES({general}, 'frank','Hello',1)")).await;
        assert_eq!(
            club.guide("frank").await.todos,
            ["read", "hello", "role", "draw"]
        );
        assert!(club.guide("alice").await.todos.is_empty());
    }
}

#[tokio::test]
async fn an_authenticator_is_required_before_automatic_admission() {
    for (state, _db) in each_db("onb_totp").await {
        let club = Club::new(state).await;
        club.save(Requirements {
            totp: true,
            ..Requirements::default()
        })
        .await;
        club.join(Some(json!({"rules_version":1,"answers":{"why":["art"]}})))
            .await
            .expect("join");
        assert_eq!(club.guide("frank").await.missing, [Missing::Totp]);
        exec(
            &club.state.db,
            "UPDATE users SET totp_at=1 WHERE username='frank'",
        )
        .await;
        assert_eq!(club.agree(1).await.unwrap().state, GateState::In);
    }
}

#[tokio::test]
async fn proof_cost_tracks_instance_limits_and_only_exempt_requests_skip_a_solve() {
    use crate::api::trust::{
        TrustInfo,
        testing::{store, turn_on},
    };
    for (state, _db) in each_db("onb_proof").await {
        let club = Club::new(state).await;
        turn_on(&club.state).await;
        store(
            &club.state,
            &[("pow_work_max", "8192"), ("pow_exempt_account_days", "0")],
        )
        .await;
        club.save(Requirements {
            pow_work: 1 << 20,
            ..Requirements::default()
        })
        .await;
        club.join(Some(json!({"rules_version":1,"answers":{"why":["art"]}})))
            .await
            .expect("join");
        assert_eq!(
            club.guide("frank").await.missing,
            [Missing::Pow { work: 8192 }]
        );
        store(&club.state, &[("pow_work_max", "4096")]).await;
        let prove = |info| {
            proof::prove_device(
                State(club.state.clone()),
                Authed(mem_user("frank", false)),
                Path("club".into()),
                HeaderMap::new(),
                Some(axum::Extension(info)),
                Json(proof::DeviceProof::default()),
            )
        };
        for info in [TrustInfo::NotNeeded, TrustInfo::General { lvl: 999999 }] {
            assert_eq!(
                prove(info).await.unwrap().0.missing,
                [Missing::Pow { work: 4096 }]
            );
        }
        assert_eq!(
            prove(TrustInfo::Exempt).await.unwrap().0.state,
            GateState::In
        );
        store(&club.state, &[("pow", "0")]).await;
        club.leave().await;
        exec(
            &club.state.db,
            "UPDATE member_onboarding SET pow_at=NULL WHERE username='frank'",
        )
        .await;
        club.join(None).await.expect("rejoin");
        assert_eq!(club.gate().await, 0);
    }
}

#[tokio::test]
async fn a_device_proof_is_credited_to_one_membership_only() {
    use crate::api::trust::testing::{Who, post, serve, sign_up, solved, store, turn_on};
    for (state, _db) in each_db("onb_spent").await {
        let club = Club::new(state).await;
        let state = &club.state;
        let served = serve(state).await;
        let from = "192.0.2.4";
        let viewer = Who::account(from, &sign_up(&served, from, "lucy").await);
        turn_on(state).await;
        store(state, &[("pow_who", "none"), ("pow_signin", "0")]).await;
        exec(&state.db, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('second', 'Second', 'alice', 1)").await;
        add_member(&state.db, "second", "alice", 1, 0, 1).await;
        for server in ["club", "second"] {
            let _ = crate::api::onboarding::put_onboarding(
                State(state.clone()),
                Authed(mem_user("alice", false)),
                Path(server.to_owned()),
                Json(Onboarding {
                    enabled: true,
                    requirements: Requirements {
                        pow_work: 2048,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            )
            .await
            .expect("set a proof requirement");
            let joined = post(
                &served,
                &viewer,
                &format!("/servers/{server}/join"),
                json!({}),
            )
            .await;
            assert_eq!(joined.status, 200, "{}", joined.body);
            assert_eq!(joined.body["gate"]["state"], "pending");
        }
        let answer = solved(&served, &viewer, json!({"min_work": 2048})).await;
        let first = post(
            &served,
            &viewer,
            "/servers/club/onboarding/pow",
            answer.clone(),
        )
        .await;
        assert_eq!(first.status, 200, "{}", first.body);
        assert_eq!(first.body["state"], "in");
        let next = post(&served, &viewer, "/servers/second/onboarding/pow", answer).await;
        assert_eq!(next.status, 400, "{}", next.body);
        assert_eq!(
            one(
                &state.db,
                "SELECT gate FROM members WHERE server = 'second' AND username = 'lucy'"
            )
            .await,
            1
        );
    }
}
