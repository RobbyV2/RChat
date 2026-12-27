use super::*;
use crate::api::test_util::{done, mem_user, temp_state_config};
use serde_json::{Value, json};

fn patch(body: Value) -> Json<SettingsPatch> {
    Json(serde_json::from_value(body).expect("settings patch"))
}

#[tokio::test]
async fn site_social_switches_are_sparse_and_keep_personal_choices_private() {
    let (state, path) = temp_state_config("admin_social", &[]).await;
    let initial = get_settings(State(state.clone())).await.0;
    assert!(initial.guest_posts && initial.post_video && !initial.activitypub);
    let changed = patch_settings(
        State(state.clone()),
        Authed(mem_user("root", true)),
        patch(json!({"guest_posts": false, "post_video": false, "activitypub": true})),
    )
    .await
    .unwrap()
    .0;
    assert!(!changed.guest_posts && !changed.post_video && changed.activitypub);
    assert!(
        changed.profile_posts && changed.public_posts && changed.post_media && changed.post_audio
    );
    assert_eq!(changed.guests_enabled, initial.guests_enabled);
    let public = serde_json::to_value(get_settings(State(state.clone())).await.0).unwrap();
    assert_eq!(public["guest_posts"], false);
    assert_eq!(public["activitypub"], true);
    for personal in [
        "activitypub_publish",
        "activitypub_receive",
        "recommend_posts",
        "chronological",
    ] {
        assert!(public.get(personal).is_none(), "{personal}");
        assert!(Control::find(personal).is_none(), "{personal}");
    }
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT target FROM instance_audit WHERE actor='root' AND action='settings.change' ORDER BY target",
    )
    .fetch_all(&state.db)
    .await
    .unwrap();
    assert_eq!(rows, ["activitypub", "guest_posts", "post_video"]);
    done(state, path).await;
}

#[tokio::test]
async fn social_pins_are_hidden_from_non_admins_and_block_the_whole_patch() {
    let env = [
        ("FEATURE_ACTIVITYPUB", "off"),
        ("SETTINGS_PINNED", "FEATURE_ACTIVITYPUB"),
    ];
    let (state, path) = temp_state_config("admin_social_pin", &env).await;
    let mut events = state.hub.subscribe();
    let request = || patch(json!({"post_bookmarks": false, "activitypub": true}));
    let hidden = patch_settings(
        State(state.clone()),
        Authed(mem_user("reader", false)),
        request(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
    assert!(hidden.reason().is_none());
    let view = get_config(State(state.clone()), Authed(mem_user("root", true)))
        .await
        .unwrap()
        .0;
    let control = view
        .controls
        .iter()
        .find(|c| c.key == "activitypub")
        .unwrap();
    assert!(control.pinned && control.same);
    assert_eq!(control.source, "pinned");
    assert_eq!(control.env, "FEATURE_ACTIVITYPUB");

    let limited = RepairAdmin {
        user: mem_user("root", true),
        limited: Some(ApiError::setup(
            "Finish setup",
            "protection_totp",
            vec!["totp".into()],
        )),
    };
    let refused = repair_settings(State(state.clone()), limited, request()).await;
    assert_eq!(refused.err().unwrap().status(), StatusCode::FORBIDDEN);
    let pinned = patch_settings(
        State(state.clone()),
        Authed(mem_user("root", true)),
        request(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(pinned.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        pinned.error(),
        "Set in the server config: FEATURE_ACTIVITYPUB"
    );
    assert_eq!(
        pinned.reason().unwrap().field.as_deref(),
        Some("activitypub")
    );
    assert!(events.try_recv().is_err());
    let kept = PublicSettings::load(&state.db).await;
    assert!(kept.post_bookmarks && !kept.activitypub);
    done(state, path).await;
}

#[tokio::test]
async fn a_reload_can_lock_guest_viewing_after_an_admin_patch_was_checked() {
    let source = crate::db::temp_db_path("social_controls");
    std::fs::write(&source, "version=1").unwrap();
    let (state, path) = temp_state_config(
        "admin_social_reload",
        &[("RCHAT_CONFIG", source.to_str().unwrap())],
    )
    .await;
    crate::db::NewUser::plain("owner")
        .hash("hash")
        .admin(true)
        .add(&state.db)
        .await;
    let owner = get_user(&state.db, "owner").await.unwrap().unwrap();
    let edit = SettingsEdit::new(
        &state.db,
        vec![("social_feed", "0".into()), ("guest_posts", "1".into())],
    )
    .await
    .unwrap();

    std::fs::write(&source, "version=1\n[settings]\nguest_posts=false").unwrap();
    let _ = crate::api::config_file::admin_config_reload(
        State(state.clone()),
        Authed(owner.clone()),
        Json(Default::default()),
    )
    .await
    .unwrap();
    std::fs::remove_file(&source).unwrap();
    let mut tx = state.db.begin().await.unwrap();
    crate::api::two_factor::requirements::hold_site_admins(&mut tx)
        .await
        .unwrap();
    let before = control_rows(&mut tx).await.unwrap();
    let error = edit
        .apply(
            &mut tx,
            &before,
            SettingsEditor::Admin(&owner),
            &state.sso.config,
            state.clock.unix(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.error(), "Set in the config file");
    assert_eq!(
        error.reason().unwrap().field.as_deref(),
        Some("guest_posts")
    );
    assert_eq!(control_rows(&mut tx).await.unwrap(), before);
    tx.rollback().await.unwrap();
    let current = get_settings(State(state.clone())).await.0;
    assert!(!current.guest_posts && current.social_feed);
    done(state, path).await;
}
