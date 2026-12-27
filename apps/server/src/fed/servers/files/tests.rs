use super::*;

#[test]
fn relay_handles_and_replies_are_bounded() {
    let mut part = UploadRequest {
        upload: 42i64.to_be_bytes().to_vec(),
        size: 5,
        last: true,
        data: b"hello".to_vec(),
        ..Default::default()
    };
    assert_eq!(upload::destination(&part).unwrap(), 42);
    part.offset = 1;
    assert!(upload::destination(&part).is_err());
    part.upload.extend_from_slice(&[1; 16]);
    assert_eq!(upload::destination(&part).unwrap(), 42);
    part.last = false;
    assert!(upload::destination(&part).is_err());
    let mut reply = MediaResponse {
        size: 6,
        data: b"abc".to_vec(),
        ..Default::default()
    };
    assert!(cache::validate(&reply, 0, 3).is_ok());
    assert!(cache::validate(&reply, 0, 0).is_err());
    assert!(cache::validate(&reply, 3, 3).is_err());
    reply.eof = true;
    assert!(cache::validate(&reply, 3, 3).is_ok());
    assert!(cache::validate(&reply, 4, 3).is_err());
    reply.data.clear();
    reply.eof = false;
    assert!(cache::validate(&reply, 0, 3).is_err());
    assert!(cache::validate(&reply, 0, 0).is_ok());
}

#[tokio::test]
async fn signed_upload_binds_sender_and_channel_and_rechecks_every_download() {
    use super::super::tests::{call, invoke, request, server, settings, signed};
    use crate::{
        api::test_util::{done, temp_state},
        instance::Instance,
    };
    use pb::CallRequest;
    use serde_json::json;
    use tower::ServiceExt;

    let (a, ap) = temp_state("fed_file_origin").await;
    let (h, hp) = temp_state("fed_file_holder").await;
    let a = a.with_instance(Instance::ephemeral_at("https://member.example"));
    let h = h.with_instance(Instance::ephemeral_at("https://holder.example"));
    let channel = server(&h).await;
    settings(&h, "any").await;
    let signer = crate::fed::tests::introduce(&a, &h).await;
    for name in ["alice", "bob"] {
        let joined = invoke(&signer, &h, JOIN, &request(name).encode_to_vec()).await;
        let answer: JoinResponse = pb::decode_ranged(&joined, BODY).unwrap();
        assert_eq!(answer.outcome(), JoinOutcome::Joined);
    }
    let bytes = vec![b'x'; 32772];
    let mut part = UploadRequest {
        username: "alice".into(),
        server: "club@home".into(),
        upload: channel.to_be_bytes().to_vec(),
        name: "hello.txt".into(),
        mime: "text/plain".into(),
        size: bytes.len() as u64,
        data: bytes[..32768].to_vec(),
        ..Default::default()
    };
    let reply = invoke(&signer, &h, UPLOAD, &part.encode_to_vec()).await;
    let staged: UploadResponse = pb::decode_ranged(&reply, BODY).unwrap();
    assert_eq!(staged.media, None);
    part.upload = staged.upload;
    part.offset = 32768;
    part.last = true;
    part.data = bytes[32768..].to_vec();
    part.username = "bob".into();
    let denied = crate::fed::routes(h.clone())
        .oneshot(signed(&signer, &h, UPLOAD, &part.encode_to_vec()))
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    part.username = "alice".into();
    let reply = invoke(&signer, &h, UPLOAD, &part.encode_to_vec()).await;
    let uploaded: UploadResponse = pb::decode_ranged(&reply, BODY).unwrap();
    assert!(uploaded.media.is_some());
    let file = String::from_utf8(uploaded.upload).unwrap();
    let mut post = CallRequest {
        username: "bob".into(),
        operation: "send_channel_message".into(),
        body: serde_json::to_vec(&json!({"content":"hello","media_id":file})).unwrap(),
        path: [("id".to_string(), channel.to_string())].into(),
        once: vec![21; 16],
        ..Default::default()
    };
    assert_eq!(call(&signer, &h, &post).await.status, 404);
    let other: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES('club@home','other',0) RETURNING id",
    )
    .fetch_one(&h.db)
    .await
    .unwrap();
    post.username = "alice".into();
    post.path.insert("id".into(), other.to_string());
    post.once = vec![22; 16];
    assert_eq!(call(&signer, &h, &post).await.status, 404);
    post.path.insert("id".into(), channel.to_string());
    post.once = vec![23; 16];
    let sent = call(&signer, &h, &post).await;
    assert_eq!(sent.status, 200, "{}", String::from_utf8_lossy(&sent.body));
    let message: i64 = sqlx::query_scalar("SELECT id FROM messages WHERE media_id=$1")
        .bind(&file)
        .fetch_one(&h.db)
        .await
        .unwrap();
    let mut read = MediaRequest {
        username: "bob".into(),
        media: message,
        offset: 0,
        max: 4,
    };
    let reply = invoke(&signer, &h, MEDIA, &read.encode_to_vec()).await;
    let first: MediaResponse = pb::decode_ranged(&reply, BODY).unwrap();
    assert_eq!(first.data, &bytes[..4]);
    assert_eq!(first.sha256, Sha256::digest(&bytes).to_vec());
    assert!(!first.eof);
    read.offset = 32768;
    let reply = invoke(&signer, &h, MEDIA, &read.encode_to_vec()).await;
    let last: MediaResponse = pb::decode_ranged(&reply, BODY).unwrap();
    assert_eq!(last.data, &bytes[32768..]);
    assert!(last.eof);
    read.max = 0;
    read.offset = 0;
    let reply = invoke(&signer, &h, MEDIA, &read.encode_to_vec()).await;
    let grant: MediaResponse = pb::decode_ranged(&reply, BODY).unwrap();
    assert!(grant.data.is_empty());
    assert_eq!(grant.sha256, first.sha256);
    sqlx::query("UPDATE channels SET restrict_view=1 WHERE id=$1")
        .bind(channel)
        .execute(&h.db)
        .await
        .unwrap();
    let denied = crate::fed::routes(h.clone())
        .oneshot(signed(&signer, &h, MEDIA, &read.encode_to_vec()))
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    done(a, ap).await;
    done(h, hp).await;
}

#[tokio::test]
async fn cache_lru_and_revocation_remove_only_the_affected_grants() {
    use crate::api::test_util::{done, temp_state};
    let (state, path) = temp_state("fed_files_lru").await;
    db::NewUser::plain("alice").add(&state.db).await;
    let now = state.clock.unix();
    sqlx::query(
        "INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at)
        VALUES('alice','holder.test','chat','active',$1,$1)",
    )
    .bind(now)
    .execute(&state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO fed_joined_channels(username,host,server,channel)
        VALUES('alice','holder.test','chat',7)",
    )
    .execute(&state.db)
    .await
    .unwrap();
    for index in 1i64..=3 {
        sqlx::query(
            "INSERT INTO fed_seen_messages(username,host,channel,message,seen_at)
            VALUES('alice','holder.test',7,$1,$2)",
        )
        .bind(index)
        .bind(now)
        .execute(&state.db)
        .await
        .unwrap();
        let data = vec![index as u8; 1024];
        let hash = Sha256::digest(&data).to_vec();
        sqlx::query("INSERT INTO fed_files(sha256,size,data,used_at) VALUES($1,1024,$2,$3)")
            .bind(&hash)
            .bind(data)
            .bind(now - 3 + index)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO fed_file_access(username,host,message,sha256,checked_at)
            VALUES('alice','holder.test',$1,$2,$3)",
        )
        .bind(index)
        .bind(hash)
        .bind(now)
        .execute(&state.db)
        .await
        .unwrap();
    }
    cache::trim(&mut state.db.acquire().await.unwrap(), 2048, &[])
        .await
        .unwrap();
    let live: Vec<i64> = sqlx::query_scalar("SELECT message FROM fed_file_access ORDER BY message")
        .fetch_all(&state.db)
        .await
        .unwrap();
    assert_eq!(live, [2, 3]);
    sqlx::query("DELETE FROM fed_seen_messages WHERE message=2")
        .execute(&state.db)
        .await
        .unwrap();
    let live: Vec<i64> = sqlx::query_scalar("SELECT message FROM fed_file_access ORDER BY message")
        .fetch_all(&state.db)
        .await
        .unwrap();
    assert_eq!(live, [3]);
    sweep(&state.db, now + GRANT).await.unwrap();
    let live: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM fed_file_access")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(live, 0);
    cache::trim(&mut state.db.acquire().await.unwrap(), 0, &[])
        .await
        .unwrap();
    let files: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM fed_files")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(files, 0);
    done(state, path).await;
}
