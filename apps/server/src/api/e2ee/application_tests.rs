use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use rchat_e2ee::device::application::{Application, ApplicationKeys, Chat, ChatList, SignedChats};
use serde_json::json;

use super::applications::{Registration, Review};
use super::devices::Cert;
use super::tests::{Aek, Dev, each_db, refused, register, session, set_identity, user};
use crate::api::reauth::AuthedSession;
use crate::crypt::secrets::Sealer;
use crate::state::AppState;

#[tokio::test]
async fn only_an_approved_session_can_consume_a_single_device_review() {
    each_db("application_device_review",async |state:AppState|{
        let db=&state.db;
        let now=state.clock.unix();
        crate::api::test_util::site_sets(&state,json!({"e2ee":true,"application_encrypted_access":true})).await;
        for name in ["alice","bob"] {user(&state,name).await;}
        let mut owner=session(&state,"alice","ta",0);
        owner.user=crate::db::get_user(db,"alice").await.unwrap().unwrap();
        let uid=owner.user.uid;
        sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'alice',$2)").bind(crate::db::secret_key("ta")).bind(now).execute(db).await.unwrap();
        let identity=Aek::new(3);
        set_identity(&state,owner.clone(),&identity,json!({})).await.unwrap();
        let mut first=Dev::new("alice",1);
        let cert=identity.cert("alice",&first,1);
        register(&state,owner.clone(),first.body(now,Some(cert))).await.unwrap();
        let dm:i64=sqlx::query_scalar("INSERT INTO dms(user_a,user_b) VALUES('alice','bob') RETURNING id").fetch_one(db).await.unwrap();
        let binding=super::group_tests::binding();
        let space=hex::encode(binding.space_id);
        sqlx::query("INSERT INTO e2ee_spaces(id,dm_id,generation,state,created_by,created_at,updated_at) VALUES($1,$2,1,'on','alice',1,1)")
            .bind(&space).bind(dm).execute(db).await.unwrap();
        let gid=crate::e2ee::store::reserve_group(&mut db.acquire().await.unwrap(),&space,"dm",None,false,now).await.unwrap();
        sqlx::query("UPDATE e2ee_groups SET request_kind='create',request_device=$2,request_at=$3 WHERE id=$1")
            .bind(&gid).bind(&first.id).bind(now).execute(db).await.unwrap();
        sqlx::query("INSERT INTO applications(id,kind,name,scopes,subject_group,subject_key_v,created_at,updated_at) VALUES('board','oauth','Board',$1,'board',1,1,1)")
            .bind(json!(["openid","profile","encrypted.read","encrypted.send"]).to_string()).execute(db).await.unwrap();
        let grant:i64=sqlx::query_scalar("INSERT INTO grants(uid,app_id,kind,scopes,app_rev,created_at,updated_at) VALUES($1,'board','application','openid profile',1,$2,$2) RETURNING id")
            .bind(uid).bind(now).fetch_one(db).await.unwrap();
        let app=Application{id:"board".into(),name:"Board".into()};
        let mut device=Dev::new("alice",8);
        let keys:ApplicationKeys=serde_json::from_value(device.body(now,None)).unwrap();
        let review=Review{grant,keys:keys.clone(),application:app.clone(),sid:"only-this-family".into(),send:true};
        let sealer=Sealer::of(db).await.unwrap();
        review.save(&mut db.acquire().await.unwrap(),&sealer,uid,now).await.unwrap();
        let get=|who| super::applications::get(State(state.clone()),super::E2eeOn(()),AuthedSession(who),Path(grant));
        assert_eq!(refused(get(session(&state,"alice","other",0)).await).unwrap().0,StatusCode::NOT_FOUND);
        let (_,Json(pending))=get(owner.clone()).await.unwrap();
        assert_eq!(pending.keys,keys);
        assert_eq!(pending.review_until,Some(now+86400));
        let chat=Chat{group_id:gid.clone(),channels:vec![]};
        let sign=|seq,groups| {
            let list=ChatList{seq,at:now as u64,groups};
            let sig=identity.sign(&list.bytes("alice",&keys.device_id).unwrap());
            SignedChats{list,sig}
        };
        let cert=Cert{v:Some(2),app:Some(app.clone()),identity_seq:1,issued_at:now,sig:identity.sign(&keys.certificate_bytes("alice",&app,now as u64,1).unwrap())};
        let register=|chats| super::applications::register(State(state.clone()),super::E2eeOn(()),AuthedSession(owner.clone()),Json(Registration{grant,keys:keys.clone(),cert:cert.clone(),chat_list:chats}));
        let chats=sign(1,vec![chat.clone()]);
        let mut bad=chats.clone();
        bad.list.seq=2;
        assert_eq!(refused(register(bad).await).unwrap().0,StatusCode::BAD_REQUEST);
        assert_eq!(refused(register(chats.clone()).await).unwrap().0,StatusCode::NOT_FOUND);
        let ds=crate::e2ee::ds_keys(db).await.unwrap().signer.public();
        let made=first.mls.create_group(super::group_tests::gid_bytes(&gid),&binding,&ds).unwrap();
        let mut creator=super::group_tests::device(&first,"alice");
        creator.state="active".to_owned();
        super::group_tests::put(&state,creator,&gid,&made).await.unwrap();
        for (key,kind,sid) in [
            ("issued","access","only-this-family"),
            ("rotation","refresh","only-this-family"),
            ("prior","refresh","other-family"),
        ] {
            sqlx::query("INSERT INTO grant_tokens(key,grant_id,kind,sid,scopes,created_at,expires_at) VALUES($1,$2,$3,$4,'openid profile',$5,$6)")
                .bind(key).bind(grant).bind(kind).bind(sid).bind(now).bind(now+3600).execute(db).await.unwrap();
        }
        sqlx::query("DELETE FROM grant_tokens WHERE key='rotation'")
            .execute(db)
            .await
            .unwrap();
        assert!(register(chats.clone()).await.is_err());
        sqlx::query("INSERT INTO grant_tokens(key,grant_id,kind,sid,scopes,created_at,expires_at) VALUES('rotation',$1,'refresh','only-this-family','openid profile',$2,$3)")
            .bind(grant)
            .bind(now)
            .bind(now + 3600)
            .execute(db)
            .await
            .unwrap();
        let Json(out)=register(chats.clone()).await.unwrap();
        let permitted=||async {
            sqlx::query_scalar::<_,String>("SELECT key FROM grant_tokens WHERE grant_id=$1 AND scopes LIKE '%encrypted.read%' ORDER BY key")
                .bind(grant).fetch_all(db).await.unwrap()
        };
        assert_eq!(permitted().await,["rotation"]);
        check_withdrawal(&state,&space,&gid,&keys.device_id).await;
        assert_eq!(out.device.chat_list,Some(chats.clone()));
        assert_eq!(out.device.cert.as_ref().unwrap().app.as_ref(),Some(&app));
        assert!(register(chats.clone()).await.is_err());
        let read=|| async {
            sqlx::query_as::<_,(Option<String>,String)>("SELECT e2ee_device_id,scopes FROM grants WHERE id=$1").bind(grant).fetch_one(db).await.unwrap()
        };
        assert_eq!(read().await,(Some(keys.device_id.clone()),"openid profile encrypted.read encrypted.send".to_owned()));
        let put=|list|super::applications::update(State(state.clone()),super::E2eeOn(()),AuthedSession(owner.clone()),Path(grant),Json(list));
        assert_eq!(refused(put(chats).await).unwrap().0,StatusCode::CONFLICT);
        let _=put(sign(2,vec![chat])).await.unwrap();
        let Json(removed)=put(sign(3,vec![])).await.unwrap();
        assert_eq!(removed.device.state,"revoked");
        assert_eq!(read().await,(None,"openid profile".to_owned()));
        assert!(permitted().await.is_empty());
    }).await;
}

async fn check_withdrawal(state: &AppState, space: &str, kept: &str, device: &str) {
    use crate::e2ee::{application::remove_unlisted, store::reserve_group};
    let now = state.clock.unix();
    let mut tx = crate::db::begin_write(&state.db).await.unwrap();
    let removed = reserve_group(&mut tx, space, "dm", None, false, now)
        .await
        .unwrap();
    let invited = reserve_group(&mut tx, space, "dm", None, false, now)
        .await
        .unwrap();
    for gid in [kept, &removed] {
        sqlx::query("INSERT INTO e2ee_welcomes(device_id,group_id,epoch,data,created_at) VALUES($1,$2,1,$3,$4)")
            .bind(device).bind(gid).bind(vec![1_u8]).bind(now).execute(&mut *tx).await.unwrap();
    }
    sqlx::query("INSERT INTO e2ee_leaves(group_id,leaf,device_id,username,kind,added_epoch) VALUES($1,0,$2,'alice','device',1)")
        .bind(&removed).bind(device).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO e2ee_pending(group_id,device_id,op,urgent,reason,due_at,created_at) VALUES($1,$2,'remove',0,'idle',$3,$4),($5,$2,'add',1,'roster',$4,$4)")
        .bind(&removed).bind(device).bind(now+3600).bind(now).bind(&invited).execute(&mut *tx).await.unwrap();
    remove_unlisted(&mut tx, device, now).await.unwrap();
    let pending: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT group_id,op,urgent,due_at FROM e2ee_pending WHERE device_id=$1 AND group_id<>$2",
    )
    .bind(device)
    .bind(kept)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(pending, [(removed, "remove".to_owned(), 1, now)]);
    let welcomes: Vec<String> =
        sqlx::query_scalar("SELECT group_id FROM e2ee_welcomes WHERE device_id=$1")
            .bind(device)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(welcomes, [kept]);
    tx.rollback().await.unwrap();
}
