use crate::api::SettingsExt as _;
use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rchat_perms::masks;
use serde_json::json;
use sqlx::Row;

use super::joining::{AGREE_TO_RULES, FINISH_JOINING};
use super::perms::Perm;
use super::{
    Proof, TIMED_OUT_KEEP, acting_refusal, plain_member_perms, resolve_channel, resolve_server,
};
use crate::api::messages::send_channel_message;
use crate::api::test_util::{add_member, each_db, mem_user};
use crate::api::{ApiError, Authed, Settings};
use crate::db::{Db, NewUser, User};
use crate::state::AppState;

async fn exec(db: &Db, sql: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(db)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn id_of(db: &Db, sql: &str) -> i64 {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(db)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .try_get(0)
        .expect("id")
}

/// Club: `general` anyone in it views, `staff` only the role of `mgr` views, `lobby` is the
/// waiting room. `adm` is an admin, `mgr` holds Manage channels and Kick through a role,
/// `low` holds nothing, `root` is a site admin who is a plain member.
struct Club {
    state: AppState,
    general: i64,
    staff: i64,
    lobby: i64,
}

const WHO: [&str; 4] = ["adm", "mgr", "low", "root"];

fn user(name: &str) -> User {
    mem_user(name, name == "root")
}

impl Club {
    async fn new(state: AppState) -> Club {
        let db = &state.db;
        exec(db, "INSERT INTO servers(name, display_name, creator, password_hash, created_at) VALUES('club', 'Club', 'own', 'hash', 0)").await;
        let channel = |name: &str, restrict: i64| {
            format!(
                "INSERT INTO channels(server, name, restrict_view, created_at) VALUES('club', '{name}', {restrict}, 0) RETURNING id"
            )
        };
        let general = id_of(db, &channel("general", 0)).await;
        let staff = id_of(db, &channel("staff", 1)).await;
        let lobby = id_of(db, &channel("lobby", 0)).await;
        for name in WHO {
            NewUser::plain(name).at(1).add(db).await;
        }
        add_member(db, "club", "adm", 1, 0, 0).await;
        for name in ["mgr", "low", "root"] {
            add_member(db, "club", name, 0, 0, 0).await;
        }
        let role = id_of(db, &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'mods', '#fff', {}, 1) RETURNING id", Perm::ManageChannels as i64 | Perm::Kick as i64)).await;
        exec(
            db,
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', 'mgr', {role})"
            ),
        )
        .await;
        exec(db, &format!("INSERT INTO channel_perms(channel_id, subject, can_view, can_send) VALUES({staff}, 'r:{role}', 1, 1)")).await;
        Club {
            state,
            general,
            staff,
            lobby,
        }
    }

    async fn gate(&self, name: &str, gate: i64) {
        exec(
            &self.state.db,
            &format!(
                "UPDATE members SET gate = {gate} WHERE server = 'club' AND username = '{name}'"
            ),
        )
        .await;
    }

    async fn switch(&self, on: bool) {
        exec(
            &self.state.db,
            &format!(
                "UPDATE settings SET value = '{}' WHERE key = 'server_onboarding'",
                i64::from(on)
            ),
        )
        .await;
        Settings::forget(&self.state.db);
    }

    /// Saves an onboarding that shows waiting members only the lobby.
    async fn waiting_room(&self, talk: bool) {
        let config = json!({ "enabled": true, "pending_view": "waiting_room", "waiting_room": [self.lobby], "waiting_talk": talk });
        exec(&self.state.db, "DELETE FROM server_onboarding").await;
        sqlx::query("INSERT INTO server_onboarding(server, enabled, pending_view, config, updated_at) VALUES('club', 1, 'waiting_room', $1, 0)")
            .bind(config.to_string())
            .execute(&self.state.db)
            .await
            .expect("onboarding");
    }

    /// The text channels `name` views, by the gate's own evaluation, and the same set through
    /// the statement messages are read with and through the batch that routes events.
    async fn views(&self, name: &str) -> BTreeSet<i64> {
        let db = &self.state.db;
        let access = resolve_server(db, "club", Some(&user(name)), &Proof::none())
            .await
            .expect("a member opens the server");
        let rights = access.channel_rights(db).await.expect("rights");
        let seen: BTreeSet<i64> = rights
            .0
            .iter()
            .filter(|(_, a)| a.view())
            .map(|(id, _)| *id)
            .collect();
        if !access.manages_channels(db).await.expect("manages") {
            let reading = access.text_reading(2);
            let rows = reading
                .bind(sqlx::query(sqlx::AssertSqlSafe(reading.sql.clone())).bind("club"))
                .fetch_all(db)
                .await
                .expect("the reading statement");
            let read: BTreeSet<i64> = rows.iter().map(|r| r.get::<i64, _>(0)).collect();
            assert_eq!(read, seen, "{name}: the statement and the evaluation agree");
        }
        for id in [self.general, self.staff, self.lobby] {
            let routed = super::rules::channel_viewers(db, "club", id, &[name.to_string()], None)
                .await
                .expect("viewers");
            let opened = resolve_channel(db, id, Some(&user(name)), &Proof::none()).await;
            assert!(!opened.is_ok() || seen.contains(&id), "{name} opens {id}");
            if name != "root" || access.joined().waits() {
                assert_eq!(opened.is_ok(), seen.contains(&id), "{name} opens {id}");
                assert_eq!(!routed.is_empty(), seen.contains(&id), "{name} routed {id}");
            }
        }
        seen
    }

    async fn send(&self, name: &str, channel: i64) -> (StatusCode, String) {
        match send_channel_message(
            State(self.state.clone()),
            Path(channel),
            Authed(user(name)),
            Json(serde_json::from_value(json!({ "content": "hello" })).expect("a message")),
        )
        .await
        {
            Ok(_) => (StatusCode::OK, String::new()),
            Err(ApiError(code, text, _)) => (code, text),
        }
    }

    async fn perms(&self, name: &str) -> (i64, i64) {
        let db = &self.state.db;
        let access = resolve_server(db, "club", Some(&user(name)), &Proof::none())
            .await
            .expect("a member opens the server");
        (
            access.perms(db).await.expect("perms"),
            access.view_perms(db).await.expect("view perms"),
        )
    }
}

#[tokio::test]
async fn a_member_who_waits_holds_nothing_and_reads_what_people_outside_would() {
    for (state, _db) in each_db("joining_waits").await {
        let club = Club::new(state).await;
        let db = &club.state.db;
        let all: BTreeSet<i64> = [club.general, club.staff, club.lobby].into();
        let open: BTreeSet<i64> = [club.general, club.lobby].into();
        let before = [
            club.perms("adm").await,
            club.perms("mgr").await,
            club.perms("low").await,
            club.perms("root").await,
        ];
        assert_eq!(club.views("mgr").await, all);
        assert_eq!(club.views("low").await, open);
        for gate in [1, 2] {
            for (i, name) in WHO.into_iter().enumerate() {
                let rank = plain_member_perms(db, "club", name).await.expect("rank");
                club.gate(name, gate).await;
                assert_eq!(club.perms(name).await, (0, 0), "{name} gate {gate}");
                assert_eq!(club.views(name).await, open, "{name} gate {gate}");
                assert_eq!(
                    plain_member_perms(db, "club", name).await.expect("rank"),
                    rank,
                    "{name} keeps their rank"
                );
                assert_eq!(
                    club.send(name, club.general).await,
                    (StatusCode::FORBIDDEN, FINISH_JOINING.to_string()),
                    "{name} gate {gate}"
                );
                assert_eq!(
                    club.send(name, club.staff).await.0,
                    StatusCode::NOT_FOUND,
                    "{name} gate {gate}"
                );
                let refused = acting_refusal(db, "club", name).await.expect("read");
                assert_eq!(
                    refused.map(|ApiError(_, text, _)| text).as_deref(),
                    Some(FINISH_JOINING)
                );
                club.gate(name, 0).await;
                assert_eq!(club.perms(name).await, before[i], "{name} is in again");
            }
        }
        assert_eq!(club.send("low", club.general).await.0, StatusCode::OK);
    }
}

#[tokio::test]
async fn a_waiting_room_is_all_a_waiting_member_sees() {
    for (state, _db) in each_db("joining_room").await {
        let club = Club::new(state).await;
        let lobby: BTreeSet<i64> = [club.lobby].into();
        club.waiting_room(false).await;
        for name in WHO {
            club.gate(name, 1).await;
            assert_eq!(club.views(name).await, lobby, "{name}");
            assert_eq!(
                club.send(name, club.lobby).await,
                (StatusCode::FORBIDDEN, FINISH_JOINING.to_string()),
                "{name}"
            );
            assert_eq!(club.send(name, club.general).await.0, StatusCode::NOT_FOUND);
        }
        club.waiting_room(true).await;
        for name in WHO {
            assert_eq!(club.views(name).await, lobby, "{name}");
            assert_eq!(
                club.send(name, club.lobby).await.0,
                StatusCode::OK,
                "{name}"
            );
            assert_eq!(club.perms(name).await, (0, 0));
        }
        exec(
            &club.state.db,
            "UPDATE server_onboarding SET config = 'unreadable'",
        )
        .await;
        assert_eq!(club.views("low").await, BTreeSet::new());
    }
}

#[tokio::test]
async fn a_rules_lock_keeps_every_view_and_only_the_read_rights() {
    for (state, _db) in each_db("joining_lock").await {
        let club = Club::new(state).await;
        let db = &club.state.db;
        let all: BTreeSet<i64> = [club.general, club.staff, club.lobby].into();
        for name in ["adm", "mgr", "root"] {
            let (acting, seeing) = club.perms(name).await;
            assert_ne!(acting & !TIMED_OUT_KEEP, 0, "{name} manages something");
            club.gate(name, 3).await;
            assert_eq!(club.perms(name).await, (seeing & TIMED_OUT_KEEP, seeing));
            assert_eq!(club.views(name).await, all, "{name} keeps every view");
            assert_eq!(
                club.send(name, club.general).await,
                (StatusCode::FORBIDDEN, AGREE_TO_RULES.to_string()),
                "{name}"
            );
            let access = resolve_server(db, "club", Some(&user(name)), &Proof::none())
                .await
                .expect("opens");
            let refused = access.require_perm(db, Perm::ManageChannels).await;
            assert_eq!(
                refused.err().map(|ApiError(code, text, _)| (code, text)),
                Some((StatusCode::FORBIDDEN, AGREE_TO_RULES.to_string())),
                "{name}"
            );
            club.gate(name, 0).await;
            assert_eq!(club.perms(name).await, (acting, seeing));
        }
    }
}

#[tokio::test]
async fn with_the_site_switch_off_only_a_hold_applies() {
    for (state, _db) in each_db("joining_switch").await {
        let club = Club::new(state).await;
        let open: BTreeSet<i64> = [club.general, club.lobby].into();
        let all: BTreeSet<i64> = [club.general, club.staff, club.lobby].into();
        club.waiting_room(true).await;
        let free = club.perms("mgr").await;
        club.switch(false).await;
        for gate in [1, 3] {
            club.gate("mgr", gate).await;
            assert_eq!(club.perms("mgr").await, free, "gate {gate} reads as in");
            assert_eq!(club.views("mgr").await, all);
            assert_eq!(club.send("mgr", club.staff).await.0, StatusCode::OK);
        }
        club.gate("mgr", 2).await;
        assert_eq!(club.perms("mgr").await, (0, 0));
        assert_eq!(
            club.views("mgr").await,
            open,
            "a hold shows everything read-only while waiting rooms are off"
        );
        assert_eq!(
            club.send("mgr", club.lobby).await,
            (StatusCode::FORBIDDEN, FINISH_JOINING.to_string())
        );
        club.switch(true).await;
        club.gate("mgr", 1).await;
        assert_eq!(club.views("mgr").await, [club.lobby].into());
        assert_eq!(masks::VIEW & masks::SEND, 0);
    }
}

/// What one member gets from every endpoint a gate stands in front of.
#[derive(Debug, PartialEq, Eq)]
struct Answers {
    send: (StatusCode, String),
    reply: (StatusCode, String),
    edit: (StatusCode, String),
    react: (StatusCode, String),
    vote: (StatusCode, String),
    poll: (StatusCode, String),
    file: (StatusCode, String),
    pin: (StatusCode, String),
    pins: StatusCode,
    located: StatusCode,
    lobby: (StatusCode, String),
    found: BTreeSet<i64>,
    unread: BTreeSet<String>,
}

fn answer<T>(res: Result<T, ApiError>) -> (StatusCode, String) {
    match res {
        Ok(_) => (StatusCode::OK, String::new()),
        Err(ApiError(code, text, _)) => (code, text),
    }
}

fn body<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> Json<T> {
    Json(serde_json::from_value(v).expect("a body"))
}

fn code<T>(res: Result<T, ApiError>) -> StatusCode {
    answer(res).0
}

/// The messages the matrix acts on: `root` by `adm` in `general`, `poll` a poll there, `lobby`
/// a message in the lobby, and one of each member's own in `general` to edit.
struct Posts {
    root: i64,
    poll: i64,
    choice: i64,
    own: std::collections::HashMap<String, i64>,
}

impl Club {
    async fn post(&self, name: &str, channel: i64, body: serde_json::Value) -> crate::api::Message {
        let Json(message) = send_channel_message(
            State(self.state.clone()),
            Path(channel),
            Authed(user(name)),
            Json(serde_json::from_value(body).expect("a message")),
        )
        .await
        .unwrap_or_else(|e| panic!("{name} posts: {e:?}"));
        message
    }

    async fn posts(&self) -> Posts {
        let root = self
            .post("adm", self.general, json!({ "content": "matrix root" }))
            .await
            .id;
        let poll = self.post("adm", self.general, json!({ "content": "", "poll": { "question": "matrix poll", "kind": "single", "options": [{ "text": "Here" }, { "text": "There" }] } })).await;
        self.post("adm", self.lobby, json!({ "content": "matrix lobby" }))
            .await;
        let mut own = std::collections::HashMap::new();
        for name in WHO {
            let id = self
                .post(name, self.general, json!({ "content": "matrix own" }))
                .await
                .id;
            own.insert(name.to_string(), id);
        }
        Posts {
            root,
            choice: poll.poll.as_ref().expect("a poll").options[0].id,
            poll: poll.id,
            own,
        }
    }

    async fn answers(&self, name: &str, posts: &Posts) -> Answers {
        use crate::api::messages::{
            edit_message, message_location, search, send_thread_message, unreads,
        };
        let state = &self.state;
        let me = || Authed(user(name));
        let maybe = || crate::api::MaybeAuthed(Some(user(name)));
        let headers = axum::http::HeaderMap::new;
        let thumbs = char::from_u32(0x1f44d).expect("an emoji").to_string();
        let found = search(
            State(state.clone()),
            maybe(),
            headers(),
            axum::extract::RawQuery(Some("q=matrix".to_string())),
        )
        .await
        .map(|crate::api::Paged(list, _)| list.into_iter().map(|r| r.message.id).collect())
        .expect("search");
        let Json(unread) = unreads(
            State(state.clone()),
            me(),
            axum::extract::Query(serde_json::from_value(json!({ "all": true })).expect("query")),
        )
        .await
        .expect("unreads");
        Answers {
            send: self.send(name, self.general).await,
            reply: answer(
                send_thread_message(
                    State(state.clone()),
                    Path(posts.root),
                    me(),
                    body(json!({ "content": "reply" })),
                )
                .await,
            ),
            edit: answer(
                edit_message(
                    State(state.clone()),
                    Path(posts.own[name]),
                    me(),
                    body(json!({ "content": "matrix own, edited" })),
                )
                .await,
            ),
            react: answer(
                crate::api::reactions::add_reaction(
                    State(state.clone()),
                    Path((posts.root, thumbs)),
                    me(),
                )
                .await,
            ),
            vote: answer(
                crate::api::polls::vote(
                    State(state.clone()),
                    Path(posts.poll),
                    me(),
                    body(json!({ "options": [posts.choice] })),
                )
                .await,
            ),
            poll: answer(
                send_channel_message(
                    State(state.clone()),
                    Path(self.general),
                    me(),
                    body(json!({ "content": "", "poll": { "question": "Which?", "kind": "single", "options": [{ "text": "A" }, { "text": "B" }] } })),
                )
                .await,
            ),
            file: answer(
                send_channel_message(
                    State(state.clone()),
                    Path(self.general),
                    me(),
                    body(json!({ "content": "", "media_id": "0".repeat(32) })),
                )
                .await,
            ),
            pin: answer(
                crate::api::pins::pin_message(State(state.clone()), Path(posts.root), me()).await,
            ),
            pins: code(
                crate::api::pins::channel_pins(
                    State(state.clone()),
                    maybe(),
                    headers(),
                    Path(self.general),
                )
                .await,
            ),
            located: code(
                message_location(State(state.clone()), maybe(), headers(), Path(posts.root)).await,
            ),
            lobby: self.send(name, self.lobby).await,
            found,
            unread: unread.items.into_iter().map(|u| u.scope).collect(),
        }
    }

    /// Takes back what `answers` changed, so the next gate starts from the same state.
    async fn undo(&self, posts: &Posts) {
        let db = &self.state.db;
        exec(db, "DELETE FROM reactions").await;
        exec(db, "DELETE FROM poll_votes").await;
        exec(
            db,
            "UPDATE messages SET pinned_at = NULL, pinned_by = NULL, pin_message_id = NULL",
        )
        .await;
        let keep: Vec<String> = posts
            .own
            .values()
            .chain([posts.root, posts.poll].iter())
            .map(i64::to_string)
            .collect();
        exec(
            db,
            &format!(
                "DELETE FROM messages WHERE content NOT LIKE 'matrix%' AND id NOT IN ({})",
                keep.join(", ")
            ),
        )
        .await;
    }
}

/// The answers of a member gated with `refused` who gets `free` when let in: every write
/// refused where they still see `general` and 404 where they don't, every read kept only where
/// they see, and talking in the lobby where `talks`. `lobby` is the lobby's unread scope.
fn gated(free: &Answers, refused: &str, sees: bool, talks: bool, lobby: &str) -> Answers {
    let no = |sees: bool| match sees {
        true => (StatusCode::FORBIDDEN, refused.to_string()),
        false => (StatusCode::NOT_FOUND, "Not found".to_string()),
    };
    let read = |code: StatusCode| match sees {
        true => code,
        false => StatusCode::NOT_FOUND,
    };
    Answers {
        send: no(sees),
        reply: no(sees),
        edit: no(sees),
        react: no(sees),
        vote: no(sees),
        poll: no(sees),
        file: no(sees),
        pin: no(sees),
        pins: read(free.pins),
        located: read(free.located),
        lobby: match talks {
            true => (StatusCode::OK, String::new()),
            false => no(true),
        },
        found: match sees {
            true => free.found.clone(),
            false => BTreeSet::new(),
        },
        unread: free
            .unread
            .iter()
            .filter(|s| sees || !s.starts_with('c') || s.as_str() == lobby)
            .cloned()
            .collect(),
    }
}

#[tokio::test]
async fn every_gated_endpoint_answers_each_gate() {
    for (state, _db) in each_db("joining_matrix").await {
        let club = Club::new(state).await;
        let posts = club.posts().await;
        let lobby_scope = format!("c{}", club.lobby);
        let mut seen = std::collections::HashMap::new();
        for name in ["adm", "low", "root"] {
            let free = club.answers(name, &posts).await;
            club.undo(&posts).await;
            assert_eq!(free.send.0, StatusCode::OK, "{name}");
            assert_eq!(
                free.file.0,
                StatusCode::BAD_REQUEST,
                "{name} is asked for the file"
            );
            assert!(free.found.contains(&posts.root), "{name} finds it");
            let refused =
                |sees: bool, talks: bool, text: &str| gated(&free, text, sees, talks, &lobby_scope);
            let cases = [
                (1, None, refused(true, false, FINISH_JOINING)),
                (2, None, refused(true, false, FINISH_JOINING)),
                (1, Some(false), refused(false, false, FINISH_JOINING)),
                (1, Some(true), refused(false, true, FINISH_JOINING)),
                (3, None, refused(true, false, AGREE_TO_RULES)),
            ];
            for (gate, room, want) in cases {
                exec(&club.state.db, "DELETE FROM server_onboarding").await;
                if let Some(talk) = room {
                    club.waiting_room(talk).await;
                }
                club.gate(name, gate).await;
                let got = club.answers(name, &posts).await;
                club.undo(&posts).await;
                assert_eq!(got, want, "{name} gate {gate} room {room:?}");
                seen.insert((name, gate, room), got);
                club.gate(name, 0).await;
            }
            exec(&club.state.db, "DELETE FROM server_onboarding").await;
            assert_eq!(club.answers(name, &posts).await, free, "{name} is in again");
            club.undo(&posts).await;
        }
        for ((name, gate, room), got) in seen.iter().filter(|((name, ..), _)| *name == "root") {
            assert_eq!(
                Some(got),
                seen.get(&("low", *gate, *room)),
                "{name} gate {gate} room {room:?}: a site admin waits as anyone does"
            );
        }
    }
}

#[tokio::test]
async fn people_outside_see_what_a_waiting_member_sees() {
    use crate::api::messages::message_location;
    use crate::api::pins::channel_pins;
    for (state, _db) in each_db("joining_outside").await {
        let club = Club::new(state).await;
        let db = &club.state.db;
        crate::api::test_util::site_sets(&club.state, json!({ "guests_enabled": true })).await;
        exec(
            db,
            "UPDATE servers SET password_hash = NULL, public_read = 1 WHERE name = 'club'",
        )
        .await;
        NewUser::plain("out").at(1).add(db).await;
        let posts = club.posts().await;
        let lobby = club
            .post(
                "adm",
                club.lobby,
                json!({ "content": "matrix in the lobby" }),
            )
            .await
            .id;
        let reads = async |viewer: Option<&str>| {
            let maybe = || crate::api::MaybeAuthed(viewer.map(user));
            let headers = axum::http::HeaderMap::new;
            let mut open = BTreeSet::new();
            for (channel, message) in [(club.general, posts.root), (club.lobby, lobby)] {
                let pins = code(
                    channel_pins(State(club.state.clone()), maybe(), headers(), Path(channel))
                        .await,
                );
                let located = code(
                    message_location(State(club.state.clone()), maybe(), headers(), Path(message))
                        .await,
                );
                assert_eq!(pins, located, "{viewer:?} {channel}");
                if pins == StatusCode::OK {
                    open.insert(channel);
                }
            }
            if viewer.is_some() {
                return (open, None);
            }
            let found: BTreeSet<i64> = crate::api::messages::search(
                State(club.state.clone()),
                maybe(),
                headers(),
                axum::extract::RawQuery(Some("q=matrix&servers=club".to_string())),
            )
            .await
            .map(|crate::api::Paged(list, _)| list.into_iter().map(|r| r.message.id).collect())
            .expect("search");
            (
                open,
                Some((found.contains(&posts.root), found.contains(&lobby))),
            )
        };
        let both: BTreeSet<i64> = [club.general, club.lobby].into();
        let finds = |viewer: Option<&str>| viewer.is_none().then_some((true, true));
        for viewer in [None, Some("out")] {
            assert_eq!(
                reads(viewer).await,
                (both.clone(), finds(viewer)),
                "{viewer:?}"
            );
        }
        let fanned = async || {
            super::ws_channel_policy(crate::ws::Layer::for_tests(), db, club.general)
                .await
                .expect("policy")
                .expect("a channel")
                .public_view
        };
        assert!(
            fanned().await,
            "events of an open channel go to the whole server"
        );
        club.waiting_room(false).await;
        assert!(
            !fanned().await,
            "a server with a waiting room routes each event by who sees it"
        );
        for viewer in [None, Some("out")] {
            assert_eq!(
                reads(viewer).await,
                (
                    [club.lobby].into(),
                    viewer.is_none().then_some((false, false))
                ),
                "{viewer:?}: a search over many servers shows nothing of one with a waiting room"
            );
            let access = resolve_server(db, "club", viewer.map(user).as_ref(), &Proof::none())
                .await
                .expect("public");
            let rights = access.channel_rights(db).await.expect("rights");
            let seen: BTreeSet<i64> = rights
                .0
                .iter()
                .filter(|(_, a)| a.view())
                .map(|(id, _)| *id)
                .collect();
            assert_eq!(seen, [club.lobby].into(), "{viewer:?}");
            let reading = access.text_reading(2);
            let bound = sqlx::query(sqlx::AssertSqlSafe(reading.sql.clone())).bind("club");
            let rows = reading.bind(bound).fetch_all(db).await.expect("reading");
            let read: BTreeSet<i64> = rows.iter().map(|r| r.get::<i64, _>(0)).collect();
            assert_eq!(
                read, seen,
                "{viewer:?}: the statement and the evaluation agree"
            );
        }
        club.gate("low", 1).await;
        assert_eq!(club.views("low").await, [club.lobby].into());
        club.switch(false).await;
        for viewer in [None, Some("out")] {
            assert_eq!(
                reads(viewer).await,
                (both.clone(), finds(viewer)),
                "{viewer:?} with the switch off"
            );
        }
    }
}

#[tokio::test]
async fn a_member_who_waits_keeps_their_rank() {
    for (state, _db) in each_db("joining_rank").await {
        let club = Club::new(state).await;
        let db = &club.state.db;
        NewUser::plain("kik").at(1).add(db).await;
        add_member(db, "club", "kik", 0, 0, 0).await;
        let role = id_of(db, &format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'kickers', '#fff', {}, 0) RETURNING id", Perm::Kick as i64)).await;
        exec(
            db,
            &format!(
                "INSERT INTO user_roles(server, username, role_id) VALUES('club', 'kik', {role})"
            ),
        )
        .await;
        let kik = resolve_server(db, "club", Some(&user("kik")), &Proof::none())
            .await
            .expect("a member");
        let moderates = async |target: &str| kik.require_moderate(db, target).await.is_ok();
        assert_eq!(
            (moderates("mgr").await, moderates("low").await),
            (false, true)
        );
        for gate in [1, 2, 3] {
            club.gate("mgr", gate).await;
            club.gate("low", gate).await;
            assert_eq!(
                (moderates("mgr").await, moderates("low").await),
                (false, true),
                "gate {gate} changes no rank"
            );
        }
    }
}

#[tokio::test]
async fn waiting_members_are_absent_from_explicit_and_moderator_searches() {
    use crate::api::{MaybeAuthed, Paged, member_search::search_members, servers::list_members};
    use axum::extract::RawQuery;

    for (state, _db) in each_db("joining_queries").await {
        let club = Club::new(state).await;
        club.switch(true).await;
        for (gate, n) in [(0, 1), (1, 0), (2, 0), (3, 1)] {
            club.gate("low", gate).await;
            for q in ["usernames=low", "q=low", "q=low&suggest=true"] {
                let Paged(rows, _) = list_members(
                    State(club.state.clone()),
                    MaybeAuthed(Some(user("adm"))),
                    Default::default(),
                    Path("club".into()),
                    RawQuery(Some(q.into())),
                )
                .await
                .expect("list");
                assert_eq!(rows.len(), n, "{gate}: {q}");
            }
            let Paged(rows, _) = search_members(
                State(club.state.clone()),
                Authed(user("adm")),
                Default::default(),
                Path("club".into()),
                RawQuery(Some("q=low".into())),
            )
            .await
            .expect("search");
            assert_eq!(rows.len(), n, "{gate}: moderator search");
        }
    }
}

/// Raw hierarchy and membership facts belong in the access layer. Elsewhere a read of
/// those columns needs an explicit gate or the listed-members condition from Joined.
#[test]
fn access_denials_cannot_be_bypassed_by_reading_raw_membership() {
    use regex::Regex;
    use std::path::Path;

    let queries = Regex::new(r#"(?i)"\s*select\b[^"]*""#).unwrap();
    let members = Regex::new(r"(?i)\b(from|join)\s+members\b").unwrap();
    let check = Regex::new(r"(?i)\b(is_admin|perms)\b|\bselect\s+1\s+from\s+members\b").unwrap();
    let guarded = Regex::new(r"(?i)\bgate\b|\{listed\}|\{both\}").unwrap();
    let raw = |sql: &str| {
        members.is_match(sql) && check.is_match(sql) && !guarded.is_match(sql)
            // Anti-joins list former participants only. They never grant membership.
            && !sql.contains("NOT EXISTS(SELECT 1 FROM members")
    };
    for planted in [
        "SELECT is_admin FROM members WHERE username = $1",
        "select m.perms\n from members m where m.server = $1",
        "SELECT 1 FROM members WHERE server = $1 AND username = $2",
    ] {
        let source = format!("sqlx::query(\"{planted}\")");
        assert!(queries.find_iter(&source).any(|q| raw(q.as_str())));
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut dirs = vec![root.clone()];
    let mut files = 0;
    let mut bad = Vec::new();
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy();
            if path.is_dir() {
                if name != "tests" {
                    dirs.push(path)
                }
                continue;
            }
            if !name.ends_with(".rs") || name.ends_with("tests.rs") || name.starts_with("test_") {
                continue;
            }
            let file = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if matches!(
                file.as_str(),
                "api/access/rules.rs" | "api/access/joining.rs"
            ) {
                continue;
            }
            files += 1;
            let src = std::fs::read_to_string(&path).unwrap();
            let code = src.split("#[cfg(test)]\nmod tests").next().unwrap();
            for sql in queries.find_iter(code).filter(|s| raw(s.as_str())) {
                bad.push(format!(
                    "{file}:{}",
                    code[..sql.start()].matches('\n').count() + 1
                ));
            }
        }
    }
    assert!(files > 150);
    assert!(bad.is_empty(), "raw membership reads: {bad:?}");
}
