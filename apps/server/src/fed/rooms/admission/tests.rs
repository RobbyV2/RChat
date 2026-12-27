use super::*;

#[test]
fn admission_routes_only_home_grants_and_real_acl_changes() {
    let room = Room {
        id: "room".into(),
        server: "club".into(),
        original: "club".into(),
        owner: "owner".into(),
        peer: "home.example".into(),
        home: "home.example".into(),
    };
    for (layer, kind, host, expected) in [
        ("a", "add", "home.example", true),
        ("a", "add", "another.example", false),
        ("a", "join", "home.example", true),
        ("a", "join", "another.example", false),
        ("a", "leave", "", true),
        ("c", "kick", "", false),
        ("a", "assign", "", false),
    ] {
        let event = Event {
            id: String::new(),
            wire: Vec::new(),
            record: None,
            value: json!({"ev":{"t":kind,"L":layer},"c":{"host":host}}),
        };
        assert_eq!(handles(&room, &event), expected);
    }
}

#[test]
fn a_purge_must_never_be_downgraded_to_an_ordinary_ban() {
    let options = api::bans::options(None, None, Some(1), 1234).unwrap();
    assert!(Removal::local(Change::Ban(&options)).is_err());
}

use crate::{
    api::{
        servers,
        test_util::{add_member, done, site_sets},
    },
    fed::tests::introduce,
    instance::Instance,
    ws::Hub,
};
use std::path::PathBuf;

async fn node(tag: &str, origin: &str) -> (AppState, PathBuf) {
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    site_sets(
        &state,
        json!({"fed":true,"fed_servers_hold":"any","fed_servers_in":"any","fed_servers_out":"any"}),
    )
    .await;
    (state, path)
}

async fn share(home: &AppState, copy: &AppState) -> String {
    introduce(home, copy).await;
    introduce(copy, home).await;
    for name in ["owner", "helper", "reader"] {
        db::NewUser::plain(name).add(&home.db).await;
    }
    db::NewUser::plain("reader").add(&copy.db).await;
    let now = home.clock.unix();
    sqlx::query("INSERT INTO servers(name,display_name,creator,created_at,join_messages,leave_messages,roles_order_confirmed)
        VALUES('club','Club','owner',$1,0,0,1)")
        .bind(now).execute(&home.db).await.unwrap();
    sqlx::query("INSERT INTO channels(server,name,created_at) VALUES('club','general',$1)")
        .bind(now)
        .execute(&home.db)
        .await
        .unwrap();
    add_member(&home.db, "club", "owner", 1, 0, now).await;
    add_member(&home.db, "club", "helper", 0, 0, now).await;
    let role: i64 = sqlx::query_scalar(
        "INSERT INTO roles(server,name,color,position,perms)
        VALUES('club','Moderators','#123456',1,$1) RETURNING id",
    )
    .bind(access::perms::Perm::Kick as i64)
    .fetch_one(&home.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO user_roles(server,username,role_id) VALUES('club','helper',$1)")
        .bind(role)
        .execute(&home.db)
        .await
        .unwrap();
    let sealer = secrets::Sealer::of(&home.db).await.unwrap();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    lock_owner(&mut tx, "club", "owner").await.unwrap();
    Box::pin(sharing::start(
        home,
        &mut tx,
        &sealer,
        "club",
        "owner",
        "copy.example",
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let id: String = sqlx::query_scalar("SELECT room FROM fed_rooms WHERE server='club'")
        .fetch_one(&home.db)
        .await
        .unwrap();
    let offer = delivery::offer(&home.db, &id).await.unwrap();
    Box::pin(sharing::accept(
        copy,
        &peers::origin("home.example").unwrap(),
        offer,
    ))
    .await
    .unwrap();
    sqlx::query("UPDATE fed_rooms SET state='live' WHERE room=$1")
        .bind(&id)
        .execute(&home.db)
        .await
        .unwrap();
    id
}

async fn pending(state: &AppState, id: &str) -> Vec<Vec<u8>> {
    let sent: i64 = sqlx::query_scalar("SELECT sent FROM fed_rooms WHERE room=$1")
        .bind(id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    delivery::batch(&state.db, id, sent)
        .await
        .unwrap()
        .request
        .events
}

async fn replay(copy: &AppState, id: &str, wires: Vec<Vec<u8>>) {
    let origin = peers::origin("home.example").unwrap();
    let settings = Settings::cached(&copy.db).await;
    for wire in wires {
        Box::pin(project::receive(
            copy,
            &origin,
            id,
            Event::parse(wire).unwrap(),
            &settings,
        ))
        .await
        .unwrap();
    }
}

async fn user(state: &AppState, name: &str) -> Authed {
    Authed(db::get_user(&state.db, name).await.unwrap().unwrap())
}

async fn enter(state: &AppState, name: &str) -> Result<String, ApiError> {
    let _ = Box::pin(servers::join_server(
        State(state.clone()),
        user(state, name).await,
        Path("club".into()),
        None,
    ))
    .await?;
    Ok(sqlx::query_scalar(
        "SELECT ik FROM fed_room_identities WHERE member=$1
        AND joined=1 AND secrets IS NOT NULL",
    )
    .bind(name)
    .fetch_one(&state.db)
    .await?)
}

async fn count(state: &AppState) -> i64 {
    let (count, rows): (i64, i64) = sqlx::query_as(
        "SELECT member_count,(SELECT COUNT(*) FROM members WHERE server='club')
        FROM servers WHERE name='club'",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(count, rows);
    count
}

#[tokio::test]
async fn signed_admission_moderation_and_reentry_across_holders() {
    let (home, hp) = node("admit_home", "https://home.example").await;
    let (copy, cp) = node("admit_copy", "https://copy.example").await;
    let id = Box::pin(share(&home, &copy)).await;
    let key = Box::pin(enter(&home, "reader")).await.unwrap();
    let mut wires = pending(&home, &id).await;
    assert_eq!(wires.len(), 2);
    let join = wires.pop().unwrap();
    replay(&copy, &id, wires).await;
    assert_eq!(count(&copy).await, 2);
    // A valid device signature and invitation do not suffice when the
    // accompanying account credential was changed in transit.
    let mut tampered = Event::parse(join.clone()).unwrap().value;
    tampered["badge"] = json!("other");
    let bad =
        Event::parse(rchat_p2p_proto::canonical::canonical_bytes(&tampered).unwrap()).unwrap();
    let settings = Settings::cached(&copy.db).await;
    assert!(
        Box::pin(project::receive(
            &copy,
            &peers::origin("home.example").unwrap(),
            &id,
            bad,
            &settings
        ))
        .await
        .is_err()
    );
    assert_eq!(count(&copy).await, 2);
    replay(&copy, &id, vec![join.clone(), join]).await;
    assert_eq!(count(&copy).await, 3);
    assert!(
        sqlx::query("SELECT 1 FROM members WHERE server='club' AND username='reader@home.example'")
            .fetch_optional(&copy.db)
            .await
            .unwrap()
            .is_some()
    );
    let club = || Path("club".to_string());
    let app = || State(home.clone());
    let _ = Box::pin(servers::kick_member(
        app(),
        user(&home, "helper").await,
        club(),
        Json(serde_json::from_value(json!({"username":"reader"})).unwrap()),
    ))
    .await
    .unwrap();
    replay(&copy, &id, pending(&home, &id).await).await;
    assert_eq!(count(&copy).await, 2);
    let fresh = Box::pin(enter(&home, "reader")).await.unwrap();
    assert_ne!(key, fresh);
    assert!(
        sqlx::query(
            "SELECT 1 FROM fed_room_identities WHERE ik=$1 AND joined=0 AND secrets IS NULL"
        )
        .bind(&key)
        .fetch_optional(&home.db)
        .await
        .unwrap()
        .is_some()
    );
    let mut ban = api::bans::BanReq::forever("reader");
    ban.reason = Some("Testing shared moderation".into());
    ban.duration_secs = Some(3600);
    let _ = Box::pin(servers::ban_member(
        app(),
        user(&home, "owner").await,
        club(),
        Json(ban),
    ))
    .await
    .unwrap();
    assert!(Box::pin(enter(&home, "reader")).await.is_err());
    // Removing only the hosted row cannot turn the still-effective
    // signed ban into permission to generate a replacement identity.
    let mut tx = db::begin_write(&home.db).await.unwrap();
    let room = active(&mut tx, "club").await.unwrap().unwrap();
    sqlx::query("DELETE FROM server_bans WHERE server='club' AND username='reader'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(retire(&mut tx, &room, "reader").await.is_err());
    tx.rollback().await.unwrap();
    replay(&copy, &id, pending(&home, &id).await).await;
    let (by, end): (String, i64) = sqlx::query_as(
        "SELECT banned_by,expires_at FROM server_bans WHERE server='club' AND
        username='reader@home.example' AND reason='Testing shared moderation'",
    )
    .fetch_one(&copy.db)
    .await
    .unwrap();
    assert_eq!(by, "owner@home.example");
    let _ = Box::pin(servers::unban_member(
        app(),
        user(&home, "owner").await,
        Path(("club".into(), "reader".into())),
    ))
    .await
    .unwrap();
    // The holder was offline until after its own expiry sweep. A late
    // signed unban still has to advance the log before a fresh invitation.
    let copy = copy.with_clock(crate::clock::Clock::fixed(end + 1));
    assert_eq!(
        api::bans::sweep_expired(&copy.db, end + 1).await.unwrap(),
        1
    );
    let third = Box::pin(enter(&home, "reader")).await.unwrap();
    assert_ne!(third, fresh);
    let _ = Box::pin(servers::leave_server(
        app(),
        user(&home, "helper").await,
        club(),
    ))
    .await
    .unwrap();
    replay(&copy, &id, pending(&home, &id).await).await;
    for state in [&home, &copy] {
        assert_eq!(count(state).await, 2);
        let grants: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_roles WHERE server='club'")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(grants, 0);
        let mut tx = db::begin_write(&state.db).await.unwrap();
        let room = active(&mut tx, "club").await.unwrap().unwrap();
        roles::check(&mut tx, &room).await.unwrap();
        assert!(Seat::key(&mut tx, &room, &third).await.unwrap().joined);
        tx.rollback().await.unwrap();
    }
    done(home, hp).await;
    done(copy, cp).await;
}

#[tokio::test]
async fn managed_memberships_replicate_and_a_copy_cannot_create_a_local_seat() {
    let (home, hp) = node("managed_home", "https://home.example").await;
    let (copy, cp) = node("managed_copy", "https://copy.example").await;
    let room = Box::pin(share(&home, &copy)).await;
    let now = home.clock.unix();
    let mut tx = db::begin_write(&home.db).await.unwrap();
    let joined =
        api::auth::join_managed(&mut tx, &home.limits, &["club".to_owned()], "reader", now)
            .await
            .unwrap();
    assert!(joined.is_empty());
    tx.commit().await.unwrap();
    assert_eq!(count(&home).await, 2);
    Box::pin(api::access_profiles::run_due(&home))
        .await
        .unwrap();
    let events = pending(&home, &room).await;
    assert_eq!(events.len(), 2);
    replay(&copy, &room, events).await;
    assert_eq!(count(&home).await, 3);
    assert_eq!(count(&copy).await, 3);

    // A profile on the partner cannot sign an invitation from the home.
    // Its separate local join in the same job must still succeed.
    let uid = user(&copy, "reader").await.0.uid;
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    sqlx::query(
        "INSERT INTO user_policy(uid,key,value,set_at) VALUES($1,'servers_auto_join',$2,$3)",
    )
    .bind(uid)
    .bind(json!(["club", "rchat"]).to_string())
    .bind(now)
    .execute(&mut *tx)
    .await
    .unwrap();
    api::access_profiles::enqueue(&mut tx, None, Some(uid), true, "scim", now)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    Box::pin(api::access_profiles::run_due(&copy))
        .await
        .unwrap();
    let local: Vec<String> =
        sqlx::query_scalar("SELECT server FROM members WHERE username='reader'")
            .fetch_all(&copy.db)
            .await
            .unwrap();
    assert_eq!(local, ["rchat"]);
    assert_eq!(count(&copy).await, 3);

    let uid = user(&home, "reader").await.0.uid;
    let mut tx = db::begin_write(&home.db).await.unwrap();
    sqlx::query("INSERT INTO profile_values(profile_id,key,value) SELECT id,'servers_scope',$1 FROM profiles WHERE is_default=1")
        .bind(json!("listed").to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    api::access_profiles::enqueue(&mut tx, None, Some(uid), false, "scim", now)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    Box::pin(api::access_profiles::run_due(&home))
        .await
        .unwrap();
    replay(&copy, &room, pending(&home, &room).await).await;
    for state in [&home, &copy] {
        assert_eq!(count(state).await, 2);
    }
    done(home, hp).await;
    done(copy, cp).await;
}

#[tokio::test]
async fn directory_membership_grants_and_withdrawals_reach_the_other_holder() {
    use crate::sso::{Sso, config::GroupGrant, groups::reconcile};

    let (mut home, hp) = node("groups_home", "https://home.example").await;
    let (copy, cp) = node("groups_copy", "https://copy.example").await;
    let mut config = home.sso.config.clone();
    config.group_map.0.insert(
        "readers".into(),
        vec![GroupGrant {
            server: "club".into(),
            role: None,
        }],
    );
    home.sso = std::sync::Arc::new(Sso::new(config).unwrap());
    let room = Box::pin(share(&home, &copy)).await;
    sqlx::query(
        "INSERT INTO sso_user_groups(username,source,grp) VALUES('reader','one','readers')",
    )
    .execute(&home.db)
    .await
    .unwrap();
    let grant = Box::pin(reconcile(&home, "reader")).await.unwrap();
    assert_eq!(grant.joined, ["club"]);
    replay(&copy, &room, pending(&home, &room).await).await;
    assert_eq!(count(&copy).await, 3);
    sqlx::query("DELETE FROM sso_user_groups WHERE username='reader'")
        .execute(&home.db)
        .await
        .unwrap();
    let withdrawal = Box::pin(reconcile(&home, "reader")).await.unwrap();
    assert_eq!(withdrawal.left, ["club"]);
    replay(&copy, &room, pending(&home, &room).await).await;
    assert_eq!(count(&copy).await, 2);
    done(home, hp).await;
    done(copy, cp).await;
}

#[tokio::test]
async fn mismatched_projection_and_missing_actor_cannot_commit() {
    let (home, hp) = node("admission_lock_home", "https://home.example").await;
    let (copy, cp) = node("admission_lock_copy", "https://copy.example").await;
    let id = Box::pin(share(&home, &copy)).await;
    let mut tx = db::begin_write(&home.db).await.unwrap();
    for actor in [None, Some("helper")] {
        assert!(
            Box::pin(change(&home, &mut tx, "club", actor, "owner", Change::Kick))
                .await
                .is_err()
        );
    }
    let removal = Box::pin(change(
        &home,
        &mut tx,
        "club",
        Some("owner"),
        "helper",
        Change::Kick,
    ))
    .await
    .unwrap();
    // Fail the hosted half on purpose. No event, role or key may change.
    assert!(removal.finish(&mut tx).await.is_err());
    tx.rollback().await.unwrap();
    assert!(pending(&home, &id).await.is_empty());
    let mut tx = db::begin_write(&home.db).await.unwrap();
    sqlx::query("DELETE FROM user_roles WHERE server='club'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        Box::pin(change(
            &home,
            &mut tx,
            "club",
            Some("owner"),
            "helper",
            Change::Kick
        ))
        .await
        .is_err()
    );
    tx.rollback().await.unwrap();
    assert_eq!(count(&home).await, 2);
    done(home, hp).await;
    done(copy, cp).await;
}

mod relay;
