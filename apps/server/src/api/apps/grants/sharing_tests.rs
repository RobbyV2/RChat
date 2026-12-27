use super::tests::{actor, app, database, grant};
use super::*;
use sqlx::Connection;

fn invitation() -> NewAppShareLink {
    NewAppShareLink {
        scope: "one".into(),
        privilege: "view".into(),
        expires: None,
        max_uses: None,
    }
}

fn delegate(name: &str) -> NewAppGrant {
    NewAppGrant {
        can_regrant: true,
        ..grant(name)
    }
}

// Match the handler's transaction boundary, including the deliberate commit
// when the maker's authority has been lost and the invitation is retired.
async fn claim(
    db: &mut AnyConnection,
    app: &App,
    member: &Actor,
    uid: i64,
    code: &str,
) -> Result<AppGrant, ApiError> {
    let mut tx = db.begin().await?;
    match links::claim(&mut tx, app, member, uid, code).await {
        Ok(result) => {
            tx.commit().await?;
            result.ok_or_else(not_found)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

#[tokio::test]
async fn delegation_is_opt_in_and_bounded_by_the_exact_record_right() {
    let mut db = database().await;
    let app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    let plain = store::issue(&mut db, &app, &alice, 1, grant("bob"))
        .await
        .unwrap();
    assert!(!plain.can_regrant);
    for req in [grant("tom"), delegate("tom")] {
        assert!(store::issue(&mut db, &app, &bob, 2, req).await.is_err());
    }
    assert!(
        links::create(&mut db, &app, &bob, 2, invitation())
            .await
            .is_err()
    );
    revoke::grant(&mut db, &app, &alice, 1, plain.id, false)
        .await
        .unwrap();
    let expires = alice.now + 1000;
    let root = store::issue(
        &mut db,
        &app,
        &alice,
        1,
        NewAppGrant {
            expires: Some(expires),
            ..delegate("bob")
        },
    )
    .await
    .unwrap();
    assert!(root.can_regrant);
    for bad in [
        NewAppGrant {
            privilege: "edit".into(),
            ..grant("tom")
        },
        NewAppGrant {
            scope: "other".into(),
            ..grant("tom")
        },
        NewAppGrant {
            expires: Some(expires + 1),
            ..grant("tom")
        },
    ] {
        assert!(store::issue(&mut db, &app, &bob, 2, bad).await.is_err());
    }
    let child = store::issue(&mut db, &app, &bob, 2, delegate("tom"))
        .await
        .unwrap();
    assert_eq!(child.depth, 2);
    assert_eq!(child.expires, Some(expires));
    assert!(child.can_regrant);
    let mut tom = actor("tom");
    tom.now = expires;
    assert!(
        store::issue(&mut db, &app, &tom, 3, grant("kim"))
            .await
            .is_err()
    );
}

#[test]
fn last_level_never_passes_on_another_grant() {
    let mut source = authority::Authority {
        uid: 1,
        source: Some(8),
        depth: MAX_DEPTH - 1,
        expires: Some(200),
    };
    assert_eq!(source.expiry(100, None, false).unwrap(), Some(200));
    assert!(source.expiry(100, None, true).is_err());
    source.depth = MAX_DEPTH;
    assert!(source.expiry(100, None, false).is_err());
}

#[tokio::test]
async fn link_code_is_one_time_output_and_only_successful_claims_spend_uses() {
    let mut db = database().await;
    let mut app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    for max_uses in [0, -1, MAX_GRANTS + 1] {
        assert!(
            links::create(
                &mut db,
                &app,
                &alice,
                1,
                NewAppShareLink {
                    max_uses: Some(max_uses),
                    ..invitation()
                }
            )
            .await
            .is_err()
        );
    }
    let issued = links::create(
        &mut db,
        &app,
        &alice,
        1,
        NewAppShareLink {
            max_uses: Some(2),
            ..invitation()
        },
    )
    .await
    .unwrap();
    let code = &issued.code;
    let digest: String = sqlx::query_scalar("SELECT digest FROM app_share_links WHERE id=$1")
        .bind(issued.link.id)
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert!(digest != *code);
    assert!(digest == hex::encode(rchat_crypto::hash::sha256(code.as_bytes())));
    let list = links::list(&mut db, &app, &alice, 1, "one", 0)
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    let projection = serde_json::to_string(&list).unwrap();
    assert!(!projection.contains(code.as_str()) && !projection.contains(&digest));
    app.id = 2;
    assert!(claim(&mut db, &app, &bob, 2, code).await.is_err());
    app.id = 1;
    assert!(claim(&mut db, &app, &actor("sam"), 4, code).await.is_err());
    assert!(claim(&mut db, &app, &bob, 3, code).await.is_err());
    assert!(claim(&mut db, &app, &alice, 1, code).await.is_err());
    let granted = claim(&mut db, &app, &bob, 2, code).await.unwrap();
    assert_eq!(granted.who, "u:bob");
    assert!(!granted.can_regrant);
    assert!(claim(&mut db, &app, &bob, 2, code).await.is_err());
    assert!(
        links::list(&mut db, &app, &bob, 2, "one", 0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        links::end(&mut db, &app, &bob, 2, issued.link.id)
            .await
            .is_err()
    );
    assert_eq!(
        links::list(&mut db, &app, &alice, 1, "one", 0)
            .await
            .unwrap()[0]
            .uses,
        1
    );
    claim(&mut db, &app, &actor("tom"), 3, code).await.unwrap();
    assert!(claim(&mut db, &app, &actor("kim"), 5, code).await.is_err());
    assert!(
        links::list(&mut db, &app, &alice, 1, "one", 0)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn hidden_claim_and_lost_maker_visibility_do_not_disclose_a_record() {
    let mut db = database().await;
    let app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    // Edit by itself doesn't satisfy the record's read rule.
    let edit = links::create(
        &mut db,
        &app,
        &alice,
        1,
        NewAppShareLink {
            privilege: "edit".into(),
            ..invitation()
        },
    )
    .await
    .unwrap();
    let err = claim(&mut db, &app, &bob, 2, &edit.code).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::NOT_FOUND);
    assert!(
        !held(&mut db, &app, &bob, 2)
            .await
            .unwrap()
            .allows(Some("one"), "edit")
    );
    assert_eq!(
        links::list(&mut db, &app, &alice, 1, "one", 0)
            .await
            .unwrap()[0]
            .uses,
        0
    );
    let link = links::create(&mut db, &app, &alice, 1, invitation())
        .await
        .unwrap();
    sqlx::query("UPDATE app_records SET author='tom' WHERE id='one'")
        .execute(&mut db)
        .await
        .unwrap();
    assert!(claim(&mut db, &app, &bob, 2, &link.code).await.is_err());
    sqlx::query("UPDATE app_records SET author='alice' WHERE id='one'")
        .execute(&mut db)
        .await
        .unwrap();
    assert!(claim(&mut db, &app, &bob, 2, &link.code).await.is_err());
}

#[tokio::test]
async fn cascading_follows_the_exact_grant_not_an_account_or_a_renewal() {
    for cascade in [false, true] {
        let mut db = database().await;
        let app = app();
        let alice = actor("alice");
        let bob = actor("bob");
        let tom = actor("tom");
        let root = store::issue(&mut db, &app, &alice, 1, delegate("bob"))
            .await
            .unwrap();
        store::issue(&mut db, &app, &alice, 1, grant("lou"))
            .await
            .unwrap();
        store::issue(&mut db, &app, &bob, 2, delegate("tom"))
            .await
            .unwrap();
        let old = links::create(&mut db, &app, &bob, 2, invitation())
            .await
            .unwrap();
        let child = links::create(&mut db, &app, &tom, 3, invitation())
            .await
            .unwrap();
        let claim_grant = claim(&mut db, &app, &actor("kim"), 5, &child.code)
            .await
            .unwrap();
        assert_eq!(claim_grant.depth, 3);
        assert!(!claim_grant.can_regrant);
        revoke::grant(&mut db, &app, &alice, 1, root.id, cascade)
            .await
            .unwrap();
        assert!(
            !held(&mut db, &app, &bob, 2)
                .await
                .unwrap()
                .allows(Some("one"), "view")
        );
        assert_eq!(
            held(&mut db, &app, &tom, 3)
                .await
                .unwrap()
                .allows(Some("one"), "view"),
            !cascade
        );
        assert_eq!(
            held(&mut db, &app, &actor("kim"), 5)
                .await
                .unwrap()
                .allows(Some("one"), "view"),
            !cascade
        );
        assert!(
            held(&mut db, &app, &actor("lou"), 6)
                .await
                .unwrap()
                .allows(Some("one"), "view")
        );
        let next = store::issue(&mut db, &app, &alice, 1, delegate("bob"))
            .await
            .unwrap();
        assert_ne!(root.id, next.id);
        let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_share_links WHERE id=$1")
            .bind(old.link.id)
            .fetch_one(&mut db)
            .await
            .unwrap();
        assert_eq!(stored, 0);
        revoke::grant(&mut db, &app, &alice, 1, next.id, true)
            .await
            .unwrap();
        assert_eq!(
            held(&mut db, &app, &tom, 3)
                .await
                .unwrap()
                .allows(Some("one"), "view"),
            !cascade
        );
    }
}

#[tokio::test]
async fn a_manager_removal_cannot_be_undone_by_a_peer_or_a_junior_link() {
    let mut db = database().await;
    let app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    let tom = actor("tom");
    let kim = actor("kim");
    let b = store::issue(&mut db, &app, &alice, 1, delegate("bob"))
        .await
        .unwrap();
    let t = store::issue(&mut db, &app, &alice, 1, delegate("tom"))
        .await
        .unwrap();
    assert!(
        revoke::grant(&mut db, &app, &bob, 2, t.id, true)
            .await
            .is_err()
    );
    assert!(
        revoke::grant(&mut db, &app, &tom, 3, b.id, true)
            .await
            .is_err()
    );
    let junior = links::create(&mut db, &app, &bob, 2, invitation())
        .await
        .unwrap();
    let removed = claim(&mut db, &app, &kim, 5, &junior.code).await.unwrap();
    revoke::grant(&mut db, &app, &alice, 1, removed.id, false)
        .await
        .unwrap();
    assert!(claim(&mut db, &app, &kim, 5, &junior.code).await.is_err());
    assert!(
        store::issue(&mut db, &app, &tom, 3, grant("kim"))
            .await
            .is_err()
    );
    let senior = links::create(&mut db, &app, &alice, 1, invitation())
        .await
        .unwrap();
    claim(&mut db, &app, &kim, 5, &senior.code).await.unwrap();
    links::end(&mut db, &app, &alice, 1, senior.link.id)
        .await
        .unwrap();
    assert!(
        held(&mut db, &app, &kim, 5)
            .await
            .unwrap()
            .allows(Some("one"), "view")
    );
    assert!(
        claim(&mut db, &app, &actor("lou"), 6, &senior.code)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_lost_membership_or_permission_cannot_resurrect_a_code() {
    let mut db = database().await;
    let app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    for (loss, restore) in [
        (
            "UPDATE members SET is_admin=0 WHERE username='alice'",
            "UPDATE members SET is_admin=1 WHERE username='alice'",
        ),
        (
            "UPDATE members SET gate=1 WHERE username='alice'",
            "UPDATE members SET gate=0 WHERE username='alice'",
        ),
        (
            "UPDATE users SET suspended_at=1 WHERE uid=1",
            "UPDATE users SET suspended_at=NULL WHERE uid=1",
        ),
        (
            "INSERT INTO server_bans VALUES ('club','alice',NULL)",
            "DELETE FROM server_bans",
        ),
        (
            "INSERT INTO member_timeouts VALUES ('club','alice',1800000001)",
            "DELETE FROM member_timeouts",
        ),
        (
            "DELETE FROM members WHERE username='alice'",
            "INSERT INTO members(server,username,is_admin) VALUES('club','alice',1)",
        ),
    ] {
        let link = links::create(&mut db, &app, &alice, 1, invitation())
            .await
            .unwrap();
        sqlx::query(loss).execute(&mut db).await.unwrap();
        sqlx::query(restore).execute(&mut db).await.unwrap();
        assert!(claim(&mut db, &app, &bob, 2, &link.code).await.is_err());
    }
    let link = links::create(&mut db, &app, &alice, 1, invitation())
        .await
        .unwrap();
    sqlx::query("UPDATE users SET password_hash='changed' WHERE uid=1")
        .execute(&mut db)
        .await
        .unwrap();
    claim(&mut db, &app, &bob, 2, &link.code).await.unwrap();
}

#[tokio::test]
async fn expiring_authority_and_account_replacement_end_links() {
    let mut db = database().await;
    let app = app();
    let mut alice = actor("alice");
    let bob = actor("bob");
    let mut tom = actor("tom");
    let expires = alice.now + 2000;
    store::issue(
        &mut db,
        &app,
        &alice,
        1,
        NewAppGrant {
            expires: Some(expires),
            ..delegate("bob")
        },
    )
    .await
    .unwrap();
    assert!(
        links::create(
            &mut db,
            &app,
            &bob,
            2,
            NewAppShareLink {
                expires: Some(expires + 1),
                ..invitation()
            }
        )
        .await
        .is_err()
    );
    let link = links::create(&mut db, &app, &bob, 2, invitation())
        .await
        .unwrap();
    assert_eq!(link.link.expires, Some(expires));
    tom.now = expires;
    alice.now = expires;
    store::issue(&mut db, &app, &alice, 1, delegate("bob"))
        .await
        .unwrap();
    assert!(claim(&mut db, &app, &tom, 3, &link.code).await.is_err());
    let renewed = links::create(&mut db, &app, &bob, 2, invitation())
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE uid=2")
        .execute(&mut db)
        .await
        .unwrap();
    crate::db::NewUser::plain("bob")
        .hash("replacement")
        .add(&mut db)
        .await;
    assert!(claim(&mut db, &app, &tom, 3, &renewed.code).await.is_err());
}

#[tokio::test]
async fn manager_role_requires_a_durable_second_factor_and_a_current_assignment() {
    let mut db = database().await;
    let app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    sqlx::query("UPDATE members SET is_admin=0 WHERE username='alice'")
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO roles(id,server,perms,requires_totp) VALUES(17,'club',$1,1)")
        .bind(crate::api::access::perms::Perm::ManageApps as i64)
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_roles VALUES('club','alice',17)")
        .execute(&mut db)
        .await
        .unwrap();
    // The request's old manager flag cannot supply factor evidence to a link.
    assert!(
        links::create(&mut db, &app, &alice, 1, invitation())
            .await
            .is_err()
    );
    sqlx::query("UPDATE users SET totp_at=1 WHERE uid=1")
        .execute(&mut db)
        .await
        .unwrap();
    let old = links::create(&mut db, &app, &alice, 1, invitation())
        .await
        .unwrap();
    sqlx::query("DELETE FROM user_roles WHERE role_id=17")
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_roles VALUES('club','alice',17)")
        .execute(&mut db)
        .await
        .unwrap();
    assert!(claim(&mut db, &app, &bob, 2, &old.code).await.is_err());
    let next = links::create(&mut db, &app, &alice, 1, invitation())
        .await
        .unwrap();
    sqlx::query("UPDATE users SET totp_at=NULL WHERE uid=1")
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET totp_at=2 WHERE uid=1")
        .execute(&mut db)
        .await
        .unwrap();
    assert!(claim(&mut db, &app, &bob, 2, &next.code).await.is_err());
}

#[tokio::test]
async fn link_expiry_maximum_and_disabled_places_are_enforced() {
    let mut db = database().await;
    let mut app = app();
    let alice = actor("alice");
    let mut bob = actor("bob");
    let end = alice.now + 1000;
    let link = links::create(
        &mut db,
        &app,
        &alice,
        1,
        NewAppShareLink {
            expires: Some(end),
            ..invitation()
        },
    )
    .await
    .unwrap();
    app.dm = Some(7);
    assert!(
        links::create(&mut db, &app, &alice, 1, invitation())
            .await
            .is_err()
    );
    assert!(claim(&mut db, &app, &bob, 2, &link.code).await.is_err());
    app.dm = None;
    bob.now = end;
    assert!(claim(&mut db, &app, &bob, 2, &link.code).await.is_err());
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<$1)
         INSERT INTO app_share_links(app,scope,privilege,server,maker_uid,maker_name,digest,created_at)
         SELECT 1,'one','view','club',1,'alice','test-only-'||i,1 FROM n")
        .bind(MAX_LINKS).execute(&mut db).await.unwrap();
    let refusal = links::create(&mut db, &app, &alice, 1, invitation())
        .await
        .err()
        .unwrap();
    assert_eq!(refusal.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let page = links::list(&mut db, &app, &alice, 1, "one", 0)
        .await
        .unwrap();
    assert_eq!(page.len(), 50);
    links::end(&mut db, &app, &alice, 1, page[0].id)
        .await
        .unwrap();
    links::create(&mut db, &app, &alice, 1, invitation())
        .await
        .unwrap();
}
