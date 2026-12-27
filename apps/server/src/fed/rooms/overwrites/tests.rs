use super::*;
use crate::{
    api::{
        servers,
        test_util::{add_member, done},
    },
    instance::Instance,
    ws::Hub,
};
use rchat_perms::{masks, registry::p2p_wire};
use rchat_wire::PermRow;

#[test]
fn shared_overwrites_translate_masks_without_losing_permissions() {
    let mut row = PermRow {
        subject: "everyone".into(),
        view: true,
        send: false,
        history: true,
        allow: 0,
        deny: 0,
        merge: false,
    };
    let legacy = Rule::hosted(&row).unwrap();
    assert_eq!(
        legacy.masks().unwrap(),
        (masks::VIEW | masks::HISTORY, masks::SEND_GROUP)
    );
    row.subject = "u:reader".into();
    assert!(Rule::hosted(&row).is_err(), "legacy member rows merge");
    row.allow = masks::SEND as i64;
    row.deny = masks::HISTORY as i64;
    let rule = Rule::hosted(&row).unwrap();
    assert_eq!(rule.allow, p2p_wire("SendMessages"));
    assert_eq!(rule.deny, p2p_wire("ReadHistory"));
    row.merge = true;
    assert!(Rule::hosted(&row).is_err());
    row.merge = false;
    for bits in [masks::HISTORY, masks::VIEW_MEMBERS, masks::MANAGE_CHANNELS] {
        row.allow = bits as i64;
        assert!(Rule::hosted(&row).is_err());
    }
    let key = (b64u(&[1; 8]), "r:everyone".to_owned());
    assert_eq!(Change::parse(rule.body(&key)).unwrap(), (key.clone(), rule));
    assert_eq!(
        Change::parse(Rule::default().body(&key)).unwrap().1,
        Rule::default()
    );
    for extra in [
        json!({"allow":1u32<<31}),
        json!({"mode":"merge"}),
        json!({"subj":"r:3"}),
        json!({"subj":"u:reader"}),
        json!({"deny":rule.allow}),
        json!({"allow":p2p_wire("ManageRoles")}),
    ] {
        let mut body = rule.body(&key);
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(Change::parse(body).is_err());
    }
}

async fn instance(tag: &str, origin: &str) -> (AppState, std::path::PathBuf) {
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    sqlx::query("INSERT INTO servers(name,display_name,created_at,roles_order_confirmed) VALUES('club','Club',1,1)")
        .execute(&state.db).await.unwrap();
    (state, path)
}

async fn set(state: &AppState, user: &User, id: i64, body: Value) -> Result<(), ApiError> {
    Box::pin(servers::set_channel_perm(
        State(state.clone()),
        Authed(user.clone()),
        Path(id),
        Json(serde_json::from_value(body).unwrap()),
    ))
    .await
    .map(|_| ())
}

async fn deliver(home: &AppState, copy: &AppState, room: &str, cursor: &mut i64) -> Vec<String> {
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
    let mut kinds = Vec::new();
    for (position, wire) in rows {
        let event = Event::parse(wire.clone()).unwrap();
        kinds.push(event.field("t").to_owned());
        if event.field("t") == "chperm" {
            assert_ne!(event.body("subj"), "u:reader");
            Change::parse(event.value["c"].clone()).unwrap();
        }
        for _ in 0..2 {
            Box::pin(project::receive(
                copy,
                &peer,
                room,
                Event::parse(wire.clone()).unwrap(),
                &settings,
            ))
            .await
            .unwrap();
        }
        *cursor = position;
    }
    kinds
}

#[tokio::test]
async fn shared_overwrites_checkpoint_live_edits_and_retries_keep_local_ids() {
    let (home, hp) = instance("room_rules_home", "https://home.example").await;
    let (copy, cp) = instance("room_rules_copy", "https://copy.example").await;
    for name in ["owner", "reader"] {
        db::NewUser::plain(name).add(&home.db).await;
        add_member(&home.db, "club", name, i64::from(name == "owner"), 0, 1).await;
    }
    let owner = db::get_user(&home.db, "owner").await.unwrap().unwrap();
    let reader = db::get_user(&home.db, "reader").await.unwrap().unwrap();
    for db in [&home.db, &copy.db] {
        sqlx::query("INSERT INTO channels(server,name,created_at) VALUES('club','general',1)")
            .execute(db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO roles(server,name,color,position,perms) VALUES('club','Readers','#abcdef',1,0)")
            .execute(db).await.unwrap();
    }
    let channel: i64 = sqlx::query_scalar("SELECT id FROM channels WHERE server='club'")
        .fetch_one(&home.db)
        .await
        .unwrap();
    let group: i64 = sqlx::query_scalar(
        "INSERT INTO channel_categories(server,name,created_at,style)
         VALUES('club','Work',1,'line') RETURNING id",
    )
    .fetch_one(&home.db)
    .await
    .unwrap();
    let synced: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at,category_id,position,perm_sync)
         VALUES('club','synced',1,$1,1,1) RETURNING id",
    )
    .bind(group)
    .fetch_one(&home.db)
    .await
    .unwrap();
    let role: i64 = sqlx::query_scalar("SELECT id FROM roles WHERE server='club'")
        .fetch_one(&home.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_roles(server,username,role_id) VALUES('club','reader',$1)")
        .bind(role)
        .execute(&home.db)
        .await
        .unwrap();
    for rule in [
        json!({"subject":"everyone","deny":masks::SEND}),
        json!({"subject":format!("r:{role}"),"allow":masks::SEND}),
        json!({"subject":"u:reader","deny":masks::HISTORY}),
    ] {
        set(&home, &owner, channel, rule).await.unwrap();
    }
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
    let request = delivery::offer(&home.db, &room).await.unwrap();
    Box::pin(sharing::accept(
        &copy,
        &peers::origin("home.example").unwrap(),
        request,
    ))
    .await
    .unwrap();
    let (key, local, local_role): (String, i64, i64) = sqlx::query_as(
        "SELECT r.server,c.channel,p.id FROM fed_rooms r JOIN fed_room_channels c ON c.room=r.room
         JOIN channels ch ON ch.id=c.channel AND ch.name='general'
         JOIN roles p ON p.server=r.server WHERE r.room=$1",
    )
    .bind(&room)
    .fetch_one(&copy.db)
    .await
    .unwrap();
    assert_ne!(key, "club");
    assert_ne!(channel, local);
    assert_ne!(role, local_role);
    let rows = || {
        sqlx::query_as::<_, (String, i64, i64)>(
            "SELECT subject,allow,deny FROM channel_perms WHERE channel_id=$1 ORDER BY subject",
        )
        .bind(local)
        .fetch_all(&copy.db)
    };
    assert_eq!(
        rows().await.unwrap(),
        [
            ("everyone".to_owned(), 0, masks::SEND as i64),
            (format!("r:{local_role}"), masks::SEND as i64, 0),
            ("u:reader@home.example".to_owned(), 0, masks::HISTORY as i64),
        ]
    );
    // The same name with a different uid must not inherit a signed rule.
    let mut drift = db::begin_write(&home.db).await.unwrap();
    let (original, _) = roles::acting(&home, &mut drift, "club", &owner)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE fed_room_identities SET uid=$1 WHERE room=$2 AND member='reader'")
        .bind(owner.uid)
        .bind(&room)
        .execute(&mut *drift)
        .await
        .unwrap();
    assert!(check(&mut drift, &original).await.is_err());
    drift.rollback().await.unwrap();
    let rule = json!({"subject":"u:reader","deny":masks::VIEW});
    assert!(set(&home, &reader, channel, rule.clone()).await.is_err());
    for unsupported in [
        json!({"subject":"u:reader","mode":"merge","allow":masks::VIEW}),
        json!({"subject":"everyone","deny":masks::VIEW_MEMBERS}),
    ] {
        assert!(set(&home, &owner, channel, unsupported).await.is_err());
    }
    assert!(deliver(&home, &copy, &room, &mut cursor).await.is_empty());
    // A smaller new-offer threshold must not truncate an existing room.
    let lowered = home
        .clone()
        .with_limits(std::sync::Arc::new(crate::limits::Limits {
            fed_shared_acl_events: 1,
            ..crate::limits::Limits::default()
        }));
    set(&lowered, &owner, channel, rule).await.unwrap();
    assert!(
        access::resolve_channel(&home.db, channel, Some(&reader), &Proof::none())
            .await
            .is_err()
    );
    let mut notifications = copy.hub.subscribe();
    assert_eq!(deliver(&home, &copy, &room, &mut cursor).await, ["chperm"]);
    assert_eq!(rows().await.unwrap()[2].2, masks::VIEW as i64);
    assert!(
        matches!(notifications.try_recv(),Ok(WsEvent::ChannelPermsChanged { server,channel_id }) if server==key && channel_id==local)
    );
    assert!(notifications.try_recv().is_err());
    let _ = Box::pin(servers::clear_channel_perm(
        State(home.clone()),
        Authed(owner.clone()),
        Path((channel, "u:reader".to_owned())),
    ))
    .await
    .unwrap();
    assert_eq!(deliver(&home, &copy, &room, &mut cursor).await, ["chperm"]);
    assert_eq!(rows().await.unwrap().len(), 2);
    assert!(
        access::resolve_channel(&home.db, channel, Some(&reader), &Proof::none())
            .await
            .is_ok()
    );
    set(
        &home,
        &owner,
        synced,
        json!({"subject":"everyone","deny":masks::HISTORY}),
    )
    .await
    .unwrap();
    assert_eq!(
        deliver(&home, &copy, &room, &mut cursor).await,
        ["chperm", "chcat"]
    );
    let projected: (i64, i64) = sqlx::query_as(
        "SELECT c.perm_sync,p.deny FROM channels c JOIN channel_perms p ON p.channel_id=c.id
         WHERE c.server=$1 AND c.name='synced' AND p.subject='everyone'",
    )
    .bind(&key)
    .fetch_one(&copy.db)
    .await
    .unwrap();
    assert_eq!(projected, (0, masks::HISTORY as i64));
    // A departed identity's overwrite remains in the signed history, but
    // neither holder may keep a hosted grant attached to the reusable name.
    set(
        &home,
        &owner,
        channel,
        json!({"subject":"u:reader","allow":masks::SEND}),
    )
    .await
    .unwrap();
    assert_eq!(deliver(&home, &copy, &room, &mut cursor).await, ["chperm"]);
    assert_eq!(rows().await.unwrap().len(), 3);
    let _ = Box::pin(servers::kick_member(
        State(home.clone()),
        Authed(owner.clone()),
        Path("club".to_owned()),
        Json(serde_json::from_value(json!({"username":"reader"})).unwrap()),
    ))
    .await
    .unwrap();
    assert_eq!(deliver(&home, &copy, &room, &mut cursor).await, ["kick"]);
    assert_eq!(rows().await.unwrap().len(), 2);
    assert!(
        sqlx::query("SELECT 1 FROM channel_perms WHERE channel_id=$1 AND subject='u:reader'")
            .bind(channel)
            .fetch_optional(&home.db)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("DELETE FROM channel_perms WHERE channel_id=$1 AND subject='everyone'")
        .bind(channel)
        .execute(&home.db)
        .await
        .unwrap();
    assert!(
        set(
            &home,
            &owner,
            channel,
            json!({"subject":"everyone","deny":masks::VIEW})
        )
        .await
        .is_err()
    );
    assert!(deliver(&home, &copy, &room, &mut cursor).await.is_empty());
    done(home, hp).await;
    done(copy, cp).await;
}
