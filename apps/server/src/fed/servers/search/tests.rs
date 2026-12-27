use super::super::tests::{call, invoke, request, server, settings};
use super::*;
use crate::api::test_util::{done, temp_state};
use crate::instance::Instance;
use rchat_fed::pb::CallRequest;
use serde_json::{Value, json};

#[test]
fn remote_search_rebuilds_the_query_with_only_the_verified_place() {
    for raw in [
        "",
        "q=+",
        "q=bad%00text",
        "q=x&q=y",
        "q=x&channel_id=2",
        "q=x&%73erver=elsewhere",
        "q=x&servers=public",
        "q=x&cursor=00&cursor=12",
        "q=x&cursor=0%26from%3Dme",
        "q=x&offset=20",
    ] {
        assert!(RemoteSearchQuery::parse(raw).is_err(), "{raw}");
    }
    assert!(RemoteSearchQuery::parse(&format!("q={}", "x".repeat(QUERY))).is_err());
    let text = RemoteSearchQuery::parse("q=two+words%26channel_id%3D2&cursor=3432").unwrap();
    let raw = text.encode(Some(("club@home & work", 8)));
    let fields = url::form_urlencoded::parse(raw.as_bytes())
        .into_owned()
        .collect::<Vec<_>>();
    assert_eq!(
        fields,
        [
            ("q".to_owned(), "two words&channel_id=2".to_owned()),
            ("cursor".to_owned(), "3432".to_owned()),
            ("server".to_owned(), "club@home & work".to_owned()),
            ("channel_id".to_owned(), "8".to_owned()),
        ]
    );
}

async fn post(db: &Db, channel: i64, root: Option<i64>, at: i64) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO messages(channel_id,thread_root_id,author,content,created_at)
         VALUES($1,$2,'owner','needle',$3) RETURNING id",
    )
    .bind(channel)
    .bind(root)
    .bind(at)
    .fetch_one(db)
    .await
    .unwrap()
}

#[tokio::test]
async fn remote_search_signed_relay_checks_membership_history_and_every_page() {
    let (home, home_path) = temp_state("search_member").await;
    let (holder, holder_path) = temp_state("search_holder").await;
    let home = home.with_instance(Instance::ephemeral_at("https://member.example:8443"));
    let holder = holder.with_instance(Instance::ephemeral_at("https://holder.example"));
    let db = &holder.db;
    let id = server(&holder).await;
    let other: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES('club@home','other',0) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    settings(&holder, "any").await;
    let signer = crate::fed::tests::introduce(&home, &holder).await;
    let wire = request("alice").encode_to_vec();
    let joined = invoke(&signer, &holder, JOIN, &wire).await;
    let join: JoinResponse = pb::decode_ranged(&joined, BODY).unwrap();
    assert_eq!(join.outcome(), JoinOutcome::Joined);
    let name = "alice@member.example:8443";
    sqlx::query("UPDATE members SET joined_at=500 WHERE username=$1 AND server='club@home'")
        .bind(name)
        .execute(db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO channel_perms(channel_id,subject,can_view,can_send,can_read_history)
                 VALUES($1,$2,1,1,0)",
    )
    .bind(id)
    .bind(format!("u:{name}"))
    .execute(db)
    .await
    .unwrap();
    let old = post(db, id, None, 100).await;
    post(db, id, Some(old), 600).await;
    let mut visible = Vec::new();
    for at in 600..625 {
        visible.push(post(db, id, None, at).await);
    }
    let root = visible[0];
    visible.push(post(db, id, Some(root), 700).await);
    visible.reverse();
    post(db, other, None, 800).await;
    let mut req = CallRequest {
        username: "alice".into(),
        operation: "search_messages".into(),
        path: [("id".to_owned(), id.to_string())].into(),
        query: "q=needle".to_owned(),
        ..Default::default()
    };
    let first = call(&signer, &holder, &req).await;
    assert_eq!(
        first.status,
        200,
        "{}",
        String::from_utf8_lossy(&first.body)
    );
    validate_reply("club@home", id, &first.body).unwrap();
    assert!(validate_reply("another", id, &first.body).is_err());
    assert!(validate_reply("club@home", other, &first.body).is_err());
    let page: Value = serde_json::from_slice(&first.body).unwrap();
    let mut invalid = page.clone();
    invalid["items"][0]["message"]["dm_id"] = json!(1);
    assert!(validate_reply("club@home", id, &serde_json::to_vec(&invalid).unwrap()).is_err());
    let ids = |p: &Value| {
        p["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["message"]["id"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&page), visible[..25]);
    let cursor = page["next"].as_str().unwrap();
    req.query = format!("q=needle&cursor={cursor}");
    let second = call(&signer, &holder, &req).await;
    assert_eq!(second.status, 200);
    assert_eq!(
        ids(&serde_json::from_slice(&second.body).unwrap()),
        visible[25..]
    );
    let mut extra = req.clone();
    extra.query.push_str(&format!("&channel_id={other}"));
    assert_eq!(call(&signer, &holder, &extra).await.status, 400);
    sqlx::query(
        "INSERT INTO channel_features(channel_id,server,feature,enabled)
         VALUES($1,'club@home','message_search',0)",
    )
    .bind(id)
    .execute(db)
    .await
    .unwrap();
    assert_eq!(call(&signer, &holder, &req).await.status, 403);
    sqlx::query("UPDATE channel_perms SET can_view=0 WHERE channel_id=$1")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(call(&signer, &holder, &req).await.status, 404);
    req.path.insert("id".into(), other.to_string());
    settings(&holder, "none").await;
    assert_eq!(call(&signer, &holder, &req).await.status, 404);
    done(home, home_path).await;
    done(holder, holder_path).await;
}
