use crate::api::SettingsExt as _;
use axum::Json;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::Row;

use super::{
    Created, UserCommand, act, announce_resets, create_user, printed, reset_password, run,
};
use crate::api::auth::{LoginReq, login_at};
use crate::api::temp_passwords::Issued;
use crate::api::test_util::{done, each_db, site_sets, temp_state};
use crate::api::{ApiError, CHANGE_FIRST};
use crate::db::{Db, get_user, now, secret_key, temp_password};
use crate::limits::Limits;
use crate::state::AppState;
use crate::ws::WsEvent;

async fn count(db: &Db, sql: &str) -> i64 {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(db)
        .await
        .expect(sql)
        .try_get(0)
        .expect("count")
}

async fn sign_in(state: &AppState, name: &str, password: &str) -> Result<String, ApiError> {
    let req: LoginReq =
        serde_json::from_value(json!({"username": name, "password": password})).expect("login");
    login_at(state, req, now())
        .await
        .map(|Json(resp)| resp.token.into_inner())
}

fn says(e: ApiError) -> (StatusCode, String) {
    let ApiError(status, error, _) = e;
    (status, error)
}

#[tokio::test]
async fn the_first_account_administers_the_site_and_later_ones_do_not() {
    for (state, db) in each_db("cli_create").await {
        site_sets(&state, json!({"registration": "closed"})).await;
        let limits = Limits::default();
        let Created {
            username,
            first,
            issued,
        } = create_user(&state.db, &limits, "Olive", None)
            .await
            .expect("the first account, with sign-up closed");
        assert_eq!((username.as_str(), first), ("olive", true));
        let olive = get_user(&state.db, "olive")
            .await
            .expect("load")
            .expect("olive");
        assert!(olive.is_site_admin);
        assert_eq!(olive.display_name, "Olive");
        let second = create_user(&state.db, &limits, "dana", Some(" Dana R. "))
            .await
            .expect("a second account");
        assert!(!second.first);
        let dana = get_user(&state.db, "dana")
            .await
            .expect("load")
            .expect("dana");
        assert!(!dana.is_site_admin);
        assert_eq!(dana.display_name, "Dana R.");
        assert_eq!(
            count(
                &state.db,
                "SELECT COUNT(*) FROM users WHERE is_site_admin <> 0"
            )
            .await,
            1
        );
        for name in ["olive", "dana"] {
            assert_eq!(
                count(&state.db, &format!("SELECT COUNT(*) FROM members WHERE server = 'rchat' AND username = '{name}'")).await,
                1,
                "{name} joined the default server"
            );
            assert_eq!(
                count(
                    &state.db,
                    &format!(
                        "SELECT COUNT(*) FROM dms WHERE user_a = '{name}' AND user_b = '{name}'"
                    )
                )
                .await,
                1
            );
            assert_eq!(
                count(&state.db, &format!("SELECT COUNT(*) FROM temp_passwords WHERE username = '{name}' AND issued_by IS NULL")).await,
                1
            );
        }
        let audit: Vec<(Option<String>, String, String, Value)> = sqlx::query(
            "SELECT actor, action, target, detail FROM instance_audit WHERE action = 'user.create' ORDER BY id",
        )
        .fetch_all(&state.db)
        .await
        .expect("audit")
        .iter()
        .map(|r| {
            (
                r.try_get(0).expect("actor"),
                r.try_get(1).expect("action"),
                r.try_get(2).expect("target"),
                serde_json::from_str(&r.try_get::<String, _>(3).expect("detail")).expect("json"),
            )
        })
        .collect();
        assert_eq!(
            audit,
            [
                (
                    None,
                    "user.create".to_string(),
                    "olive".to_string(),
                    json!({"by": "cli", "display_name": "Olive", "servers": []})
                ),
                (
                    None,
                    "user.create".to_string(),
                    "dana".to_string(),
                    json!({"by": "cli", "display_name": "Dana R.", "servers": []})
                ),
            ]
        );
        let token = sign_in(&state, "olive", issued.temp_password.expose())
            .await
            .expect("signs in");
        let Err(ApiError(status, error, _)) = crate::api::user_for_token(&state, &token).await
        else {
            panic!("the session is not restricted");
        };
        assert_eq!(
            (status, error.as_str()),
            (StatusCode::FORBIDDEN, CHANGE_FIRST)
        );
        assert_eq!(
            create_user(&state.db, &limits, "OLIVE", None)
                .await
                .map(|_| ())
                .map_err(says),
            Err((StatusCode::BAD_REQUEST, "Username is taken".to_string()))
        );
        assert_eq!(
            create_user(&state.db, &limits, "a@b", None)
                .await
                .map(|_| ())
                .map_err(says),
            Err((
                StatusCode::BAD_REQUEST,
                "Usernames can't contain @".to_string()
            ))
        );
        db.done(state).await;
    }
}

#[tokio::test]
async fn host_creation_honors_the_selected_access_profile() {
    for (state, db) in each_db("cli_create_profile").await {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO profiles(name,name_key,config_key,created_at,updated_at) VALUES('Study Group','study group','class',1,1) RETURNING id"
        ).fetch_one(&state.db).await.unwrap();
        let create = |name: &str, profile: &str| UserCommand::Create {
            name: name.to_owned(),
            display_name: None,
            profile: Some(profile.to_owned()),
        };
        let limits = Limits::default();
        let sso = Default::default();
        act(&state.db, &limits, &sso, create("teacher", "class"))
            .await
            .unwrap();
        let assigned: i64 =
            sqlx::query_scalar("SELECT profile_id FROM users WHERE username='teacher'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(assigned, id);
        sqlx::query(
            "INSERT INTO profile_values(profile_id,key,value) VALUES($1,'password_login','false')",
        )
        .bind(id)
        .execute(&state.db)
        .await
        .unwrap();
        assert!(
            act(&state.db, &limits, &sso, create("student", "Study Group"))
                .await
                .is_err()
        );
        assert!(
            act(&state.db, &limits, &sso, create("student", "missing"))
                .await
                .is_err()
        );
        assert!(get_user(&state.db, "student").await.unwrap().is_none());
        db.done(state).await;
    }
}

#[tokio::test]
async fn a_reset_at_the_command_line_ends_sessions_and_reaches_a_running_server() {
    for (state, db) in each_db("cli_reset").await {
        let limits = Limits::default();
        let olive = create_user(&state.db, &limits, "olive", None)
            .await
            .expect("olive");
        create_user(&state.db, &limits, "dana", None)
            .await
            .expect("dana");
        sqlx::query("UPDATE temp_passwords SET issued_at = issued_at - 100000")
            .execute(&state.db)
            .await
            .expect("age");
        for (name, token) in [("olive", "o1"), ("olive", "o2"), ("dana", "d1")] {
            sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, $2, $3)")
                .bind(secret_key(token))
                .bind(name)
                .bind(now())
                .execute(&state.db)
                .await
                .expect("token");
        }
        crate::api::test_util::allow_password(&state, "olive").await;
        site_sets(
            &state,
            json!({"registration": "closed", "password_login": false, "temp_password_hours": 0}),
        )
        .await;
        let mut rx = state.hub.subscribe();
        assert_eq!(announce_resets(&state).await.expect("nothing new"), 0);
        let issued = reset_password(&state.db, "Olive")
            .await
            .expect("the site admin too");
        assert_eq!(issued.expires_at, None);
        assert_ne!(issued.temp_password, olive.issued.temp_password);
        assert_eq!(
            count(
                &state.db,
                "SELECT COUNT(*) FROM tokens WHERE username = 'olive'"
            )
            .await,
            0
        );
        assert_eq!(
            count(
                &state.db,
                "SELECT COUNT(*) FROM tokens WHERE username = 'dana'"
            )
            .await,
            1
        );
        assert!(
            get_user(&state.db, "olive")
                .await
                .expect("load")
                .expect("olive")
                .is_site_admin
        );
        assert_eq!(
            temp_password(&state.db, "olive")
                .await
                .expect("mark")
                .map(|t| t.expires_at),
            Some(None)
        );
        assert_eq!(
            count(&state.db, "SELECT COUNT(*) FROM instance_audit WHERE action = 'user.temp_password' AND actor IS NULL AND target = 'olive' AND detail LIKE '%\"by\":\"cli\"%'").await,
            1
        );
        assert!(
            rx.try_recv().is_err(),
            "the command line reaches no socket by itself"
        );
        assert_eq!(announce_resets(&state).await.expect("announce"), 1);
        assert!(
            matches!(rx.try_recv(), Ok(WsEvent::TokensRevoked { username }) if username == "olive")
        );
        assert!(rx.try_recv().is_err());
        sign_in(&state, "olive", issued.temp_password.expose())
            .await
            .expect("the new password");
        assert_eq!(
            reset_password(&state.db, "ghost")
                .await
                .map(|_| ())
                .map_err(says),
            Err((StatusCode::NOT_FOUND, "Not found".to_string()))
        );
        db.done(state).await;
    }
}

#[tokio::test]
async fn the_commands_print_the_password_once_with_its_lifetime() {
    let (state, path) = temp_state("cli_print").await;
    let limits = Limits::default();
    let out = act(
        &state.db,
        &limits,
        &Default::default(),
        UserCommand::Create {
            profile: None,
            name: "Olive".to_string(),
            display_name: None,
        },
    )
    .await
    .expect("create");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 4, "{out}");
    assert_eq!(lines[0], "Created the account olive.");
    assert_eq!(
        lines[1],
        "It is the first account, so it administers this site."
    );
    let password = lines[2]
        .strip_prefix("Temporary password: ")
        .expect("password line");
    sign_in(&state, "olive", password)
        .await
        .expect("the printed password signs in");
    assert_eq!(
        lines[3],
        "It signs in for 72 hours. It is shown only now. The account chooses its own password after signing in."
    );
    let out = act(
        &state.db,
        &limits,
        &Default::default(),
        UserCommand::Create {
            profile: None,
            name: "dana".to_string(),
            display_name: Some("Dana".to_string()),
        },
    )
    .await
    .expect("dana");
    assert_eq!(out.lines().count(), 3, "{out}");
    let out = act(
        &state.db,
        &limits,
        &Default::default(),
        UserCommand::ResetPassword {
            name: "DANA".to_string(),
        },
    )
    .await
    .expect("reset");
    assert!(
        out.starts_with(
            "Reset the password of dana. Its sessions are signed out.\nTemporary password: "
        ),
        "{out}"
    );
    let issued = Issued {
        temp_password: crate::secret::Handed::new("abcd-efgh".to_string()),
        expires_at: None,
    };
    assert_eq!(
        printed(&issued, 0),
        "Temporary password: abcd-efgh\nIt does not expire. It is shown only now. The account chooses its own password after signing in."
    );
    assert!(
        printed(
            &Issued {
                expires_at: Some(5),
                ..issued
            },
            1
        )
        .contains("for 1 hour.")
    );
    done(state, path).await;
}

#[tokio::test]
async fn the_tool_leaves_the_settings_and_their_config_records_alone() {
    let path = crate::db::temp_db_path("cli_records");
    let url = path.to_str().expect("path").to_string();
    let server = crate::config::AppConfig::from_map(&[
        ("DATABASE_URL", url.as_str()),
        ("AUTH_REGISTRATION", "closed"),
        ("TEMP_PASSWORD_HOURS", "5"),
    ])
    .expect("server config");
    let db = crate::db::open_with(Some(&url), &server.db_options())
        .await
        .expect("start");
    let records = |db: Db| async move {
        sqlx::query("SELECT key, value FROM settings WHERE key LIKE 'env:%' OR key IN ('registration', 'temp_password_hours') ORDER BY key")
            .fetch_all(&db)
            .await
            .expect("records")
            .iter()
            .map(|r| (r.try_get::<String, _>(0).expect("key"), r.try_get::<String, _>(1).expect("value")))
            .collect::<Vec<_>>()
    };
    let before = records(db.clone()).await;
    assert!(
        before.contains(&("env:registration".to_string(), "closed".to_string())),
        "{before:?}"
    );
    crate::db::close(&db).await;
    let tool =
        crate::config::AppConfig::from_map(&[("DATABASE_URL", url.as_str())]).expect("tool config");
    let out = run(
        &tool,
        UserCommand::Create {
            profile: None,
            name: "olive".to_string(),
            display_name: None,
        },
    )
    .await
    .expect("the tool runs without the server's settings in its env");
    assert!(out.contains("It signs in for 5 hours."), "{out}");
    let refused = run(
        &tool,
        UserCommand::ResetPassword {
            name: "nobody".to_string(),
        },
    )
    .await
    .expect_err("no such account");
    assert_eq!(refused.to_string(), "Not found");
    let db = crate::db::open(Some(&url)).await.expect("reopen");
    assert_eq!(records(db.clone()).await, before);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM users WHERE username = 'olive' AND is_site_admin = 1"
        )
        .await,
        1
    );
    crate::db::close(&db).await;
}

#[tokio::test]
async fn clear_protections_cli() {
    for (state, temp) in each_db("console_protections").await {
        let db = &state.db;
        let limits = Limits::default();
        let olive = create_user(db, &limits, "Olive", None).await.unwrap();
        create_user(db, &limits, "dana", None).await.unwrap();
        for (key, value) in [
            ("identity_ready", "1"),
            ("protection_totp", "everyone"),
            ("protection_backup_phrase", "admins"),
        ] {
            sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
                .bind(key).bind(value).execute(db).await.unwrap();
        }
        for statement in [
            "UPDATE users SET totp_at=1,recovery_pub='backup-key',recovery_set_at=1",
            "UPDATE temp_passwords SET issued_at=1",
            "INSERT INTO tokens(token,username,created_at) SELECT username,username,1 FROM users",
            "INSERT INTO account_factors(uid,kind,created_at) SELECT uid,'totp',1 FROM users",
            "INSERT INTO recovery_codes(uid,key,created_at) SELECT uid,'one-use',1 FROM users",
            "INSERT INTO second_factor_failures(uid,grp,hour_start,hour,day,day_count) SELECT uid,'*',1,2,1,2 FROM users",
            "INSERT INTO trusted_devices(id,uid,key,label,created_at,expires_at) SELECT username,uid,username,'phone',1,2 FROM users",
            "INSERT INTO protection_grace(uid,key,required_since,grace_until) SELECT uid,'totp',1,3 FROM users",
        ] {
            sqlx::query(statement).execute(db).await.unwrap();
        }
        for kind in ["totp_enrol", "second_factor"] {
            sqlx::query("INSERT INTO auth_pending(id, uid, kind, data_sealed, created_at, expires_at) SELECT username || $1, uid, $1, $2, 1, 10 FROM users")
                .bind(kind).bind(vec![1_u8]).execute(db).await.unwrap();
        }
        let clear = |all, keep_sessions| UserCommand::ClearProtections {
            name: "OLIVE".to_string(),
            all,
            keep_sessions,
        };
        let mut rx = state.hub.subscribe();
        let output = act(db, &limits, &Default::default(), clear(false, false))
            .await
            .unwrap();
        assert!(output.contains("Signed out 1 session"));
        assert_eq!(announce_resets(&state).await.unwrap(), 1);
        assert!(
            matches!(rx.try_recv(), Ok(WsEvent::TokensRevoked { username }) if username == "olive")
        );
        let after = get_user(db, "olive").await.unwrap().unwrap();
        assert_eq!(after.recovery_pub.as_deref(), Some("backup-key"));
        assert!(temp_password(db, "olive").await.unwrap().is_some());
        for table in [
            "account_factors",
            "recovery_codes",
            "second_factor_failures",
            "trusted_devices",
        ] {
            assert_eq!(count(db, &format!(
                "SELECT COUNT(*) FROM {table} f JOIN users u ON f.uid=u.uid WHERE u.username='olive'"
            )).await, 0);
            assert_eq!(count(db, &format!("SELECT COUNT(*) FROM {table}")).await, 1);
        }
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM tokens WHERE username='dana'").await,
            1
        );
        assert_eq!(count(db, "SELECT COUNT(*) FROM auth_pending WHERE uid = (SELECT uid FROM users WHERE username = 'olive')").await, 0);
        assert_eq!(count(db, "SELECT COUNT(*) FROM auth_pending").await, 2);
        let detail: String = sqlx::query_scalar(
            "SELECT detail FROM instance_audit WHERE actor IS NULL AND action='user.clear_protections' AND target='olive'",
        ).fetch_one(db).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&detail).unwrap(),
            json!({"keys":["totp"],"by":"cli","via":"console","keep_sessions":false})
        );
        let info = act(
            db,
            &limits,
            &Default::default(),
            UserCommand::Protections {
                name: "olive".into(),
            },
        )
        .await
        .unwrap();
        assert!(info.contains("new_password is overdue"));
        assert!(info.contains("totp is grace"));
        assert!(info.contains("backup_phrase is met"));
        for secret in [
            "backup-key",
            "one-use",
            "phone",
            olive.issued.temp_password.expose().as_str(),
        ] {
            assert!(!info.contains(secret) && !output.contains(secret) && !detail.contains(secret));
        }
        sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES('second','olive',1)")
            .execute(db)
            .await
            .unwrap();
        let output = act(db, &limits, &Default::default(), clear(true, true))
            .await
            .unwrap();
        assert!(output.contains("Existing sessions were kept"));
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM tokens WHERE username='olive'").await,
            1
        );
        assert!(
            get_user(db, "olive")
                .await
                .unwrap()
                .unwrap()
                .recovery_pub
                .is_none()
        );
        assert!(temp_password(db, "olive").await.unwrap().is_some());
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM protection_grace g JOIN users u ON u.uid=g.uid
            WHERE u.username='olive' AND g.key IN ('totp','backup_phrase') AND g.required_since>1
              AND g.grace_until IS NULL"
            )
            .await,
            2
        );
        assert!(
            act(
                db,
                &limits,
                &Default::default(),
                UserCommand::Protections {
                    name: "nobody".into()
                }
            )
            .await
            .is_err()
        );
        temp.done(state).await;
    }
}

async fn command(state: &AppState, action: UserCommand) -> Result<String, ApiError> {
    act(&state.db, &state.limits, &state.sso.config, action).await
}

#[tokio::test]
async fn account_pages_name_everyone_without_identifying_staff() {
    use crate::db::NewUser;
    for (state, db) in each_db("cli_list").await {
        let names: Vec<_> = (0..51).map(|n| format!("user{n:02}")).collect();
        for (i, name) in names.iter().enumerate() {
            NewUser::plain(name).admin(i == 10).add(&state.db).await;
        }
        NewUser::plain("gone")
            .hash(crate::db::PURGING_HASH)
            .add(&state.db)
            .await;
        let page = |after| command(&state, UserCommand::List { after });
        assert_eq!(page(None).await.unwrap(), names[..50].join("\n"));
        assert_eq!(page(Some("User49".into())).await.unwrap(), names[50]);
        assert!(page(Some(names[50].clone())).await.unwrap().is_empty());
        db.done(state).await;
    }
}

#[tokio::test]
async fn console_account_actions_reach_live_sessions_and_use_the_deletion_grace_period() {
    use super::SessionsCommand;
    use crate::db::NewUser;
    for (state, db) in each_db("cli_accounts").await {
        NewUser::plain("olive").admin(true).add(&state.db).await;
        NewUser::plain("dana").add(&state.db).await;
        let change = |action| command(&state, action);
        for action in [
            UserCommand::Suspend {
                name: "olive".into(),
            },
            UserCommand::Delete {
                name: "olive".into(),
            },
        ] {
            let message = change(action).await.unwrap_err().to_string();
            assert!(!message.to_lowercase().contains("admin"));
        }
        for action in [
            UserCommand::Suspend {
                name: "Dana".into(),
            },
            UserCommand::Sessions {
                action: SessionsCommand::Revoke {
                    name: "dana".into(),
                },
            },
            UserCommand::Delete {
                name: "dana".into(),
            },
        ] {
            sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'dana', $2)")
                .bind(secret_key("session"))
                .bind(now())
                .execute(&state.db)
                .await
                .unwrap();
            change(action.clone()).await.unwrap();
            assert_eq!(count(&state.db, "SELECT COUNT(*) FROM tokens").await, 0);
            let mut events = state.hub.subscribe();
            assert_eq!(announce_resets(&state).await.unwrap(), 1);
            assert!(
                matches!(events.try_recv().unwrap(), WsEvent::TokensRevoked { username } if username == "dana")
            );
            if matches!(action, UserCommand::Suspend { .. }) {
                assert!(
                    get_user(&state.db, "dana")
                        .await
                        .unwrap()
                        .unwrap()
                        .suspended_at
                        .is_some()
                );
                change(UserCommand::Unsuspend {
                    name: "dana".into(),
                })
                .await
                .unwrap();
                assert!(
                    get_user(&state.db, "dana")
                        .await
                        .unwrap()
                        .unwrap()
                        .suspended_at
                        .is_none()
                );
            }
        }
        let due = crate::api::account_deletion::due(&state.db, "dana")
            .await
            .unwrap()
            .unwrap();
        let asked = crate::db::accounts::deletion_asked(&state.db, "dana")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(due, asked + crate::api::account_deletion::GRACE_SECS);
        assert_eq!(
            count(
                &state.db,
                "SELECT COUNT(*) FROM instance_audit WHERE target='dana' AND actor IS NULL"
            )
            .await,
            4
        );
        db.done(state).await;
    }
}

#[tokio::test]
async fn unlocking_clears_only_the_accounts_own_sign_in_rows() {
    use crate::api::{auth, names};
    for (state, db) in each_db("cli_unlock").await {
        for name in ["a_b", "axb", "a_bx"] {
            crate::db::NewUser::plain(name).add(&state.db).await;
            let user = get_user(&state.db, name).await.unwrap().unwrap();
            let keys = names::pace_keys(Some(&user), name);
            auth::throttle_sign_in(&state.db, &keys, now())
                .await
                .unwrap();
        }
        command(&state, UserCommand::Unlock { name: "A_B".into() })
            .await
            .unwrap();
        let rows: Vec<String> = sqlx::query_scalar("SELECT username FROM login_attempts")
            .fetch_all(&state.db)
            .await
            .unwrap();
        for name in ["a_b", "axb", "a_bx"] {
            let user = get_user(&state.db, name).await.unwrap().unwrap();
            for key in names::pace_keys(Some(&user), name) {
                assert_eq!(rows.contains(&key), name != "a_b");
                assert_eq!(rows.contains(&format!("{key}\n-")), name != "a_b");
            }
        }
        db.done(state).await;
    }
}

#[tokio::test]
async fn signup_uses_the_live_controls_and_only_records_changes() {
    use crate::api::{Settings, admin::set_registration, features::Registration};
    for (state, db) in each_db("cli_signup").await {
        for mode in [
            Registration::Closed,
            Registration::Closed,
            Registration::Codes,
            Registration::Sso,
            Registration::Open,
        ] {
            set_registration(&state.db, &state.sso.config, mode)
                .await
                .unwrap();
            assert_eq!(Settings::cached(&state.db).await.registration, mode);
        }
        let rows: Vec<String> = sqlx::query_scalar("SELECT detail FROM instance_audit WHERE actor IS NULL AND action = 'settings.change' AND target = 'registration' ORDER BY id")
            .fetch_all(&state.db).await.unwrap();
        let changes: Vec<Value> = rows
            .iter()
            .map(|row| serde_json::from_str(row).unwrap())
            .collect();
        assert_eq!(
            changes,
            [
                json!({"by":"cli","key":"registration","from":"open","to":"closed"}),
                json!({"by":"cli","key":"registration","from":"closed","to":"codes"}),
                json!({"by":"cli","key":"registration","from":"codes","to":"sso"}),
                json!({"by":"cli","key":"registration","from":"sso","to":"open"}),
            ]
        );
        db.done(state).await;
    }
    let (state, path) = crate::api::test_util::temp_state_env(
        "cli_signup_pinned",
        &[
            ("AUTH_REGISTRATION", "closed"),
            ("SETTINGS_PINNED", "AUTH_REGISTRATION"),
        ],
    )
    .await;
    let error = set_registration(&state.db, &state.sso.config, Registration::Open)
        .await
        .unwrap_err();
    assert!(error.error().contains("AUTH_REGISTRATION"));
    assert_eq!(
        Settings::load(&state.db).await.registration,
        Registration::Closed
    );
    done(state, path).await;
}
