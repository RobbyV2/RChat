use super::*;
use crate::{
    api::{
        messages::{SendReq, SendTo, send_to},
        test_util::{done, temp_state},
    },
    instance::Instance,
};

const HOST: &str = "club.example:9443";
const SERVER: &str = "garden";
const TAG: &str = "0123456789abcdef0123456789abcdef";

fn event(id: i64, mention: bool, tag: &str) -> NoticeRequest {
    NoticeRequest {
        username: "alice".into(),
        server: SERVER.into(),
        kind: NoticeKind::Ping as i32,
        detail: Detail {
            channel: 8,
            message: id,
            tag: tag.into(),
            mention,
            thread: None,
        }
        .encode_to_vec(),
    }
}

#[tokio::test]
async fn reads_are_authorized_monotonic_and_do_not_cross_hosts_or_rejoins() {
    let (state, path) = temp_state("fed_activity_marks").await;
    let db = &state.db;
    db::NewUser::plain("alice").add(db).await;
    let user = db::get_user(db, "alice").await.unwrap().unwrap();
    for host in [HOST, "other.example"] {
        sqlx::query("INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at,generation) VALUES('alice',$1,$2,'active',1,1,77)")
            .bind(host).bind(SERVER).execute(db).await.unwrap();
        sqlx::query(
            "INSERT INTO fed_joined_channels(username,host,server,channel) VALUES('alice',$1,$2,8)",
        )
        .bind(host)
        .bind(SERVER)
        .execute(db)
        .await
        .unwrap();
        notices::remember(
            &mut db.acquire().await.unwrap(),
            "alice",
            host,
            SERVER,
            77,
            Some(TAG),
        )
        .await
        .unwrap();
    }
    let peer = Peer(peers::origin(HOST).unwrap());
    for n in [
        event(10, false, TAG),
        event(11, true, TAG),
        event(11, true, TAG),
        event(12, true, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
    ] {
        notice(&state, &peer, n).await.unwrap();
    }
    let get = || list(db, &user, HOST, SERVER);
    let row = get().await.unwrap().remove(0);
    assert_eq!(
        (row.channel, row.read, row.head, row.unread, row.mentions),
        (8, 0, 11, 2, 1)
    );
    assert!(
        list(db, &user, "other.example", SERVER)
            .await
            .unwrap()
            .is_empty()
    );
    let read = |through| {
        remote_read(
            State(state.clone()),
            Authed(user.clone()),
            Path((HOST.into(), 8)),
            Json(RemoteRead {
                through,
                thread: None,
            }),
        )
    };
    assert_eq!(
        read(99).await.err().unwrap().status(),
        StatusCode::NOT_FOUND
    );
    for id in [10, 11] {
        sqlx::query("INSERT INTO fed_seen_messages(username,host,channel,message,seen_at) VALUES('alice',$1,8,$2,2)")
            .bind(HOST).bind(id).execute(db).await.unwrap();
        let Json(_) = read(id).await.unwrap();
        let row = get().await.unwrap().remove(0);
        assert_eq!(
            (row.read, row.head, row.unread, row.mentions),
            (id, 11, 11 - id, 11 - id)
        );
    }
    let Json(_) = read(10).await.unwrap();
    notice(&state, &peer, event(10, true, TAG)).await.unwrap();
    let row = get().await.unwrap().remove(0);
    assert_eq!((row.read, row.unread), (11, 0));
    // Read positions are scoped to the actual holder response, including
    // the root. A channel read cannot silently mark unrelated replies.
    let thread = |id, root| {
        let mut n = event(id, true, TAG);
        let mut d = detail(&n).unwrap();
        d.thread = Some(root);
        n.detail = d.encode_to_vec();
        n
    };
    for (id, root) in [(14, Some(10)), (15, Some(11)), (16, None)] {
        sqlx::query("INSERT INTO fed_seen_messages(username,host,channel,message,seen_at,thread_root_id) VALUES('alice',$1,8,$2,2,$3)")
            .bind(HOST).bind(id).bind(root).execute(db).await.unwrap();
        if let Some(root) = root {
            notice(&state, &peer, thread(id, root)).await.unwrap();
        }
    }
    let Json(_) = read(16).await.unwrap();
    let row = get().await.unwrap().remove(0);
    assert_eq!(
        (row.read, row.head, row.unread, row.mentions),
        (16, 16, 2, 2)
    );
    assert_eq!(
        row.threads.iter().map(|t| t.root).collect::<Vec<_>>(),
        [11, 10]
    );
    let mark = |root| {
        remote_read(
            State(state.clone()),
            Authed(user.clone()),
            Path((HOST.into(), 8)),
            Json(RemoteRead {
                through: 14,
                thread: Some(root),
            }),
        )
    };
    assert!(read(14).await.is_err());
    assert!(mark(11).await.is_err());
    let Json(_) = mark(10).await.unwrap();
    notice(&state, &peer, thread(14, 10)).await.unwrap();
    let row = get().await.unwrap().remove(0);
    assert_eq!(
        (
            row.unread,
            row.mentions,
            row.threads.len(),
            row.threads[0].root
        ),
        (1, 1, 1, 11)
    );
    sqlx::query("UPDATE fed_joined SET generation=88 WHERE host=$1")
        .bind(HOST)
        .execute(db)
        .await
        .unwrap();
    notices::remember(
        &mut db.acquire().await.unwrap(),
        "alice",
        HOST,
        SERVER,
        88,
        Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
    )
    .await
    .unwrap();
    notice(&state, &peer, event(12, true, TAG)).await.unwrap();
    assert!(get().await.unwrap().is_empty());
    done(state, path).await;
}

#[tokio::test]
async fn jobs_send_only_ids_and_recheck_the_holder_before_retrying() {
    use super::super::tests::{invoke, request, server, settings};
    let (a, ap) = temp_state("fed_activity_member").await;
    let (h, hp) = temp_state("fed_activity_holder").await;
    let a = a.with_instance(Instance::ephemeral_at("https://member.example:8443"));
    let h = h.with_instance(Instance::ephemeral_at("https://holder.example"));
    let channel = server(&h).await;
    settings(&h, "any").await;
    let signer = crate::fed::tests::introduce(&a, &h).await;
    let answer = invoke(&signer, &h, JOIN, &request("alice").encode_to_vec()).await;
    let reply: JoinResponse = pb::decode_ranged(&answer, BODY).unwrap();
    let detail: serde_json::Value = serde_json::from_slice(&reply.server).unwrap();
    let tag = detail["membership_tag"].as_str().unwrap();
    let actor = db::get_user(&h.db, "owner").await.unwrap().unwrap();
    let posted = send_to(
        &h,
        &actor,
        SendTo::Channel(channel),
        SendReq::text("Private text @alice@member.example:8443".into(), None),
        None,
    )
    .await
    .unwrap();
    for _ in 0..4 {
        if !distribute(&h).await.unwrap() {
            break;
        }
    }
    let body: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM fed_server_outbox WHERE method='activity' AND server=$1",
    )
    .bind(format!("{channel}/{}", posted.id))
    .fetch_one(&h.db)
    .await
    .unwrap();
    let request: NoticeRequest = pb::decode_ranged(&body, BODY).unwrap();
    let d = Detail::decode(request.detail.as_slice()).unwrap();
    assert_eq!(
        (d.channel, d.message, d.tag.as_str(), d.mention),
        (channel, posted.id, tag, true)
    );
    assert!(!body.windows(7).any(|s| s == b"Private"));
    let ping: pb::PingDetail = pb::decode_ranged(&request.detail, BODY).unwrap();
    assert_eq!((ping.channel, ping.message), (channel, posted.id));
    assert!(pending(&h, "member.example:8443", &body).await.unwrap());
    sqlx::query(
        "DELETE FROM members WHERE server='club@home' AND username='alice@member.example:8443'",
    )
    .execute(&h.db)
    .await
    .unwrap();
    assert!(!pending(&h, "member.example:8443", &body).await.unwrap());
    done(a, ap).await;
    done(h, hp).await;
}
