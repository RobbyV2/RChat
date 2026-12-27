use super::*;
use crate::api::reauth::Session;
use crate::api::test_util::each_db;

async fn session(state: &AppState, name: &str) -> Session {
    Session {
        user: db::get_user(&state.db, name).await.unwrap().unwrap(),
        token: String::new(),
        created_at: state.clock.unix(),
    }
}

async fn users(state: &AppState) {
    db::NewUser::plain("root").admin(true).add(&state.db).await;
    db::NewUser::plain("student").add(&state.db).await;
    db::NewUser::plain("classmate").add(&state.db).await;
}

async fn create(state: &AppState, body: Value) -> Result<Value, ApiError> {
    admin_profile_create(
        State(state.clone()),
        Authed(session(state, "root").await.user),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|Json(p)| json!(p))
}

async fn assign(state: &AppState, id: i64) -> Result<Value, ApiError> {
    admin_user_profile(
        State(state.clone()),
        AuthedSession(session(state, "root").await),
        Path("student".to_owned()),
        Json(serde_json::from_value(json!({"profile_id":id})).unwrap()),
    )
    .await
    .map(|Json(p)| json!(p))
}

#[tokio::test]
async fn pinned_assignment_shows_the_live_directory_request_only_to_admins() {
    for (state, temp) in each_db("scim_profile_request").await {
        users(&state).await;
        let pinned = create(&state, json!({"name":"Pinned"})).await.unwrap();
        let requested = create(&state, json!({"name":"Directory"})).await.unwrap();
        sqlx::query(
            "INSERT INTO scim_users(id,username,user_name_key,created_at,updated_at,profile_id)
          VALUES('s','student','student',1,1,$1)",
        )
        .bind(requested["id"].as_i64().unwrap())
        .execute(&state.db)
        .await
        .unwrap();
        let id = pinned["id"].as_i64().unwrap();
        sqlx::query(
            "UPDATE users SET profile_id=$1,profile_source='code' WHERE username='student'",
        )
        .bind(id)
        .execute(&state.db)
        .await
        .unwrap();
        let Json(unpinned) = admin_user_policy(
            State(state.clone()),
            Authed(session(&state, "root").await.user),
            Path("student".into()),
        )
        .await
        .unwrap();
        assert!(json!(unpinned).get("scim_profile").is_none());
        let result = assign(&state, id).await.unwrap();
        assert_eq!(result["profile_id"], id);
        assert_eq!(result["scim_profile"], "Directory");
        let Json(own) = account_policy(
            State(state.clone()),
            SetupSession(session(&state, "student").await),
        )
        .await
        .unwrap();
        assert!(json!(own).get("scim_profile").is_none());
        sqlx::query("UPDATE scim_users SET deleted_at=2 WHERE id='s'")
            .execute(&state.db)
            .await
            .unwrap();
        let Json(view) = admin_user_policy(
            State(state.clone()),
            Authed(session(&state, "root").await.user),
            Path("student".into()),
        )
        .await
        .unwrap();
        assert!(json!(view).get("scim_profile").is_none());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_profile_applies_to_actual_signins_server_membership_and_conversations() {
    for (state, temp) in each_db("access_profile").await {
        users(&state).await;
        let profile=create(&state,json!({
            "name":"Private administrative name",
            "label":"Class",
            "values":{"server_creation":"nobody","server_joining":"nobody","servers_scope":"listed",
            "dm_creation":"nobody","dm_writes":false,"letters":false,"calls":false,
            "friend_requests":false,"require_totp":true,"servers_per_account":1,"server_leave":false},
            "listed":["rchat"],"auto_join":["rchat"]
        })).await.unwrap();
        let id = profile["id"].as_i64().unwrap();
        let result = assign(&state, id).await.unwrap();
        assert_eq!(result["profile_id"], id);
        assert_eq!(result["origins"]["dm_creation"], "profile");
        assert_eq!(result["values"]["calls"], false);
        run_due(&state).await.unwrap();
        run_due(&state).await.unwrap();
        let student = session(&state, "student").await;
        let policy = account_policy_of(&state, &student.user).await.unwrap();
        assert!(!policy.listed("elsewhere"));
        assert!(policy.leave("rchat").is_err());
        assert!(
            !super::super::policy::effective(&state.db, Some(&student.user))
                .await
                .can_create_servers()
                .await
                .unwrap()
        );
        assert!(
            !super::super::servers::account_has_room(
                &mut state.db.acquire().await.unwrap(),
                &state.limits,
                "student"
            )
            .await
            .unwrap()
        );
        assert!(allows_dm(&state.db, "student", "student").await.is_ok());
        for (a, b) in [("student", "classmate"), ("classmate", "student")] {
            assert!(allows_dm(&state.db, a, b).await.is_err());
            assert_ne!(direct_allowed(&state.db, a, b).await.unwrap(), (true, true));
        }
        assert!(
            !letters_allowed(&mut state.db.acquire().await.unwrap(), "student", [], false)
                .await
                .unwrap()
        );
        let Json(view) = account_policy(State(state.clone()), SetupSession(student))
            .await
            .unwrap();
        let view = json!(view);
        assert_eq!(view["label"], "Class");
        assert_eq!(view["listed"]["count"], 1);
        assert!(
            view["values"]["required_protections"]
                .as_array()
                .unwrap()
                .contains(&json!("totp"))
        );
        assert!(!view.to_string().contains("Private administrative name"));
        assert!(view.get("profile_id").is_none());
        assert_eq!(
            sqlx::query_scalar::<_, String>(
                "SELECT joined_kind FROM members WHERE username='student' AND server='rchat'"
            )
            .fetch_one(&state.db)
            .await
            .unwrap(),
            "instance"
        );
        let Json(current) = admin_user_policy_update(
            State(state.clone()),
            AuthedSession(session(&state, "root").await),
            Path("student".into()),
            Json(
                serde_json::from_value(json!({"values":{"dm_writes":true,"require_totp":false}}))
                    .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(json!(current)["origins"]["dm_writes"], "exception");
        assert!(allows_dm(&state.db, "student", "classmate").await.is_ok());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn an_edit_is_revision_bound_and_the_account_view_hides_unjoined_servers() {
    for (state, temp) in each_db("profile_revision").await {
        users(&state).await;
        let current = create(
            &state,
            json!({"name":"Staff","values":{"servers_scope":"listed"},"listed":["rchat"]}),
        )
        .await
        .unwrap();
        let id = current["id"].as_i64().unwrap();
        let rev = current["rev"].as_i64().unwrap();
        assert!(create(&state, json!({"name":"STAFF"})).await.is_err());
        assert!(
            create(
                &state,
                json!({"name":"Invalid","values":{"is_site_admin":true}})
            )
            .await
            .is_err()
        );
        assign(&state, id).await.unwrap();
        let Json(view) = account_policy(
            State(state.clone()),
            SetupSession(session(&state, "student").await),
        )
        .await
        .unwrap();
        assert_eq!(view.listed.count, 0);
        for success in [true, false] {
            let result = admin_profile_update(
                State(state.clone()),
                Authed(session(&state, "root").await.user),
                Path(id),
                Json(serde_json::from_value(json!({"label":"Private","rev":rev})).unwrap()),
            )
            .await;
            assert_eq!(result.is_ok(), success);
        }
        assert!(
            admin_profile_delete(
                State(state.clone()),
                Authed(session(&state, "root").await.user),
                Path(id)
            )
            .await
            .is_err()
        );
        let Json(_) = admin_profile_archive(
            State(state.clone()),
            Authed(session(&state, "root").await.user),
            Path(id),
        )
        .await
        .unwrap();
        assert!(assign(&state, id).await.is_err());
        let mut conn = state.db.acquire().await.unwrap();
        assert_eq!(
            prepare_registration(
                &mut conn,
                Some(id),
                &[],
                &["rchat".into(), "unlisted".into()]
            )
            .await
            .unwrap(),
            (Some("Private".into()), vec!["rchat".into()])
        );
        drop(conn);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn administration_checks_current_authority_and_the_last_usable_administrator() {
    for (state, temp) in each_db("profile_admin").await {
        users(&state).await;
        let root = session(&state, "root").await;
        let user = session(&state, "student").await;
        let wrong = admin_profile_create(
            State(state.clone()),
            Authed(user.user),
            Json(AccessProfileEdit::default()),
        )
        .await;
        assert_eq!(wrong.err().unwrap().status(), StatusCode::NOT_FOUND);
        let id = create(&state, json!({"name":"Managers"})).await.unwrap()["id"]
            .as_i64()
            .unwrap();
        sqlx::query("UPDATE users SET profile_id=$1 WHERE username='root'")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        let mut conn = state.db.acquire().await.unwrap();
        assert!(
            crate::api::site_admins::guard_requirement_change(&mut conn, &state.sso.config)
                .await
                .unwrap()
        );
        sqlx::query(
            "INSERT INTO profile_values(profile_id,key,value) VALUES($1,'password_login','false')",
        )
        .bind(id)
        .execute(&mut *conn)
        .await
        .unwrap();
        assert!(
            !crate::api::site_admins::guard_requirement_change(&mut conn, &state.sso.config)
                .await
                .unwrap()
        );
        assert!(
            prepare_registration(&mut conn, Some(id), &[], &[])
                .await
                .is_err()
        );
        assert_eq!(
            prepare_managed(&mut conn, Some(id), &["rchat".into()])
                .await
                .unwrap(),
            (None, vec!["rchat".to_owned()])
        );
        sqlx::query("UPDATE users SET is_site_admin=0 WHERE username='root'")
            .execute(&mut *conn)
            .await
            .unwrap();
        drop(conn);
        let stale = admin_profile_archive(State(state.clone()), Authed(root.user), Path(id)).await;
        assert_eq!(stale.err().unwrap().status(), StatusCode::NOT_FOUND);
        temp.done(state).await;
    }
}

async fn queue_move(state: &AppState, target: i64, body: Value) -> Result<Value, ApiError> {
    admin_profile_move(
        State(state.clone()),
        Authed(session(state, "root").await.user),
        Path(target),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|Json(job)| json!(job))
}

async fn progress(state: &AppState, id: i64) -> Value {
    let Json(job) = admin_profile_job(
        State(state.clone()),
        Authed(session(state, "root").await.user),
        Path(id),
    )
    .await
    .unwrap();
    json!(job)
}

#[tokio::test]
async fn a_paused_bulk_move_respects_newer_assignments_and_locked_accounts() {
    for (state, temp) in each_db("profile_move").await {
        users(&state).await;
        db::NewUser::plain("managed").add(&state.db).await;
        sqlx::query("UPDATE users SET policy_locked=1 WHERE username='managed'")
            .execute(&state.db)
            .await
            .unwrap();
        let source = sqlx::query_scalar::<_, i64>("SELECT id FROM profiles WHERE is_default=1")
            .fetch_one(&state.db)
            .await
            .unwrap();
        let target = create(&state, json!({"name":"Class","auto_join":["rchat"]}))
            .await
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        let other = create(&state, json!({"name":"Other"})).await.unwrap()["id"]
            .as_i64()
            .unwrap();
        for bad in [
            json!({}),
            json!({"usernames":[]}),
            json!({"usernames":["missing"]}),
            json!({"usernames":["student"],"from_profile":source}),
        ] {
            assert_eq!(
                queue_move(&state, target, bad).await.unwrap_err().status(),
                StatusCode::BAD_REQUEST
            );
        }
        let job = queue_move(&state, target, json!({"from_profile":source}))
            .await
            .unwrap();
        assert_eq!(job["total"], 4);
        let id = job["id"].as_i64().unwrap();
        let actor = Authed(session(&state, "root").await.user);
        let Json(paused) = admin_profile_pause(State(state.clone()), actor, Path(id))
            .await
            .unwrap();
        assert_eq!(json!(paused)["status"], "paused");
        assign(&state, other).await.unwrap();
        run_due(&state).await.unwrap();
        assert_eq!(progress(&state, id).await["done"], 0);
        let actor = Authed(session(&state, "root").await.user);
        let Json(resumed) = admin_profile_resume(State(state.clone()), actor, Path(id))
            .await
            .unwrap();
        assert_eq!(json!(resumed)["status"], "running");
        run_due(&state).await.unwrap();
        run_due(&state).await.unwrap();
        let job = progress(&state, id).await;
        assert_eq!(job["done"], 4);
        assert_eq!(job["skipped"], 3);
        assert_eq!(job["status"], "done");
        assert!(job["note"].as_str().unwrap().contains("locked"));
        let Json(members) = admin_profile_members(
            State(state.clone()),
            Authed(session(&state, "root").await.user),
            Path(target),
            Query(serde_json::from_value(json!({})).unwrap()),
        )
        .await
        .unwrap();
        assert_eq!(json!(members)["items"][0]["username"], "classmate");
        let selected = sqlx::query_as::<_, (String, Option<i64>)>(
            "SELECT username,profile_id FROM users ORDER BY username",
        )
        .fetch_all(&state.db)
        .await
        .unwrap();
        assert_eq!(
            selected,
            vec![
                ("classmate".into(), Some(target)),
                ("managed".into(), None),
                ("root".into(), None),
                ("student".into(), Some(other))
            ]
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM profile_job_targets")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            0
        );
        let member=sqlx::query_as::<_,(String,Option<i64>)>(
            "SELECT joined_kind,joined_via FROM members WHERE server='rchat' AND username='classmate'"
        ).fetch_one(&state.db).await.unwrap();
        assert_eq!(member, ("instance".into(), None));
        temp.done(state).await;
    }
}

#[tokio::test]
async fn queued_targets_are_bound_to_uids_and_inactive_profiles_do_not_block_the_queue() {
    for (state, temp) in each_db("profile_targets").await {
        users(&state).await;
        let target = create(&state, json!({"name":"Science"})).await.unwrap()["id"]
            .as_i64()
            .unwrap();
        let doomed = create(&state, json!({"name":"Retired"})).await.unwrap()["id"]
            .as_i64()
            .unwrap();
        let first = queue_move(&state, doomed, json!({"usernames":["student"]}))
            .await
            .unwrap();
        let second = queue_move(
            &state,
            target,
            json!({"usernames":["classmate","Student","student"]}),
        )
        .await
        .unwrap();
        assert_eq!(second["total"], 2);
        let Json(_) = admin_profile_archive(
            State(state.clone()),
            Authed(session(&state, "root").await.user),
            Path(doomed),
        )
        .await
        .unwrap();
        sqlx::query("DELETE FROM users WHERE username='student'")
            .execute(&state.db)
            .await
            .unwrap();
        db::NewUser::plain("student").add(&state.db).await;
        run_due(&state).await.unwrap();
        run_due(&state).await.unwrap();
        assert_eq!(
            progress(&state, first["id"].as_i64().unwrap()).await["status"],
            "failed"
        );
        let job = progress(&state, second["id"].as_i64().unwrap()).await;
        assert_eq!(job["status"], "done");
        assert_eq!(job["skipped"], 1);
        assert_eq!(
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT profile_id FROM users WHERE username='student'"
            )
            .fetch_one(&state.db)
            .await
            .unwrap(),
            None
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn catalog_reports_current_default_and_site_values_separately() {
    for (state, temp) in each_db("profile_catalog").await {
        users(&state).await;
        sqlx::query("INSERT INTO profile_values(profile_id,key,value) SELECT id,'dm_writes','false' FROM profiles WHERE is_default=1")
            .execute(&state.db).await.unwrap();
        let Json(options) = admin_profile_catalog(
            State(state.clone()),
            Authed(session(&state, "root").await.user),
        )
        .await
        .unwrap();
        let rows = json!(options);
        let by_key = |key: &str| {
            rows.as_array()
                .unwrap()
                .iter()
                .find(|row| row["key"] == key)
                .unwrap()
        };
        assert_eq!(by_key("dm_writes")["class"], "profile_only");
        assert_eq!(by_key("dm_writes")["site_value"], true);
        assert_eq!(by_key("dm_writes")["default_value"], false);
        assert_eq!(by_key("servers_per_account")["zero_unlimited"], true);
        assert_eq!(by_key("plugins")["default_value"], true);
        assert!(
            !enabled(&state.db, "student", Switch::DmWrites, true)
                .await
                .unwrap()
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn account_sessions_and_lookups_use_the_profile_limits() {
    use crate::api::{
        lookup::{LookupClass, take_for},
        token_row,
    };
    for (state, temp) in each_db("profile_limits").await {
        users(&state).await;
        let profile=create(&state,json!({"name":"Limited",
            "values":{"session_max_age_secs":3600,"session_idle_secs":300,"lookup_profile_per_minute":10}
        })).await.unwrap();
        let id = profile["id"].as_i64().unwrap();
        assign(&state, id).await.unwrap();
        let now = state.clock.unix();
        sqlx::query(
            "INSERT INTO tokens(token,username,created_at,last_used_at) VALUES($1,'student',$2,$3)",
        )
        .bind(db::secret_key("limited"))
        .bind(now - 3400)
        .bind(now - 300)
        .execute(&state.db)
        .await
        .unwrap();
        let row = token_row(&state.db, &state.limits, now, "limited")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(session_ends(&row, &state.limits).unwrap(), Some(now + 1));
        assert!(
            token_row(&state.db, &state.limits, now + 1, "limited")
                .await
                .unwrap()
                .is_none()
        );
        sqlx::query("UPDATE profile_values SET value='broken' WHERE profile_id=$1 AND key='session_idle_secs'")
            .bind(id).execute(&state.db).await.unwrap();
        assert!(
            token_row(&state.db, &state.limits, now + 1, "limited")
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            token_row(&state.db, &state.limits, now + 201, "limited")
                .await
                .unwrap()
                .is_none()
        );
        let student = session(&state, "student").await.user;
        for _ in 0..5 {
            take_for(&state, LookupClass::Profile, Some(&student))
                .await
                .unwrap();
        }
        assert_eq!(
            take_for(&state, LookupClass::Profile, Some(&student))
                .await
                .unwrap_err()
                .status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn changing_a_profile_cannot_silently_disable_the_only_admin() {
    for (state, temp) in each_db("profile_admin_floor").await {
        users(&state).await;
        let original = create(&state, json!({"name":"Manager"})).await.unwrap();
        let id = original["id"].as_i64().unwrap();
        sqlx::query("UPDATE users SET profile_id=$1 WHERE username='root'")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO settings(key,value,source) VALUES('site_admins_min','0','file')
            ON CONFLICT(key) DO UPDATE SET value='0',source='file'",
        )
        .execute(&state.db)
        .await
        .unwrap();
        let result = admin_profile_update(
            State(state.clone()),
            Authed(session(&state, "root").await.user),
            Path(id),
            Json(
                serde_json::from_value(
                    json!({"rev":original["rev"],"values":{"password_login":false}}),
                )
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(
            result.err().unwrap().error(),
            rchat_identity::protections::NO_ADMIN_LEFT
        );
        assert!(
            enabled(&state.db, "root", Switch::PasswordLogin, true)
                .await
                .unwrap()
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn policy_events_are_committed_once_per_move_and_roster_chunk() {
    use crate::ws::{WsEvent, to_bus_json};
    use rchat_wire::event::PolicyScope;
    for (state, temp) in each_db("profile_move_events").await {
        users(&state).await;
        let profile = create(&state, json!({"name":"Lab","auto_join":["rchat"]}))
            .await
            .unwrap();
        let id = profile["id"].as_i64().unwrap();
        let mut rx = state.hub.subscribe();
        queue_move(
            &state,
            id,
            json!({"usernames":["root","student","classmate"]}),
        )
        .await
        .unwrap();
        assert!(rx.try_recv().is_err());
        run_due(&state).await.unwrap();
        run_due(&state).await.unwrap();
        let mut users = vec![];
        let mut rosters = 0;
        while let Ok(event) = rx.try_recv() {
            match &event {
                WsEvent::PolicyChanged {
                    scope: PolicyScope::Account,
                    username: Some(name),
                    ..
                } => {
                    users.push(name.clone());
                }
                WsEvent::MembersChanged {
                    server,
                    joined,
                    left,
                } => {
                    assert_eq!(server, "rchat");
                    assert_eq!(joined.len(), 2);
                    assert!(left.is_empty());
                    assert!(to_bus_json(&event).unwrap().contains("student"));
                    assert_eq!(
                        json!(event),
                        json!({"type":"members_changed","server":"rchat"})
                    );
                    rosters += 1;
                }
                WsEvent::MemberJoined { .. } | WsEvent::MemberLeft { .. } => {
                    panic!("bulk roster fanout")
                }
                _ => {}
            }
        }
        users.sort();
        assert_eq!(users, ["classmate", "student"]);
        assert_eq!(rosters, 1);
        for success in [true, false] {
            let result = admin_profile_update(
                State(state.clone()),
                Authed(session(&state, "root").await.user),
                Path(id),
                Json(
                    serde_json::from_value(json!({"rev":profile["rev"],"label":"Class"})).unwrap(),
                ),
            )
            .await;
            assert_eq!(result.is_ok(), success);
            if success {
                assert!(matches!(rx.try_recv(), Ok(WsEvent::PolicyChanged {
                    scope: PolicyScope::Profile, profile_id: Some(hit), ..
                }) if hit == id));
            }
            assert!(rx.try_recv().is_err());
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_group_join_uses_one_server_audit_and_erases_deleted_accounts_from_the_sample() {
    for (state, temp) in each_db("profile_group_audit").await {
        users(&state).await;
        let target = create(&state, json!({"name":"Class","auto_join":["rchat"]}))
            .await
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        let job = queue_move(&state, target, json!({"usernames":["student","classmate"]}))
            .await
            .unwrap();
        run_due(&state).await.unwrap();
        run_due(&state).await.unwrap();
        assert_eq!(
            progress(&state, job["id"].as_i64().unwrap()).await["done"],
            2
        );
        let details = sqlx::query_scalar::<_, String>(
            "SELECT details FROM audit_log WHERE server='rchat' AND action='member.join'",
        )
        .fetch_all(&state.db)
        .await
        .unwrap();
        assert_eq!(details.len(), 1);
        let entry: Value = serde_json::from_str(&details[0]).unwrap();
        assert_eq!(entry["count"], 2);
        assert_eq!(entry["via"], "profile");
        assert!(!details[0].contains("student"));
        let mut tx = state.db.begin().await.unwrap();
        crate::api::instance_audit::forget_user(&mut tx, "student")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let sample = sqlx::query_scalar::<_, String>(
            "SELECT detail FROM instance_audit WHERE action='profile.join' AND target='rchat'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        let sample: Value = serde_json::from_str(&sample).unwrap();
        assert_eq!(sample["accounts"], json!(["classmate"]));
        assert_eq!(sample["count"], 2);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_pending_move_stops_when_its_administrator_loses_the_role() {
    for (state, temp) in each_db("profile_job_actor").await {
        users(&state).await;
        db::NewUser::plain("otheradmin")
            .admin(true)
            .add(&state.db)
            .await;
        let target = create(&state, json!({"name":"Science"})).await.unwrap()["id"]
            .as_i64()
            .unwrap();
        queue_move(&state, target, json!({"usernames":["student"]}))
            .await
            .unwrap();
        sqlx::query("UPDATE users SET is_site_admin=0 WHERE username='root'")
            .execute(&state.db)
            .await
            .unwrap();
        run_due(&state).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT status FROM profile_jobs")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            "failed"
        );
        assert_eq!(
            sqlx::query_scalar::<_, Option<i64>>(
                "SELECT profile_id FROM users WHERE username='student'"
            )
            .fetch_one(&state.db)
            .await
            .unwrap(),
            None
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn clearing_profile_lists_does_not_restore_inherited_servers() {
    for (state, temp) in each_db("profile_empty").await {
        users(&state).await;
        sqlx::query("INSERT INTO profile_servers(profile_id,server,listed,auto_join) SELECT id,'rchat',1,0 FROM profiles WHERE is_default=1")
            .execute(&state.db).await.unwrap();
        let profile = create(
            &state,
            json!({"name":"Class","values":{"servers_scope":"listed"}}),
        )
        .await
        .unwrap();
        let id = profile["id"].as_i64().unwrap();
        let defaults = vec!["rchat".to_owned()];
        let servers = async || {
            prepare_registration(
                &mut state.db.acquire().await.unwrap(),
                Some(id),
                &defaults,
                &[],
            )
            .await
            .unwrap()
            .1
        };
        let edit = async |before: &Value, mut patch: Value| {
            patch["rev"] = before["rev"].clone();
            let Json(next) = admin_profile_update(
                State(state.clone()),
                Authed(session(&state, "root").await.user),
                Path(id),
                Json(serde_json::from_value(patch).unwrap()),
            )
            .await
            .unwrap();
            json!(next)
        };
        assert!(profile["values"].get("servers_listed").is_none());
        assert!(profile["values"].get("servers_auto_join").is_none());
        assert_eq!(servers().await, defaults);
        let cleared = edit(&profile, json!({"listed":[],"auto_join":[]})).await;
        assert_eq!(cleared["values"]["servers_listed"], json!([]));
        assert_eq!(cleared["values"]["servers_auto_join"], json!([]));
        assert!(servers().await.is_empty());

        let renamed = edit(&cleared, json!({"name":"First class"})).await;
        assert_eq!(renamed["values"], cleared["values"]);
        let partial = edit(&renamed, json!({"listed":null})).await;
        assert!(partial["values"].get("servers_listed").is_none());
        assert_eq!(partial["values"]["servers_auto_join"], json!([]));
        assert!(servers().await.is_empty());

        let restored = edit(&partial, json!({"auto_join":null})).await;
        assert_eq!(restored["values"], profile["values"]);
        assert_eq!(servers().await, defaults);
        let selected = edit(&restored, json!({"listed":["rchat"],"auto_join":["rchat"]})).await;
        assert_eq!(selected["auto_join"], json!(defaults));
        let inherited = edit(&selected, json!({"listed":null,"auto_join":null})).await;
        assert_eq!(inherited["listed"], json!([]));
        assert_eq!(inherited["auto_join"], json!([]));
        assert_eq!(inherited["values"], profile["values"]);
        assert_eq!(servers().await, defaults);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn pending_and_held_members_do_not_prove_a_shared_server() {
    use crate::api::test_util::add_member;
    for (state, temp) in each_db("profile_member_gate").await {
        users(&state).await;
        let profile = create(
            &state,
            json!({
                "name":"Class", "values":{"servers_scope":"listed","dm_creation":"servers"},
                "listed":["rchat"], "auto_join":[]
            }),
        )
        .await
        .unwrap();
        assign(&state, profile["id"].as_i64().unwrap())
            .await
            .unwrap();
        for name in ["student", "classmate"] {
            add_member(&state.db, "rchat", name, 0, 0, 1).await;
        }
        let student = session(&state, "student").await;
        let policy = account_policy_of(&state, &student.user).await.unwrap();
        for (a, b, visible, shared) in [
            (1, 0, 0, false),
            (2, 0, 0, false),
            (0, 1, 1, false),
            (0, 2, 1, false),
            (3, 0, 1, true),
            (0, 0, 1, true),
        ] {
            sqlx::query("UPDATE members SET gate=CASE WHEN username='student' THEN $1 ELSE $2 END WHERE server='rchat'")
                .bind(a as i64).bind(b as i64).execute(&state.db).await.unwrap();
            assert_eq!(
                visible_servers(&state, "student", &policy, List::Listed, None)
                    .await
                    .unwrap()
                    .count,
                visible
            );
            assert_eq!(
                direct_allowed(&state.db, "student", "classmate")
                    .await
                    .unwrap()
                    .0,
                shared
            );
            assert_eq!(
                direct_allowed(&state.db, "classmate", "student")
                    .await
                    .unwrap()
                    .1,
                shared
            );
        }
        temp.done(state).await;
    }
}
