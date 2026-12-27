use super::*;
use crate::{
    api::test_util::{add_member, done},
    instance::Instance,
    ws::Hub,
};
use api::profiles as api_profiles;

#[test]
fn only_canonical_room_fields_round_trip() {
    let join = b64u(&[9; 32]);
    let body = json!({"in":join,"nick":"Ann","bio":"First\nsecond","av":{"kind":"identicon","bg":"#123abc"},"bn":"#010203"});
    let p = wire::decode(&body).unwrap();
    assert_eq!(wire::profile(&json!({"joinId":join}), &p).unwrap(), body);
    for (field, value) in [
        ("nick", json!(" Ann ")),
        ("bio", json!("x".repeat(191))),
        ("av", json!({"kind":"color"})),
        ("bn", json!("red")),
        ("rpic", json!({})),
        ("avatar_image", json!("private")),
        ("name", json!("account default")),
        ("binding", json!({})),
        ("reason", json!("local audit only")),
        ("in", json!("wrong")),
    ] {
        let mut bad = body.clone();
        bad[field] = value;
        assert!(wire::decode(&bad).is_err(), "{field}");
    }
    let mut local = p;
    local.look.avatar_image = Some("private".into());
    assert!(wire::profile(&json!({"joinId":join}), &local).is_err());
    assert_eq!(
        wire::decode(&json!({"in":join})).unwrap(),
        Stored::default()
    );
}

#[test]
fn signed_resets_apply_to_one_membership_and_respect_lock_expiry() {
    let ik = Keys::new().unwrap().ik.id();
    let join = b64u(&[9; 32]);
    let reset = Reset::new(&ik, &[ProfileField::Name], Some(LOCKED_FOR_GOOD));
    let body = reset.body();
    assert_eq!(body["until"], 9_007_199_254_740_991_i64);
    assert_eq!(Reset::read(&body).unwrap().until, Some(LOCKED_FOR_GOOD));
    for bad in [
        json!({"to":ik,"fields":["email"]}),
        json!({"to":ik,"fields":["bio","bio"]}),
        json!({"to":ik,"fields":["bio"],"reason":"private"}),
        json!({"to":ik,"fields":[],"until":-1}),
        json!({"to":ik,"fields":["name"],"until":0}),
    ] {
        assert!(Reset::read(&bad).is_err());
    }
    let mut row = json!({"m":"join","joinId":join,"profile":{"in":join,"nick":"Ann","bio":"hello","bn":"#000000"},
        "reset":{"hide":["name"],"lock":{"until":101,"fields":["bio"]}}});
    let active = wire::effective(&row, 100).unwrap();
    assert_eq!(active.locked_until, Some(101));
    assert_eq!(active.look.name, None);
    assert_eq!(active.bio, None);
    assert_eq!(active.banner_color.as_deref(), Some("#000000"));
    let expired = wire::effective(&row, 101).unwrap();
    assert_eq!(expired.locked_until, None);
    assert_eq!(expired.look.name, None);
    assert_eq!(expired.bio.as_deref(), Some("hello"));
    row["joinId"] = json!(b64u(&[10; 32]));
    assert!(wire::effective(&row, 101).is_err());
}

async fn instance(tag: &str, origin: &str) -> (AppState, std::path::PathBuf) {
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    (state, path)
}

async fn relay(home: &AppState, copy: &AppState, room: &str, cursor: &mut i64) {
    let peer = peers::origin("home.example").unwrap();
    let settings = Settings::cached(&copy.db).await;
    let rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(
        "SELECT position,wire FROM fed_room_log WHERE room=$1 AND position>$2 ORDER BY position",
    )
    .bind(room)
    .bind(*cursor)
    .fetch_all(&home.db)
    .await
    .unwrap();
    assert!(!rows.is_empty());
    for (position, wire) in rows {
        for _ in 0..2 {
            let event = Event::parse(wire.clone()).unwrap();
            assert!(event.value["c"].get("reason").is_none());
            Box::pin(project::receive(copy, &peer, room, event, &settings))
                .await
                .unwrap();
        }
        *cursor = position;
    }
}

async fn patch(home: &AppState, user: &User, body: Value) -> Result<(), ApiError> {
    let _ = Box::pin(api_profiles::patch_profile(
        State(home.clone()),
        Authed(user.clone()),
        Path("club".into()),
        Json(serde_json::from_value(body).unwrap()),
    ))
    .await?;
    Ok(())
}

#[tokio::test]
async fn checkpoint_edits_and_moderation_follow_member_keys() {
    let (home, hp) = instance("room_profiles_home", "https://home.example").await;
    let (copy, cp) = instance("room_profiles_copy", "https://copy.example").await;
    sqlx::query("INSERT INTO servers(name,display_name,creator,created_at,roles_order_confirmed) VALUES('club','Club','owner',1,1)")
        .execute(&home.db).await.unwrap();
    sqlx::query("INSERT INTO channels(server,name,created_at) VALUES('club','general',1)")
        .execute(&home.db)
        .await
        .unwrap();
    for name in ["owner", "reader", "reviewer"] {
        db::NewUser::plain(name).add(&home.db).await;
        add_member(&home.db, "club", name, i64::from(name == "owner"), 0, 1).await;
    }
    let role: i64 = sqlx::query_scalar(
        "INSERT INTO roles(server,name,color,perms,position)
         VALUES('club','Reviewers','#abcdef',$1,7) RETURNING id",
    )
    .bind(value("ManageProfiles") as i64)
    .fetch_one(&home.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO user_roles(server,role_id,username) VALUES('club',$1,'reviewer')")
        .bind(role)
        .execute(&home.db)
        .await
        .unwrap();
    let owner = db::get_user(&home.db, "owner").await.unwrap().unwrap();
    let reader = db::get_user(&home.db, "reader").await.unwrap().unwrap();
    let reviewer = db::get_user(&home.db, "reviewer").await.unwrap().unwrap();
    patch(
        &home,
        &reader,
        json!({
            "name":"Rae","bio":"notes","avatar_kind":"color",
            "avatar_color":"#123abc","banner_color":"#765432"
        }),
    )
    .await
    .unwrap();
    let sealer = secrets::Sealer::of(&home.db).await.unwrap();
    // A hidden override must not escape through a checkpoint, and refusal
    // leaves the private row and the unshared server intact.
    let mut tx = db::begin_write(&home.db).await.unwrap();
    lock_owner(&mut tx, "club", "owner").await.unwrap();
    sqlx::query("UPDATE servers SET profiles_mode='no_names' WHERE name='club'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        Box::pin(sharing::start(
            &home,
            &mut tx,
            &sealer,
            "club",
            "owner",
            "copy.example"
        ))
        .await
        .is_err()
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        hosted::stored(&home.db, "club", "reader")
            .await
            .unwrap()
            .look
            .name
            .as_deref(),
        Some("Rae")
    );
    let mut tx = db::begin_write(&home.db).await.unwrap();
    lock_owner(&mut tx, "club", "owner").await.unwrap();
    Box::pin(sharing::start(
        &home,
        &mut tx,
        &sealer,
        "club",
        "owner",
        "copy.example",
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (room, mut cursor): (String, i64) =
        sqlx::query_as("SELECT room,checkpoint_end FROM fed_rooms WHERE server='club'")
            .fetch_one(&home.db)
            .await
            .unwrap();
    let offer = delivery::offer(&home.db, &room).await.unwrap();
    Box::pin(sharing::accept(
        &copy,
        &peers::origin("home.example").unwrap(),
        offer,
    ))
    .await
    .unwrap();
    let server: String = sqlx::query_scalar("SELECT server FROM fed_rooms WHERE room=$1")
        .bind(&room)
        .fetch_one(&copy.db)
        .await
        .unwrap();
    let read = async || {
        hosted::stored(&copy.db, &server, "reader@home.example")
            .await
            .unwrap()
    };
    assert_eq!(
        read().await,
        hosted::stored(&home.db, "club", "reader").await.unwrap()
    );
    let mut reused = reader.clone();
    reused.uid = owner.uid;
    assert!(
        patch(&home, &reused, json!({"name":"Wrong"}))
            .await
            .is_err()
    );
    patch(&home, &reader, json!({"bio":"updated"}))
        .await
        .unwrap();
    relay(&home, &copy, &room, &mut cursor).await;
    assert_eq!(read().await.bio.as_deref(), Some("updated"));
    let path = || Path(("club".into(), "reader".into()));
    let _ = Box::pin(api_profiles::reset_member_profile(
        State(home.clone()),
        Authed(reviewer),
        path(),
        Json(
            serde_json::from_value(
                json!({"fields":["name","avatar"],"lock_secs":-1,"reason":"local reason"}),
            )
            .unwrap(),
        ),
    ))
    .await
    .unwrap();
    relay(&home, &copy, &room, &mut cursor).await;
    let reset = read().await;
    assert_eq!(reset.locked_until, Some(LOCKED_FOR_GOOD));
    assert_eq!(reset.look.name, None);
    assert_eq!(reset.look.avatar_kind, None);
    assert_eq!(reset.bio.as_deref(), Some("updated"));
    assert_eq!(reset.banner_color.as_deref(), Some("#765432"));
    assert!(patch(&home, &reader, json!({"bio":null})).await.is_err());
    let _ = Box::pin(api_profiles::unlock_member_profile(
        State(home.clone()),
        Authed(owner),
        path(),
    ))
    .await
    .unwrap();
    relay(&home, &copy, &room, &mut cursor).await;
    assert_eq!(read().await.locked_until, None);
    // The member can choose the same values again once unlocked, even
    // though the ACL rejects duplicate writes to the profile register.
    patch(
        &home,
        &reader,
        json!({
            "name":"Rae","avatar_kind":"color","avatar_color":"#123abc"
        }),
    )
    .await
    .unwrap();
    relay(&home, &copy, &room, &mut cursor).await;
    assert_eq!(read().await.look.name.as_deref(), Some("Rae"));
    let _ = Box::pin(api_profiles::delete_profile(
        State(home.clone()),
        Authed(reader),
        Path("club".into()),
    ))
    .await
    .unwrap();
    relay(&home, &copy, &room, &mut cursor).await;
    assert_eq!(read().await, Stored::default());
    done(home, hp).await;
    done(copy, cp).await;
}
