use super::*;
use crate::{
    api::test_util::{add_member, done},
    instance::Instance,
    ws::Hub,
};
use rchat_perms::registry::{p2p_wire, value};
use std::path::PathBuf;

#[test]
fn only_exactly_representable_text_roles_cross() {
    let mut role = snapshot::Role {
        name: "Moderators".into(),
        color: 0xabc123,
        pos: 2,
        bits: p2p_wire("DeleteMessages") | p2p_wire("SendMessages"),
    };
    assert_eq!(
        role.hosted_bits().unwrap(),
        value("DeleteMessages") | masks::SEND
    );
    for name in ["Kick", "BanMembers", "TimeoutMembers"] {
        role.bits = p2p_wire(name);
        assert_eq!(role.hosted_bits().unwrap(), value(name));
    }
    for bits in [
        p2p_wire("ManageRoles"),
        p2p_wire("ManageServer"),
        1 << 10,
        1 << 31,
    ] {
        role.bits = bits;
        assert!(role.hosted_bits().is_err());
    }
}

async fn relay_acl(home: &AppState, copy: &AppState, room: &str, cursor: &mut i64) -> Vec<String> {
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
        let e = Event::parse(wire.clone()).unwrap();
        kinds.push(e.field("t").to_owned());
        Box::pin(project::receive(copy, &peer, room, e, &settings))
            .await
            .unwrap();
        // Losing an acknowledgement must never duplicate a grant or
        // replay an earlier value of a register.
        Box::pin(project::receive(
            copy,
            &peer,
            room,
            Event::parse(wire).unwrap(),
            &settings,
        ))
        .await
        .unwrap();
        *cursor = position;
    }
    kinds
}

#[tokio::test]
async fn hosted_edits_replicate_with_stable_ids_rank_and_member_timeouts() {
    use crate::api::{servers, timeouts};
    let (home, hp) = instance("roles_live_home", "https://home.example").await;
    let (copy, cp) = instance("roles_live_copy", "https://copy.example").await;
    sqlx::query(
        "UPDATE servers SET creator='owner',join_messages=0,leave_messages=0 WHERE name='club'",
    )
    .execute(&home.db)
    .await
    .unwrap();
    for name in ["owner", "mod", "reader"] {
        db::NewUser::plain(name).add(&home.db).await;
        add_member(&home.db, "club", name, i64::from(name == "owner"), 0, 1).await;
    }
    sqlx::query("INSERT INTO channels(server,name,created_at) VALUES('club','general',1)")
        .execute(&home.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO roles(server,name,color) VALUES('club','existing','#333333')")
        .execute(&copy.db)
        .await
        .unwrap();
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
    let server: String = sqlx::query_scalar("SELECT server FROM fed_rooms WHERE room=$1")
        .bind(&room)
        .fetch_one(&copy.db)
        .await
        .unwrap();
    let owner = db::get_user(&home.db, "owner").await.unwrap().unwrap();
    let moderator = db::get_user(&home.db, "mod").await.unwrap().unwrap();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    // No room action can be authorized from the name of an earlier
    // account, even if the requester presents the owner name.
    let mut wrong_uid = owner.clone();
    wrong_uid.uid = moderator.uid;
    assert!(begin(&home, &mut tx, "club", &wrong_uid).await.is_err());
    assert!(begin(&home, &mut tx, "club", &moderator).await.is_err());
    tx.rollback().await.unwrap();
    let app = || State(home.clone());
    let who = || Authed(owner.clone());
    let club = || Path("club".to_owned());
    let body = |name: &str, bits: u64| {
        Json(serde_json::from_value(json!({"name":name,"color":"#123456","perms":bits})).unwrap())
    };
    let forbidden = Box::pin(servers::create_role(
        app(),
        who(),
        club(),
        body("Manage roles", value("ManageRoles")),
    ))
    .await;
    assert!(forbidden.is_err());
    assert!(relay_acl(&home, &copy, &room, &mut cursor).await.is_empty());
    let Json(first) = Box::pin(servers::create_role(
        app(),
        who(),
        club(),
        body("First", value("DeleteMessages")),
    ))
    .await
    .unwrap();
    let path = || Path(("club".to_owned(), first.id));
    let _ = Box::pin(servers::assign_role(
        app(),
        who(),
        path(),
        Json(serde_json::from_value(json!({"username":"mod"})).unwrap()),
    ))
    .await
    .unwrap();
    assert_eq!(
        relay_acl(&home, &copy, &room, &mut cursor).await,
        ["role_create", "assign"]
    );
    let local: i64 = sqlx::query_scalar(
        "SELECT role_id FROM user_roles WHERE server=$1 AND username='mod@home.example'",
    )
    .bind(&server)
    .fetch_one(&copy.db)
    .await
    .unwrap();
    assert_ne!(local, first.id);
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    let remote = lock(&mut tx, &room, "home.example").await.unwrap();
    sqlx::query("UPDATE fed_room_identities SET dk='wrong-device' WHERE room=$1 AND member='mod@home.example'")
        .bind(&room).execute(&mut *tx).await.unwrap();
    assert!(check(&mut tx, &remote).await.is_err());
    tx.rollback().await.unwrap();
    let bits = value("DeleteMessages") | value("TimeoutMembers");
    let _ = Box::pin(servers::update_role(
        app(),
        who(),
        path(),
        Json(
            serde_json::from_value(
                json!({"name":"Moderators","color":"#123abc","perms":bits,"mask":bits}),
            )
            .unwrap(),
        ),
    ))
    .await
    .unwrap();
    let Json(second) = Box::pin(servers::create_role(
        app(),
        who(),
        club(),
        body("Second", 0),
    ))
    .await
    .unwrap();
    let version: i64 = sqlx::query_scalar("SELECT roles_version FROM servers WHERE name='club'")
        .fetch_one(&home.db)
        .await
        .unwrap();
    let _ = Box::pin(servers::reorder_roles(
        app(),
        who(),
        club(),
        Json(
            serde_json::from_value(json!({"version":version,"order":[second.id,first.id]}))
                .unwrap(),
        ),
    ))
    .await
    .unwrap();
    let changes = relay_acl(&home, &copy, &room, &mut cursor).await;
    assert!(changes.iter().any(|kind| kind == "role_meta"));
    assert!(changes.iter().any(|kind| kind == "role_bits"));
    assert!(changes.iter().any(|kind| kind == "role_move"));
    let row: (String, String, i64, i64) = sqlx::query_as(
        "SELECT r.name,r.color,r.perms,r.position FROM roles r JOIN user_roles u ON u.role_id=r.id
         WHERE r.server=$1 AND r.id=$2 AND u.username='mod@home.example'",
    )
    .bind(&server)
    .bind(local)
    .fetch_one(&copy.db)
    .await
    .unwrap();
    assert_eq!(row, ("Moderators".into(), "#123abc".into(), bits as i64, 1));
    let reader = || Path(("club".to_owned(), "reader".to_owned()));
    let Json(term) = Box::pin(timeouts::set_timeout(
        app(),
        Authed(moderator.clone()),
        reader(),
        Json(serde_json::from_value(json!({"seconds":300,"reason":"pause"})).unwrap()),
    ))
    .await
    .unwrap();
    assert_eq!(
        relay_acl(&home, &copy, &room, &mut cursor).await,
        ["timeout"]
    );
    let stored:(i64,String,String)=sqlx::query_as(
        "SELECT until,reason,set_by FROM member_timeouts WHERE server=$1 AND username='reader@home.example'"
    ).bind(&server).fetch_one(&copy.db).await.unwrap();
    assert_eq!(
        stored,
        (term.until, "pause".into(), "mod@home.example".into())
    );
    let _ = Box::pin(timeouts::remove_timeout(
        app(),
        Authed(moderator.clone()),
        reader(),
    ))
    .await
    .unwrap();
    let _ = Box::pin(servers::unassign_role(
        app(),
        who(),
        Path(("club".into(), first.id, "mod".into())),
    ))
    .await
    .unwrap();
    assert_eq!(
        relay_acl(&home, &copy, &room, &mut cursor).await,
        ["timeout", "revoke"]
    );
    assert!(sqlx::query("SELECT 1 FROM member_timeouts WHERE server=$1 UNION ALL SELECT 1 FROM user_roles WHERE server=$1")
        .bind(&server).fetch_optional(&copy.db).await.unwrap().is_none());
    assert!(
        Box::pin(timeouts::set_timeout(
            app(),
            Authed(moderator.clone()),
            reader(),
            Json(serde_json::from_value(json!({"seconds":60})).unwrap())
        ))
        .await
        .is_err()
    );
    // A fresh assignment is effective again. Leaving cuts it on both
    // holders, without making a later, unrelated role edit fail.
    let _ = Box::pin(servers::assign_role(
        app(),
        who(),
        path(),
        Json(serde_json::from_value(json!({"username":"mod"})).unwrap()),
    ))
    .await
    .unwrap();
    let _ = Box::pin(servers::leave_server(app(), Authed(moderator), club()))
        .await
        .unwrap();
    assert_eq!(
        relay_acl(&home, &copy, &room, &mut cursor).await,
        ["assign", "leave"]
    );
    assert!(
        sqlx::query("SELECT role_id FROM user_roles WHERE server=$1")
            .bind(&server)
            .fetch_optional(&copy.db)
            .await
            .unwrap()
            .is_none()
    );
    let _ = Box::pin(servers::delete_role(app(), who(), path()))
        .await
        .unwrap();
    assert_eq!(
        relay_acl(&home, &copy, &room, &mut cursor).await,
        ["role_del"]
    );
    assert!(
        sqlx::query("SELECT 1 FROM roles WHERE server=$1 AND id=$2")
            .bind(&server)
            .bind(local)
            .fetch_optional(&copy.db)
            .await
            .unwrap()
            .is_none()
    );
    // Sign from the same prefix on two different devices. Delivering
    // the leave first must not give this role to a departed account or
    // make the owner's next device sequence impossible to admit.
    let mut tx = db::begin_write(&home.db).await.unwrap();
    sqlx::query("UPDATE fed_rooms SET state='live' WHERE room=$1")
        .bind(&room)
        .execute(&mut *tx)
        .await
        .unwrap();
    let source = lock(&mut tx, &room, "copy.example").await.unwrap();
    let recipient: String = sqlx::query_scalar(
        "SELECT ik FROM fed_room_identities WHERE room=$1 AND member='reader' AND joined=1",
    )
    .bind(&room)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let view = snapshot::View::load(&mut tx, &source).await.unwrap();
    let wire_id = view.ids.values().next().unwrap();
    let grant = signed(
        &home,
        &mut tx,
        &source,
        &source.owner,
        "assign",
        json!({"role":wire_id,"to":recipient}),
    )
    .await;
    let stamp = seen(&mut tx, &source, &recipient).await.unwrap();
    let leave = signed(
        &home,
        &mut tx,
        &source,
        &recipient,
        "leave",
        json!({"seen":stamp}),
    )
    .await;
    append(&mut tx, &source, &grant, true, None).await.unwrap();
    let next = signed(
        &home,
        &mut tx,
        &source,
        &source.owner,
        "role_meta",
        json!({"role":wire_id,"color":0x123456,"name":"Renamed"}),
    )
    .await;
    tx.rollback().await.unwrap();
    let peer = peers::origin("home.example").unwrap();
    let settings = Settings::cached(&copy.db).await;
    for e in [&leave, &grant, &grant, &next] {
        Box::pin(project::receive(
            &copy,
            &peer,
            &room,
            Event::parse(e.wire.clone()).unwrap(),
            &settings,
        ))
        .await
        .unwrap();
    }
    assert!(
        sqlx::query("SELECT 1 FROM user_roles WHERE server=$1")
            .bind(&server)
            .fetch_optional(&copy.db)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT name FROM roles WHERE server=$1")
            .bind(&server)
            .fetch_one(&copy.db)
            .await
            .unwrap(),
        "Renamed"
    );
    done(home, hp).await;
    done(copy, cp).await;
}

async fn instance(tag: &str, origin: &str) -> (AppState, PathBuf) {
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    sqlx::query(
        "INSERT INTO servers(name,display_name,created_at,roles_order_confirmed)
         VALUES('club','Club',1,1)",
    )
    .execute(&state.db)
    .await
    .unwrap();
    (state, path)
}

async fn prepare(tx: &mut AnyConnection, room: &Room) {
    sqlx::query(
        "INSERT INTO fed_rooms(room,server,home,original,host,owner_ik,state,checkpoint,created_at)
         VALUES($1,'club',$2,'club',$3,$4,'joining',$5,1)",
    )
    .bind(&room.id)
    .bind(&room.home)
    .bind(&room.peer)
    .bind(&room.owner)
    .bind(Vec::<u8>::new())
    .execute(&mut *tx)
    .await
    .unwrap();
    let channel: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES('club','general',1) RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO fed_room_channels(room,ch,channel) VALUES($1,$2,$3)")
        .bind(&room.id)
        .bind(b64u(&[1; 8]))
        .bind(channel)
        .execute(tx)
        .await
        .unwrap();
}

async fn signed(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    ik: &str,
    kind: &'static str,
    body: Value,
) -> Event {
    let keys = keys(state, tx, room, ik).await.unwrap();
    replica(tx, &room.id, Some(&keys.dk.id()))
        .await
        .unwrap()
        .sign(keys, kind, body, state.clock.unix() * 1000)
        .unwrap()
        .pop()
        .unwrap()
}

// Exercise the projection directly so drift, replay and denied events can
// be tried in the same transactions on either side.
#[tokio::test]
async fn signed_roles_and_moderation_on_two_holders() {
    let (home, hp) = instance("role_home", "https://home.example").await;
    let (copy, cp) = instance("role_copy", "https://copy.example").await;
    let now = home.clock.unix();
    let at = now * 1000;
    for name in ["owner", "mod", "writer", "peer"] {
        db::NewUser::plain(name).add(&home.db).await;
        add_member(&home.db, "club", name, i64::from(name == "owner"), 0, now).await;
    }
    // Same local part on the copy. Only the qualified remote member may
    // get the grant, even if the hosted integer ids differ between sites.
    db::NewUser::plain("mod").add(&copy.db).await;
    sqlx::query("INSERT INTO servers(name,display_name,created_at) VALUES('other','Other',1)")
        .execute(&copy.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO roles(server,name,color) VALUES('other','Local','#ffffff')")
        .execute(&copy.db)
        .await
        .unwrap();
    let owner = Keys::new().unwrap();
    let genesis = Event::genesis(
        &owner,
        json!({"name":"Club","owner":"owner","home":"home.example"}),
        at,
    )
    .unwrap();
    let room = Room {
        id: genesis.id.clone(),
        server: "club".into(),
        home: "home.example".into(),
        original: "club".into(),
        peer: "copy.example".into(),
        owner: owner.ik.id(),
    };
    let remote = Room {
        id: room.id.clone(),
        server: room.server.clone(),
        home: room.home.clone(),
        original: room.original.clone(),
        peer: room.home.clone(),
        owner: room.owner.clone(),
    };
    let sealer = secrets::Sealer::of(&home.db).await.unwrap();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    let mut other = db::begin_write(&copy.db).await.unwrap();
    prepare(&mut tx, &room).await;
    prepare(&mut other, &remote).await;
    append(&mut tx, &room, &genesis, true, None).await.unwrap();
    let ch = b64u(&[1; 8]);
    let mut ids = BTreeMap::new();
    for (name, k) in [
        ("owner", &owner),
        ("mod", &Keys::new().unwrap()),
        ("writer", &Keys::new().unwrap()),
        ("peer", &Keys::new().unwrap()),
    ] {
        let (ik, dk) = (k.ik.id(), k.dk.id());
        identity(
            &mut tx,
            &room,
            name,
            &room.home,
            &ik,
            &dk,
            Some(k.seal(&room.id, &sealer).unwrap()),
            true,
        )
        .await
        .unwrap();
        let qualified = sharing::remote_person(&mut other, &remote, name, now)
            .await
            .unwrap();
        identity(
            &mut other, &remote, &qualified, &room.home, &ik, &dk, None, true,
        )
        .await
        .unwrap();
        sharing::project_member(&mut other, &remote, &qualified, now)
            .await
            .unwrap();
        if name == "owner" {
            sign(
                &home,
                &mut tx,
                &room,
                &ik,
                "channel",
                json!({"id":ch,"kind":"text","name":"general","pos":0,"text_only":false}),
                None,
                at,
            )
            .await
            .unwrap();
        } else {
            sign(
                &home,
                &mut tx,
                &room,
                &room.owner,
                "add",
                json!({"to":ik,"dk":dk,"account":name,"host":room.home}),
                None,
                at,
            )
            .await
            .unwrap();
            sign(&home, &mut tx, &room, &ik, "join", json!({}), None, at)
                .await
                .unwrap();
        }
        ids.insert(name, ik);
    }
    check(&mut tx, &room).await.unwrap();
    // The P2P room understands these bits, but their hosted writes aren't
    // replicated. Even a real owner signature cannot enable them.
    let unprojectable = signed(
        &home,
        &mut tx,
        &room,
        &room.owner,
        "role_create",
        json!({"pos":1,"name":"Managers","bits":p2p_wire("ManageRoles"),"color":0}),
    )
    .await;
    let mut rejected = replica(&mut tx, &room.id, None).await.unwrap();
    rejected.acl.push((
        unprojectable.id,
        unprojectable.wire,
        unprojectable.record.unwrap(),
    ));
    assert!(Snapshot::from_acl(&mut rejected.restore().unwrap(), &room.owner).is_err());
    Snapshot::hosted(&mut tx, &room).await.unwrap();
    for gate in [1, 2, 3, 0] {
        sqlx::query("UPDATE members SET gate=$1 WHERE server='club' AND username='owner'")
            .bind(i64::from(gate))
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(Snapshot::hosted(&mut tx, &room).await.is_ok(), gate == 0);
    }
    let role: i64 = sqlx::query_scalar(
        "INSERT INTO roles(server,name,color,perms,position)
         VALUES('club','Mods','#abcdef',$1,7) RETURNING id",
    )
    .bind(value("ViewAuditLog") as i64)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(Snapshot::hosted(&mut tx, &room).await.is_err());
    sqlx::query("UPDATE roles SET perms=$1 WHERE id=$2")
        .bind(value("DeleteMessages") as i64)
        .bind(role)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_roles(server,role_id,username) VALUES('club',$1,'mod'),('club',$1,'peer')")
        .bind(role).execute(&mut *tx).await.unwrap();
    assert!(check(&mut tx, &room).await.is_err());
    sqlx::query(
        "INSERT INTO sso_grants(server,username,role_id,created_at) VALUES('club','mod',$1,1)",
    )
    .bind(role)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(Box::pin(seed(&home, &mut tx, &room, at)).await.is_err());
    sqlx::query("DELETE FROM sso_grants WHERE server='club'")
        .execute(&mut *tx)
        .await
        .unwrap();
    Box::pin(seed(&home, &mut tx, &room, at)).await.unwrap();
    let transfer = replica(&mut tx, &room.id, None)
        .await
        .unwrap()
        .checkpoint(owner)
        .unwrap();
    for event in engine::verify(&room.id, &transfer, at).unwrap() {
        append(&mut other, &remote, &event, false, None)
            .await
            .unwrap();
    }
    install(&copy, &mut other, &remote).await.unwrap();
    check(&mut other, &remote).await.unwrap();
    let local_id: i64 = sqlx::query_scalar("SELECT id FROM roles WHERE server='club'")
        .fetch_one(&mut *other)
        .await
        .unwrap();
    assert_ne!(local_id, role);
    assert_eq!(
        access::plain_member_perms_in(&mut other, "club", "mod")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        access::plain_member_perms_in(&mut other, "club", "mod@home.example")
            .await
            .unwrap(),
        value("DeleteMessages") as i64
    );
    // A role cannot override a member denial, and an unsigned local
    // permission change cannot pass the projection check.
    let channel: i64 =
        sqlx::query_scalar("SELECT channel FROM fed_room_channels WHERE room=$1 AND ch=$2")
            .bind(&room.id)
            .bind(&ch)
            .fetch_one(&mut *other)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO channel_perms(channel_id,subject,deny) VALUES($1,'u:mod@home.example',$2)",
    )
    .bind(channel)
    .bind(value("DeleteMessages") as i64)
    .execute(&mut *other)
    .await
    .unwrap();
    assert!(
        allow_redaction(&mut other, &remote, &ids["mod"], &ids["writer"], &ch)
            .await
            .is_err()
    );
    assert!(check(&mut other, &remote).await.is_err());
    sqlx::query("UPDATE channel_perms SET deny=$2 WHERE channel_id=$1")
        .bind(channel)
        .bind(masks::VIEW as i64)
        .execute(&mut *other)
        .await
        .unwrap();
    assert!(
        allow_redaction(&mut other, &remote, &ids["mod"], &ids["mod"], &ch)
            .await
            .is_err()
    );
    sqlx::query("DELETE FROM channel_perms WHERE channel_id=$1")
        .bind(channel)
        .execute(&mut *other)
        .await
        .unwrap();
    assert!(
        allow_redaction(&mut other, &remote, &ids["mod"], &ids["writer"], "unmapped")
            .await
            .is_err()
    );
    check(&mut other, &remote).await.unwrap();

    for (i, (by, target, allowed)) in [
        ("mod", "writer", true),
        ("mod", "peer", false),
        ("mod", "owner", false),
        ("writer", "mod", false),
        ("owner", "mod", true),
        ("writer", "writer", true),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            allow_redaction(&mut tx, &room, &ids[by], &ids[target], &ch)
                .await
                .is_ok(),
            allowed
        );
        assert_eq!(
            allow_redaction(&mut other, &remote, &ids[by], &ids[target], &ch)
                .await
                .is_ok(),
            allowed
        );
        let msg = signed(
            &home,
            &mut tx,
            &room,
            &ids[target],
            "msg",
            json!({"ch":ch,"body":"hello"}),
        )
        .await;
        append(&mut tx, &room, &msg, true, Some(i as i64 + 1))
            .await
            .unwrap();
        append(&mut other, &remote, &msg, false, Some(i as i64 + 100))
            .await
            .unwrap();
        let delete = signed(
            &home,
            &mut tx,
            &room,
            &ids[by],
            "redact",
            json!({"ch":ch,"target":msg.id}),
        )
        .await;
        append(&mut tx, &room, &delete, true, None).await.unwrap();
        append(&mut other, &remote, &delete, false, None)
            .await
            .unwrap();
        assert!(redaction(&mut other, &remote, &delete).await.is_err());
        let proof = if allowed {
            seal(&home, &mut tx, &room, &ids[by], at).await.unwrap();
            let wire = sqlx::query_scalar(
                "SELECT wire FROM fed_room_log WHERE room=$1 ORDER BY position DESC LIMIT 1",
            )
            .bind(&room.id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            Event::parse(wire).unwrap()
        } else {
            signed(&home, &mut tx, &room, &ids[by], SEAL, json!({})).await
        };
        let mut acl = replica(&mut tx, &room.id, None)
            .await
            .unwrap()
            .restore()
            .unwrap();
        assert_eq!(
            moderation::effective(&mut acl, &msg, &delete, &proof).is_ok(),
            allowed
        );
        // A local success already appended the seal. A second projection
        // must fail, including when the same signed proof is replayed.
        assert!(redaction(&mut tx, &room, &proof).await.is_err());
        let proof = replica(&mut other, &remote.id, None)
            .await
            .unwrap()
            .receive(proof, at)
            .unwrap();
        if by == "mod" && allowed {
            sqlx::query(
                "INSERT INTO member_timeouts(server,username,until,created_at)
                         VALUES('club','mod@home.example',$1,$2)",
            )
            .bind(db::now() + 300)
            .bind(db::now())
            .execute(&mut *other)
            .await
            .unwrap();
            assert!(redaction(&mut other, &remote, &proof).await.is_err());
            sqlx::query("DELETE FROM member_timeouts WHERE server='club'")
                .execute(&mut *other)
                .await
                .unwrap();
        }
        let result = redaction(&mut other, &remote, &proof).await;
        assert_eq!(result.is_ok(), allowed);
        if allowed {
            assert_eq!(result.unwrap().id, delete.id);
            append(&mut other, &remote, &proof, false, None)
                .await
                .unwrap();
            assert!(redaction(&mut other, &remote, &proof).await.is_err());
        }
    }
    sqlx::query("UPDATE roles SET requires_totp=1 WHERE server='club'")
        .execute(&mut *other)
        .await
        .unwrap();
    assert!(check(&mut other, &remote).await.is_err());
    sqlx::query("DELETE FROM roles WHERE server='club'")
        .execute(&mut *other)
        .await
        .unwrap();
    assert!(check(&mut other, &remote).await.is_err());
    check(&mut tx, &room).await.unwrap();
    // Unsigned deletion of an active member's role is not a departure.
    sqlx::query("DELETE FROM user_roles WHERE server='club' AND username='peer'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(check(&mut tx, &room).await.is_err());
    // Account teardown can precede delivery of a signed leave. Its retired
    // key is still available to authenticate the original historical events.
    sqlx::query("DELETE FROM members WHERE server='club' AND username='peer'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE fed_room_identities SET joined=0,secrets=NULL WHERE room=$1 AND ik=$2")
        .bind(&room.id)
        .bind(&ids["peer"])
        .execute(&mut *tx)
        .await
        .unwrap();
    check(&mut tx, &room).await.unwrap();
    assert!(keys(&home, &mut tx, &room, &ids["peer"]).await.is_err());
    sign(
        &home,
        &mut tx,
        &room,
        &ids["writer"],
        "msg",
        json!({"ch":ch,"body":"still here"}),
        None,
        at,
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO roles(server,name,color,position) VALUES('club','Tie','#aaaaaa',7)")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(Snapshot::hosted(&mut tx, &room).await.is_err());
    tx.rollback().await.unwrap();
    other.rollback().await.unwrap();
    done(home, hp).await;
    done(copy, cp).await;
}

#[tokio::test]
async fn channel_grant_needs_rank_and_only_a_verified_seal_projects_a_deletion() {
    let (home, hp) = instance("role_offer", "https://home.example").await;
    let (copy, cp) = instance("role_accept", "https://copy.example").await;
    let now = home.clock.unix();
    for name in ["owner", "mod", "reader"] {
        db::NewUser::plain(name).add(&home.db).await;
        add_member(&home.db, "club", name, i64::from(name == "owner"), 0, now).await;
    }
    let channel: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES('club','general',1) RETURNING id",
    )
    .fetch_one(&home.db)
    .await
    .unwrap();
    let category: i64 = sqlx::query_scalar(
        "INSERT INTO channel_categories(server,name,created_at) VALUES('club','Empty',1) RETURNING id",
    ).fetch_one(&home.db).await.unwrap();
    let synced: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server,name,category_id,perm_sync,position,created_at)
         VALUES('club','other',$1,1,1,1) RETURNING id",
    )
    .bind(category)
    .fetch_one(&home.db)
    .await
    .unwrap();
    let role: i64 = sqlx::query_scalar(
        "INSERT INTO roles(server,name,color,position,perms)
         VALUES('club','Mods','#abcdef',1,$1) RETURNING id",
    )
    .bind(value("ManageRoles") as i64)
    .fetch_one(&home.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO user_roles(server,username,role_id) VALUES('club','mod',$1)")
        .bind(role)
        .execute(&home.db)
        .await
        .unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO messages(channel_id,author,content,created_at,kind)
         VALUES($1,'reader','during sharing',$2,'user') RETURNING id",
    )
    .bind(channel)
    .bind(now)
    .fetch_one(&home.db)
    .await
    .unwrap();
    let sealer = secrets::Sealer::of(&home.db).await.unwrap();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    lock_owner(&mut tx, "club", "owner").await.unwrap();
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
    let mut tx = db::begin_write(&home.db).await.unwrap();
    lock_owner(&mut tx, "club", "owner").await.unwrap();
    sqlx::query("UPDATE roles SET perms=$1 WHERE id=$2")
        .bind(value("Kick") as i64)
        .bind(role)
        .execute(&mut *tx)
        .await
        .unwrap();
    // The hosted role supplies rank only for this action. Its channel
    // overwrite is the sole source of DeleteMessages on both holders.
    sqlx::query(
        "INSERT INTO channel_perms(channel_id,subject,allow,restrict_set) VALUES($1,$2,$3,1)",
    )
    .bind(channel)
    .bind(format!("r:{role}"))
    .bind(value("DeleteMessages") as i64)
    .execute(&mut *tx)
    .await
    .unwrap();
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
    let room: String = sqlx::query_scalar("SELECT room FROM fed_rooms WHERE server='club'")
        .fetch_one(&home.db)
        .await
        .unwrap();
    let peer = peers::origin("home.example").unwrap();
    let offer = delivery::offer(&home.db, &room).await.unwrap();
    Box::pin(sharing::accept(&copy, &peer, offer))
        .await
        .unwrap();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    sqlx::query("UPDATE fed_rooms SET state='live' WHERE room=$1")
        .bind(&room)
        .execute(&mut *tx)
        .await
        .unwrap();
    let source = lock(&mut tx, &room, "copy.example").await.unwrap();
    let (actor,reader,ch):(String,String,String)=sqlx::query_as(
        "SELECT a.ik,t.ik,k.ch FROM fed_room_identities a JOIN fed_room_identities t ON t.room=a.room
         JOIN fed_room_channels k ON k.room=a.room WHERE a.room=$1 AND k.channel=$2
          AND a.member='mod' AND t.member='reader'",
    ).bind(&room).bind(synced).fetch_one(&mut *tx).await.unwrap();
    // Synchronization to the signed empty category keeps ordinary
    // self deletion, without leaking a grant from the other channel.
    allow_redaction(&mut tx, &source, &reader, &reader, &ch)
        .await
        .unwrap();
    assert!(
        allow_redaction(&mut tx, &source, &actor, &reader, &ch)
            .await
            .is_err()
    );
    sqlx::query("INSERT INTO channel_perms(channel_id,subject,allow) VALUES($1,'u:mod',2)")
        .bind(synced)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        allow_redaction(&mut tx, &source, &reader, &reader, &ch)
            .await
            .is_err()
    );
    sqlx::query("DELETE FROM channel_perms WHERE channel_id=$1")
        .bind(synced)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO category_perms(category_id,server,subject,allow) VALUES($1,'club','u:mod',2)",
    )
    .bind(category)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(
        allow_redaction(&mut tx, &source, &reader, &reader, &ch)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    // The name was occupied on the copy. Resolve by room, never by the
    // sender's hosted key or integer ids.
    let local: String = sqlx::query_scalar("SELECT server FROM fed_rooms WHERE room=$1")
        .bind(&room)
        .fetch_one(&copy.db)
        .await
        .unwrap();
    assert_ne!(local, "club");
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    assert_eq!(
        access::plain_member_perms_in(&mut tx, &local, "mod@home.example")
            .await
            .unwrap(),
        value("Kick") as i64
    );
    tx.rollback().await.unwrap();

    let mut tx = db::begin_write(&home.db).await.unwrap();
    assert!(
        Box::pin(edit(&home, &mut tx, channel, id, "mod", "not mine", true))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    Box::pin(redact(&home, &mut tx, channel, id, "mod"))
        .await
        .unwrap();
    sqlx::query("DELETE FROM messages WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let wires: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT l.wire FROM fed_room_log l JOIN fed_rooms r ON l.room=r.room
         WHERE l.room=$1 AND l.position>r.checkpoint_end ORDER BY l.position",
    )
    .bind(&room)
    .fetch_all(&home.db)
    .await
    .unwrap();
    let settings = Settings::cached(&copy.db).await;
    let mut kinds = Vec::new();
    for wire in wires {
        let event = Event::parse(wire).unwrap();
        let kind = event.field("t").to_owned();
        Box::pin(project::receive(&copy, &peer, &room, event, &settings))
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM messages WHERE author='reader@home.example' AND content='during sharing'",
        ).fetch_one(&copy.db).await.unwrap();
        assert_eq!(count, i64::from(kind != SEAL));
        kinds.push(kind);
    }
    assert_eq!(kinds, ["msg", "redact", "seal"]);
    done(home, hp).await;
    done(copy, cp).await;
}
