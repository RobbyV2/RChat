use super::*;
use crate::api::{
    servers,
    test_util::{add_member, each_db, mem_user},
};

fn blocked<T>(result: Result<T, ApiError>) {
    let error = result.err().expect("shared permissions changed");
    assert_eq!(error.status(), StatusCode::CONFLICT, "{error:?}");
    assert!(error.error().contains("permission change"));
}

async fn offered(db: &Db) {
    sqlx::query(
        "INSERT INTO servers(name,display_name,creator,created_at,roles_order_confirmed)
        VALUES('club','Club','owner',1,1),('plain','Plain','owner',1,1)",
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fed_rooms(room,server,home,original,host,owner_ik,state,checkpoint,created_at)
        VALUES('r','club','home.example','club','first.example','owner-key','offered',$1,1)",
    )
    .bind(Vec::<u8>::new())
    .execute(db)
    .await
    .unwrap();
}

#[tokio::test]
async fn permission_freeze_follows_all_holders_and_outlives_a_stopped_copy() {
    for (state, temp) in each_db("room_role_links").await {
        offered(&state.db).await;
        let mut tx = db::begin_write(&state.db).await.unwrap();
        db::lock_server(&mut tx, "club").await.unwrap();
        require_mutable(&mut tx, "plain").await.unwrap();
        blocked(require_mutable(&mut tx, "club").await);
        sqlx::query(
            "INSERT INTO fed_room_peers(room,host,state,invitation,sent,created_at)
                     VALUES('r','second.example','joining',$1,0,1)",
        )
        .bind(Vec::<u8>::new())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query("UPDATE fed_rooms SET state='stopped' WHERE room='r'")
            .execute(&mut *tx)
            .await
            .unwrap();
        blocked(require_mutable(&mut tx, "club").await);
        sqlx::query("UPDATE fed_room_peers SET state='live' WHERE room='r'")
            .execute(&mut *tx)
            .await
            .unwrap();
        blocked(require_mutable(&mut tx, "club").await);
        sqlx::query("UPDATE fed_room_peers SET state='stopped' WHERE room='r'")
            .execute(&mut *tx)
            .await
            .unwrap();
        require_mutable(&mut tx, "club").await.unwrap();
        sqlx::query("UPDATE fed_rooms SET host=home WHERE room='r'")
            .execute(&mut *tx)
            .await
            .unwrap();
        blocked(require_mutable(&mut tx, "club").await);
        tx.rollback().await.unwrap();
        temp.done(state).await;
    }
}

#[tokio::test]
async fn hosted_privileges_without_the_owner_signing_identity_cannot_change_shared_grants() {
    for (state, temp) in each_db("room_role_routes").await {
        offered(&state.db).await;
        for name in ["owner", "mod", "reader"] {
            db::NewUser::plain(name).add(&state.db).await;
            add_member(&state.db, "club", name, i64::from(name == "owner"), 0, 1).await;
        }
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO roles(server,name,color,position,perms)
            VALUES('club','Mods','#abcdef',1,$1) RETURNING id",
        )
        .bind(access::perms::held::DELETE as i64)
        .fetch_one(&state.db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO user_roles(server,username,role_id) VALUES('club','mod',$1)")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        let channel: i64 = sqlx::query_scalar(
            "INSERT INTO channels(server,name,created_at) VALUES('club','general',1) RETURNING id",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        let message: i64 = sqlx::query_scalar(
            "INSERT INTO messages(channel_id,author,content,created_at,kind)
             VALUES($1,'reader','protected',$2,'user') RETURNING id",
        )
        .bind(channel)
        .bind(state.clock.unix())
        .fetch_one(&state.db)
        .await
        .unwrap();
        for request in [
            json!({"scope":format!("c{channel}"),"ids":[message]}),
            json!({"scope":format!("c{channel}"),"all":true}),
        ] {
            let result = Box::pin(api::bulk_delete::bulk_delete(
                State(state.clone()),
                Authed(mem_user("mod", false)),
                Json(serde_json::from_value(request).unwrap()),
            ))
            .await;
            assert_eq!(
                result.err().expect("bulk deletion allowed").status(),
                StatusCode::CONFLICT
            );
        }
        assert!(
            sqlx::query("SELECT 1 FROM messages WHERE id=$1")
                .bind(message)
                .fetch_optional(&state.db)
                .await
                .unwrap()
                .is_some()
        );
        // The hosted account is real. This offered room has no custody
        // record and therefore cannot sign for its nominal owner.
        let account = db::get_user(&state.db, "owner").await.unwrap().unwrap();
        let owner = || Authed(account.clone());
        let reader = || Json(serde_json::from_value(json!({"username":"reader"})).unwrap());
        let app = || State(state.clone());
        let name = || Path("club".to_owned());
        let role = || Path(("club".to_owned(), id));
        blocked(
            Box::pin(servers::create_role(
                app(),
                owner(),
                name(),
                Json(
                    serde_json::from_value(json!({"name":"Another","color":"#ffaa00","perms":0}))
                        .unwrap(),
                ),
            ))
            .await,
        );
        blocked(
            Box::pin(servers::update_role(
                app(),
                owner(),
                role(),
                Json(serde_json::from_value(json!({"perms":0})).unwrap()),
            ))
            .await,
        );
        blocked(Box::pin(servers::delete_role(app(), owner(), role())).await);
        blocked(Box::pin(servers::assign_role(app(), owner(), role(), reader())).await);
        blocked(
            Box::pin(servers::reorder_roles(
                app(),
                owner(),
                name(),
                Json(serde_json::from_value(json!({"order":[id],"version":0})).unwrap()),
            ))
            .await,
        );
        blocked(
            Box::pin(servers::unassign_role(
                app(),
                owner(),
                Path(("club".to_owned(), id, "mod".to_owned())),
            ))
            .await,
        );
        blocked(Box::pin(servers::grant_admin(app(), owner(), name(), reader())).await);
        blocked(Box::pin(servers::transfer_admin(app(), owner(), name(), reader())).await);
        let target = || Path(("club".to_owned(), "reader".to_owned()));
        blocked(
            Box::pin(api::timeouts::set_timeout(
                app(),
                owner(),
                target(),
                Json(serde_json::from_value(json!({"seconds":60})).unwrap()),
            ))
            .await,
        );
        blocked(Box::pin(api::timeouts::remove_timeout(app(), owner(), target())).await);
        assert!(
            sqlx::query("SELECT 1 FROM member_timeouts WHERE server='club'")
                .fetch_optional(&state.db)
                .await
                .unwrap()
                .is_none()
        );
        db::NewUser::plain("outside").add(&state.db).await;
        let staff = mem_user("owner", true);
        blocked(
            Box::pin(servers::add_for(
                &state,
                staff.staff().unwrap(),
                "club",
                "outside",
                &[id],
            ))
            .await,
        );
        assert!(
            sqlx::query("SELECT gate FROM members WHERE server='club' AND username='outside'")
                .fetch_optional(&state.db)
                .await
                .unwrap()
                .is_none()
        );
        blocked(
            Box::pin(servers::set_everyone_perms(
                app(),
                owner(),
                name(),
                Json(serde_json::from_value(json!({"perms":0})).unwrap()),
            ))
            .await,
        );
        let mut tx = db::begin_write(&state.db).await.unwrap();
        db::lock_server(&mut tx, "club").await.unwrap();
        assert_eq!(
            servers::grant_role(&mut tx, "club", "reader", id, None)
                .await
                .unwrap(),
            0
        );
        blocked(servers::revoke_role(&mut tx, "club", "mod", id, None).await);
        let grants: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT r.name,ur.username,r.perms FROM roles r JOIN user_roles ur ON ur.role_id=r.id
             WHERE r.server='club'",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            grants,
            vec![(
                "Mods".into(),
                "mod".into(),
                access::perms::held::DELETE as i64
            )]
        );
        tx.rollback().await.unwrap();
        sqlx::query("UPDATE fed_rooms SET state='stopped' WHERE room='r'")
            .execute(&state.db)
            .await
            .unwrap();
        let _ = Box::pin(servers::assign_role(app(), owner(), role(), reader()))
            .await
            .unwrap();
        temp.done(state).await;
    }
}
