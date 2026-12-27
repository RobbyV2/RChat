use super::*;

#[test]
fn removing_a_category_moves_its_channels_and_separators_first() {
    let mut before = Layout::default();
    before.categories.insert(
        "group".into(),
        json!({"id":"group","name":"Work","pos":0,"style":"line"}),
    );
    before.separators.insert(
        "line".into(),
        json!({"id":"line","label":"Below","cat":"group","pos":1,"style":"dots"}),
    );
    before.channels.insert(
        "chat".into(),
        json!({"ch":"chat","cat":"group","sync":true,"pos":0}),
    );
    before.validate().unwrap();
    let mut after = Layout::default();
    after.separators.insert(
        "line".into(),
        json!({"id":"line","label":"Below","cat":null,"pos":1,"style":"dots"}),
    );
    after.channels.insert(
        "chat".into(),
        json!({"ch":"chat","cat":null,"sync":false,"pos":0}),
    );
    after.validate().unwrap();
    let changes = after.changes(&before).unwrap();
    assert_eq!(
        changes.iter().map(|e| e.kind).collect::<Vec<_>>(),
        ["chcat", "chsep", "category"]
    );
    assert_eq!(
        changes.last().unwrap().body,
        json!({"id":"group","gone":true})
    );
    assert!(after.changes(&after).unwrap().is_empty());
    before.categories.clear();
    assert!(before.validate().is_err());
    after.channels.get_mut("chat").unwrap()["sync"] = json!(true);
    assert!(after.validate().is_err());
    after.channels.clear();
    after.separators.get_mut("line").unwrap()["style"] = json!("invalid");
    assert!(after.validate().is_err());
}

async fn instance(tag: &str, origin: &str) -> (AppState, std::path::PathBuf) {
    use crate::{instance::Instance, ws::Hub};
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    sqlx::query("INSERT INTO servers(name,display_name,created_at,roles_order_confirmed) VALUES('club','Club',1,1)")
        .execute(&state.db).await.unwrap();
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
        // Retry the same delivery after a lost acknowledgment.
        for _ in 0..2 {
            let event = Event::parse(wire.clone()).unwrap();
            Box::pin(project::receive(copy, &peer, room, event, &settings))
                .await
                .unwrap();
        }
        *cursor = position;
    }
}

#[tokio::test]
async fn signed_layout_keeps_local_ids_and_places_across_renames_moves_and_deletions() {
    use crate::api::test_util::{add_member, done};
    let (home, hp) = instance("category_home", "https://home.example").await;
    let (copy, cp) = instance("category_copy", "https://copy.example").await;
    db::NewUser::plain("owner").add(&home.db).await;
    add_member(&home.db, "club", "owner", 1, 0, 1).await;
    for db in [&home.db, &copy.db] {
        sqlx::query("INSERT INTO channel_categories(server,name,created_at,style) VALUES('club','Work',1,'line')")
            .execute(db).await.unwrap();
    }
    let group: i64 = sqlx::query_scalar("SELECT id FROM channel_categories WHERE server='club'")
        .fetch_one(&home.db)
        .await
        .unwrap();
    let channel:i64=sqlx::query_scalar("INSERT INTO channels(server,name,category_id,perm_sync,position,created_at) VALUES('club','general',$1,1,1,1) RETURNING id")
        .bind(group).fetch_one(&home.db).await.unwrap();
    let line:i64=sqlx::query_scalar("INSERT INTO channel_separators(server,label,category_id,style,position,created_at) VALUES('club','Start here',$1,'plain',0,1) RETURNING id")
        .bind(group).fetch_one(&home.db).await.unwrap();
    let sealer = secrets::Sealer::of(&home.db).await.unwrap();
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
    let before = hosted::current_layout(&copy.db, &server)
        .await
        .unwrap()
        .unwrap();
    let imported = &before.categories[0];
    assert_ne!(imported.id, group);
    assert_eq!(imported.name, "Work");
    assert_eq!(imported.style.as_str(), "line");
    assert_eq!(before.separators[0].category_id, Some(imported.id));
    assert_eq!(before.separators[0].label, "Start here");
    assert_eq!(before.separators[0].after, 0);
    let visitor = api::test_util::mem_user("visitor", true);
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    assert!(
        Box::pin(begin(&copy, &mut tx, &server, &visitor))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    let owner = db::get_user(&home.db, "owner").await.unwrap().unwrap();
    let state = || State(home.clone());
    let who = || Authed(owner.clone());
    let path = || Path("club".to_owned());
    // Assigning an inherited overwrite and pulling it into a channel are
    // both permission writes, even when the translated rules would be empty.
    use api::servers::category_perms::{set_category_perm, sync_channel_perms};
    let rule = json!({"subject":"everyone","allow":0,"deny":rchat_perms::masks::SEND});
    let blocked = Box::pin(set_category_perm(
        state(),
        who(),
        Path(group),
        Json(serde_json::from_value(rule).unwrap()),
    ))
    .await
    .err()
    .expect("shared copy accepted unsigned category grants");
    assert_eq!(blocked.status(), StatusCode::CONFLICT);
    assert!(blocked.error().contains("permission change"));
    let sync = Box::pin(sync_channel_perms(
        state(),
        who(),
        Path(channel),
        Json(serde_json::from_value(json!({"confirm":true})).unwrap()),
    ))
    .await
    .err()
    .expect("shared copy accepted inherited permissions");
    assert_eq!(sync.status(), StatusCode::CONFLICT);
    assert!(sync.error().contains("permission change"));
    let _ = Box::pin(hosted::rename_category(
        state(),
        who(),
        Path(group),
        Json(serde_json::from_value(json!({"name":"Team","style":"dots"})).unwrap()),
    ))
    .await
    .unwrap();
    let Json(second) = Box::pin(hosted::create_category(
        state(),
        who(),
        path(),
        Json(serde_json::from_value(json!({"name":"Planning"})).unwrap()),
    ))
    .await
    .unwrap();
    let version = hosted::layout_version(&home.db, "club").await.unwrap();
    let req = json!({"version":version,"uncategorized":[],"categories":[
        {"id":second.id,"channels":[channel]},{"id":group,"channels":[]}],
        "separators":[{"id":line,"category_id":second.id,"after":1}]});
    let _ = Box::pin(hosted::reorder_layout(
        state(),
        who(),
        path(),
        Json(serde_json::from_value(req).unwrap()),
    ))
    .await
    .unwrap();
    relay(&home, &copy, &room, &mut cursor).await;
    let moved = hosted::current_layout(&copy.db, &server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(moved.categories[0].name, "Planning");
    assert_eq!(moved.categories[0].channels, imported.channels);
    assert_eq!(moved.categories[1].id, imported.id);
    assert_eq!(moved.categories[1].name, "Team");
    assert_eq!(moved.separators[0].after, 1);
    assert_eq!(moved.separators[0].id, before.separators[0].id);
    let synced: i64 =
        sqlx::query_scalar("SELECT perm_sync FROM channels WHERE server=$1 AND name='general'")
            .bind(&server)
            .fetch_one(&copy.db)
            .await
            .unwrap();
    assert_eq!(synced, 0);
    let _ = Box::pin(hosted::delete_category(state(), who(), Path(second.id)))
        .await
        .unwrap();
    let _ = Box::pin(api::separators::delete_separator(
        state(),
        who(),
        Path(line),
    ))
    .await
    .unwrap();
    relay(&home, &copy, &room, &mut cursor).await;
    let end = hosted::current_layout(&copy.db, &server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(end.categories.len(), 1);
    assert_eq!(end.uncategorized, imported.channels);
    assert!(end.separators.is_empty());
    let Json(new_line) = Box::pin(api::separators::create_separator(
        state(),
        who(),
        path(),
        Json(serde_json::from_value(json!({"category_id":group})).unwrap()),
    ))
    .await
    .unwrap();
    let _ = Box::pin(api::separators::update_separator(
        state(),
        who(),
        Path(new_line.id),
        Json(serde_json::from_value(json!({"label":"Start","style":"line"})).unwrap()),
    ))
    .await
    .unwrap();
    relay(&home, &copy, &room, &mut cursor).await;
    let latest = hosted::current_layout(&copy.db, &server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest.separators[0].category_id, Some(imported.id));
    assert_eq!(latest.separators[0].label, "Start");
    assert_eq!(latest.separators[0].style.as_str(), "line");
    done(home, hp).await;
    done(copy, cp).await;
}
