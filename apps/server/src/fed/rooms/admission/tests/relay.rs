//! Exercise both orders of relay and room delivery with real custody proofs.
use super::*;
use crate::fed::servers::management;

async fn enrolled(tag: &str) -> (AppState, PathBuf, AppState, PathBuf, String) {
    let (home, hp) = node(&format!("{tag}_home"), "https://home.example").await;
    let (copy, cp) = node(&format!("{tag}_copy"), "https://copy.example").await;
    let id = Box::pin(share(&home, &copy)).await;
    let h = peers::origin("home.example").unwrap();
    let c = peers::origin("copy.example").unwrap();
    sqlx::query("INSERT INTO server_fed(server,members_in,updated_at) VALUES('club','any',1)")
        .execute(&home.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO fed_people(name,host,username,display_name,profile_at,first_seen,last_seen)
        VALUES('reader@copy.example','copy.example','reader','Reader',1,1,1)",
    )
    .execute(&home.db)
    .await
    .unwrap();
    add_member(
        &home.db,
        "club",
        "reader@copy.example",
        0,
        0,
        home.clock.unix(),
    )
    .await;
    sqlx::query(
        "INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at,generation)
        VALUES('reader','home.example','club','active',1,1,42)",
    )
    .execute(&copy.db)
    .await
    .unwrap();
    let original = "11111111111111111111111111111111";
    sqlx::query(
        "INSERT INTO fed_holder_tags(server,name,tag) VALUES('club','reader@copy.example',$1)",
    )
    .bind(original)
    .execute(&home.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fed_joined_tags(username,host,server,generation,tag)
        VALUES('reader','home.example','club',42,$1)",
    )
    .bind(original)
    .execute(&copy.db)
    .await
    .unwrap();
    sharing::pending_member(&copy, &id, &h).await.unwrap();
    let proposal = delivery::proposal(&copy, &id, &h).await.unwrap().unwrap();
    assert!(
        Box::pin(protocol::custody(&home, &c, proposal))
            .await
            .unwrap()
            .found
    );
    replay(&copy, &id, pending(&home, &id).await).await;
    let mut joins = pending(&copy, &id).await;
    assert_eq!(joins.len(), 1);
    let join = Event::parse(joins.pop().unwrap()).unwrap();
    assert_eq!(join.field("t"), "join");
    let settings = Settings::cached(&home.db).await;
    Box::pin(project::receive(&home, &c, &id, join, &settings))
        .await
        .unwrap();
    (home, hp, copy, cp, id)
}

#[tokio::test]
async fn relay_leave_waits_for_the_same_signed_admission() {
    let (home, hp, copy, cp, id) = Box::pin(enrolled("relay_leave")).await;
    // Losing a confirmed tag locally cannot turn this into a legacy
    // untagged seat. The signed invitation still commits to that tag.
    let mut tx = db::begin_write(&home.db).await.unwrap();
    sqlx::query("DELETE FROM fed_room_custody WHERE room=$1")
        .bind(&id)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        Box::pin(change(
            &home,
            &mut tx,
            "club",
            Some("owner"),
            "reader@copy.example",
            Change::Kick
        ))
        .await
        .is_err()
    );
    tx.rollback().await.unwrap();
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    Box::pin(leave_copy(&copy, &mut tx, "home.example", "club", "reader"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(count(&copy).await, 2);
    // An early ServersService.Leave must remain retryable and cannot
    // close the old seat by name or release its tag for immediate reuse.
    let mut tx = db::begin_write(&home.db).await.unwrap();
    let target = "reader@copy.example";
    let early = Box::pin(change(
        &home,
        &mut tx,
        "club",
        Some(target),
        target,
        Change::Leave,
    ))
    .await;
    assert_eq!(early.err().unwrap().status(), StatusCode::CONFLICT);
    tx.rollback().await.unwrap();
    assert_eq!(count(&home).await, 3);
    let c = peers::origin("copy.example").unwrap();
    let settings = Settings::cached(&home.db).await;
    let wire = pending(&copy, &id).await.pop().unwrap();
    let leave = || Event::parse(wire.clone()).unwrap();
    assert_eq!(leave().field("t"), "leave");
    let swap = |tag: &'static str| {
        sqlx::query("UPDATE fed_holder_tags SET tag=$1 WHERE server='club'").bind(tag)
    };
    swap("22222222222222222222222222222222")
        .execute(&home.db)
        .await
        .unwrap();
    assert!(
        Box::pin(project::receive(&home, &c, &id, leave(), &settings))
            .await
            .is_err()
    );
    assert_eq!(count(&home).await, 3);
    swap("11111111111111111111111111111111")
        .execute(&home.db)
        .await
        .unwrap();
    for _ in 0..2 {
        Box::pin(project::receive(&home, &c, &id, leave(), &settings))
            .await
            .unwrap();
    }
    assert_eq!(count(&home).await, 2);
    done(home, hp).await;
    done(copy, cp).await;
}

#[tokio::test]
async fn host_moderation_after_a_notice_preserves_the_original_tag() {
    let (home, hp, copy, cp, id) = Box::pin(enrolled("admission_host_ban")).await;
    let path = || Path(("club".into(), "copy.example".into()));
    let body =
        || Json(serde_json::from_value(json!({"list":"ban","reason":"host policy"})).unwrap());
    let Json(saved) = Box::pin(management::put_server_federation_host(
        State(home.clone()),
        user(&home, "owner").await,
        path(),
        body(),
    ))
    .await
    .unwrap();
    assert_eq!(saved.banned, 1);
    // The tag-bound Notice can strip custody at the door before either
    // the register or the per-member ban has been pushed.
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    sqlx::query("UPDATE fed_joined SET state='banned' WHERE username='reader'")
        .execute(&mut *tx)
        .await
        .unwrap();
    detach(&mut tx, "home.example", "club", "reader")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    replay(&copy, &id, pending(&home, &id).await).await;
    for state in [&home, &copy] {
        assert_eq!(count(state).await, 2);
        assert!(
            sqlx::query(
                "SELECT 1 FROM server_fed_bans WHERE server='club' AND host='copy.example'"
            )
            .fetch_optional(&state.db)
            .await
            .unwrap()
            .is_some()
        );
    }
    let _ = Box::pin(management::delete_server_federation_host(
        State(home.clone()),
        user(&home, "owner").await,
        path(),
        body(),
    ))
    .await
    .unwrap();
    replay(&copy, &id, pending(&home, &id).await).await;
    for state in [&home, &copy] {
        assert!(
            sqlx::query(
                "SELECT 1 FROM server_fed_hosts WHERE server='club' AND list='ban'
            UNION ALL SELECT 1 FROM server_bans WHERE server='club'"
            )
            .fetch_optional(&state.db)
            .await
            .unwrap()
            .is_none()
        );
        assert_eq!(count(state).await, 2);
    }
    done(home, hp).await;
    done(copy, cp).await;
}
