use super::*;

#[test]
fn only_the_shared_presentation_fields_cross_instances() {
    let mut view = View::initial("Team".into());
    view.apply("about", &json!({"icon":"identicon","text":"The team"}))
        .unwrap();
    view.apply("colors", &json!({"name":"#334455","banner":null}))
        .unwrap();
    view.apply("member_list", &json!({"hide":true,"members_visible":false}))
        .unwrap();
    view.check(None).unwrap();
    assert_eq!(view.about.text.as_deref(), Some("The team"));
    assert!(view.list.hide);
    assert!(!view.list.members_visible);
    for (kind, body) in [
        (
            "about",
            json!({"icon":"letter","text":"a","pic":"unverified"}),
        ),
        ("colors", json!({"name":null,"banner":null,"tint":"red"})),
        ("settings", json!({"name":"test","history":"shared"})),
        ("profile_mode", json!({"mode":"unknown"})),
        ("member_list", json!({"hide":false,"allow_roles":["x"]})),
        (
            "member_list",
            json!({"hide":"true","members_visible":false}),
        ),
    ] {
        assert!(view.apply(kind, &body).is_err());
    }
    view.apply("settings", &json!({"name":"  "})).unwrap();
    assert!(view.check(None).is_err());
}

async fn instance(tag: &str, origin: &str) -> (AppState, std::path::PathBuf) {
    use crate::{instance::Instance, ws::Hub};
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    // A collision at the recipient forces an independent local server key.
    sqlx::query("INSERT INTO servers(name,display_name,created_at,roles_order_confirmed) VALUES('club','Club',1,1)")
        .execute(&state.db).await.unwrap();
    (state, path)
}

async fn view(state: &AppState, server: &str) -> View {
    let mut conn = state.db.acquire().await.unwrap();
    View::hosted(&mut conn, server).await.unwrap()
}

#[tokio::test]
async fn signed_server_presentation_keeps_the_local_key_and_access_policy() {
    use crate::api::test_util::{add_member, done};
    let (home, hp) = instance("settings_home", "https://home.example").await;
    let (copy, cp) = instance("settings_copy", "https://copy.example").await;
    db::NewUser::plain("owner").add(&home.db).await;
    add_member(&home.db, "club", "owner", 1, 0, 1).await;
    sqlx::query("INSERT INTO channels(server,name,created_at) VALUES('club','general',1)")
        .execute(&home.db)
        .await
        .unwrap();
    sqlx::query("UPDATE servers SET description='Before',icon_kind='identicon',banner_color='#113355',
        name_color='#123456',members_visible=0,hide_members=1,profiles_mode='no_names' WHERE name='club'")
        .execute(&home.db).await.unwrap();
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
    let (room, cursor): (String, i64) =
        sqlx::query_as("SELECT room,checkpoint_end FROM fed_rooms WHERE server='club'")
            .fetch_one(&home.db)
            .await
            .unwrap();
    let offer = delivery::offer(&home.db, &room).await.unwrap();
    let peer = peers::origin("home.example").unwrap();
    Box::pin(sharing::accept(&copy, &peer, offer))
        .await
        .unwrap();
    let local: String = sqlx::query_scalar("SELECT server FROM fed_rooms WHERE room=$1")
        .bind(&room)
        .fetch_one(&copy.db)
        .await
        .unwrap();
    assert_ne!(local, "club");
    let original = view(&home, "club").await;
    assert_eq!(view(&copy, &local).await, original);
    let owner = db::get_user(&home.db, "owner").await.unwrap().unwrap();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    for (expected, unsafe_change) in [(false, false), (true, true)] {
        assert!(
            Box::pin(begin(
                &home,
                &mut tx,
                "club",
                &owner,
                expected,
                unsafe_change
            ))
            .await
            .is_err()
        );
    }
    tx.rollback().await.unwrap();
    let patch = json!({"name":"Club rooms","description":null,"icon_kind":"letter","name_color":null,
        "banner_color":"#CC7700","members_visible":true,"hide_members":false,"profiles_mode":"off"});
    let _ = Box::pin(api::servers::update_server(
        State(home.clone()),
        Authed(owner),
        Path("club".to_owned()),
        Json(serde_json::from_value(patch).unwrap()),
    ))
    .await
    .unwrap();
    let expected = view(&home, "club").await;
    assert_eq!(expected.display.name, "Club rooms");
    assert!(expected.about.text.is_none());
    assert_eq!(expected.about.icon, IconKind::Letter);
    assert!(expected.colors.name.is_none());
    assert_eq!(expected.colors.banner.as_deref(), Some("#cc7700"));
    assert!(expected.list.members_visible && !expected.list.hide);
    assert_eq!(expected.profiles.mode, ProfilesMode::Off);
    let settings = Settings::cached(&copy.db).await;
    let rows: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT wire FROM fed_room_log WHERE room=$1 AND position>$2 ORDER BY position",
    )
    .bind(&room)
    .bind(cursor)
    .fetch_all(&home.db)
    .await
    .unwrap();
    let mut changes = Vec::new();
    let mut updates = copy.hub.subscribe();
    for wire in rows {
        let event = Event::parse(wire.clone()).unwrap();
        if event.field("t") != "mark" {
            changes.push(event.field("t").to_owned());
        }
        Box::pin(project::receive(&copy, &peer, &room, event, &settings))
            .await
            .unwrap();
        Box::pin(project::receive(
            &copy,
            &peer,
            &room,
            Event::parse(wire).unwrap(),
            &settings,
        ))
        .await
        .unwrap();
    }
    assert_eq!(
        changes,
        ["settings", "about", "colors", "member_list", "profile_mode"]
    );
    assert_eq!(view(&copy, &local).await, expected);
    let mut delivered = Vec::new();
    while let Ok(event) = updates.try_recv() {
        if let crate::ws::WsEvent::ServerUpdated { server } = event {
            delivered.push(server);
        }
    }
    assert_eq!(delivered.len(), changes.len());
    let last = delivered.last().unwrap();
    assert_eq!(last.name, local);
    assert_eq!(last.display_name, expected.display.name);
    assert_eq!(last.description, expected.about.text);
    assert_eq!(last.hide_members, expected.list.hide);
    assert_eq!(last.members_visible, expected.list.members_visible);
    assert_eq!(view(&copy, "club").await, View::initial("Club".into()));
    let policy: (String, i64, i64) =
        sqlx::query_as("SELECT join_mode,listed,public_read FROM servers WHERE name=$1")
            .bind(local)
            .fetch_one(&copy.db)
            .await
            .unwrap();
    assert_eq!(policy, ("closed".into(), 0, 0));
    done(home, hp).await;
    done(copy, cp).await;
}
