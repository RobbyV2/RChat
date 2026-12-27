use super::*;
use crate::{
    api::test_util::{add_member, site_sets},
    instance::Instance,
    ws::Hub,
};

#[test]
fn refuses_partial_or_inconsistent_transfers() {
    let mut part = pb::FileResponse {
        found: true,
        size: 6,
        data: b"abc".to_vec(),
        eof: false,
    };
    assert!(validate(&part, 6, 0, 3).is_ok());
    assert!(validate(&part, 6, 0, 6).is_ok());
    assert!(validate(&part, 6, 0, 2).is_err());
    assert!(validate(&part, 7, 0, 3).is_err());
    assert!(validate(&part, 6, 3, 3).is_err());
    part.eof = true;
    assert!(validate(&part, 6, 3, 3).is_ok());
    assert!(validate(&part, 6, 4, 3).is_err());
    assert!(validate(&part, 6, u64::MAX, 3).is_err());
    part.found = false;
    assert!(validate(&part, 6, 3, 3).is_err());
    part.found = true;
    part.data.clear();
    part.eof = false;
    assert!(validate(&part, 6, 3, 3).is_err());
    part.eof = true;
    part.size = 0;
    assert!(validate(&part, 0, 0, 0).is_ok());
}

async fn holder(origin: &str) -> AppState {
    let db = db::open_keyed(Some("sqlite::memory:")).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    site_sets(
        &state,
        json!({"fed":true,"fed_servers_hold":"any","fed_servers_in":"any","fed_servers_out":"any"}),
    )
    .await;
    state
}

async fn club(state: &AppState) -> i64 {
    let db = &state.db;
    db::NewUser::plain("owner").add(db).await;
    let at = state.clock.unix();
    sqlx::query("INSERT INTO servers(name,display_name,creator,created_at) VALUES('club','Club','owner',$1)")
        .bind(at).execute(db).await.unwrap();
    add_member(db, "club", "owner", 1, 0, at).await;
    sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at)
        VALUES('club','general',$1) RETURNING id",
    )
    .bind(at)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn share(state: &AppState, bytes: &[u8]) -> String {
    let db = &state.db;
    let channel = club(state).await;
    let at = state.clock.unix();
    media::store_media(
        db,
        "upload",
        "notes.txt",
        "text/plain",
        bytes.len() as i64,
        Some(bytes),
        "owner",
        at,
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO messages(channel_id,author,content,created_at,media_id,media_filename,media_spoiler,media_alt)
        VALUES($1,'owner','',$2,'upload','notes.txt',1,'notes')")
        .bind(channel).bind(at).execute(db).await.unwrap();
    let sealer = secrets::Sealer::of(db).await.unwrap();
    let mut tx = db::begin_write(db).await.unwrap();
    lock_owner(&mut tx, "club", "owner").await.unwrap();
    Box::pin(sharing::start(
        state,
        &mut tx,
        &sealer,
        "club",
        "owner",
        "copy.example",
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    sqlx::query_scalar("SELECT room FROM fed_room_files WHERE media='upload'")
        .fetch_one(db)
        .await
        .unwrap()
}

async fn buffered(state: &AppState, author: &str, bytes: &[u8]) -> media::Buffered {
    let slot = media::reading_slot(&state.db, author).unwrap();
    media::reserve(
        slot,
        Some(bytes.len() as u64),
        state.limits.upload_body_bytes(),
        false,
    )
    .await
    .unwrap()
    .filled(bytes.to_vec())
    .unwrap()
}

// Real signatures, membership, checkpoint, projection and storage. Feed
// the File response directly to the receiver instead of opening sockets.
#[tokio::test]
async fn signed_attachment_follows_its_live_message_and_uses_an_independent_upload() {
    let home = holder("https://home.example").await;
    let copy = holder("https://copy.example").await;
    let h = peers::origin("home.example").unwrap();
    let c = peers::origin("copy.example").unwrap();
    let mut bytes = vec![b'x'; BLOCK as usize + 4];
    bytes[BLOCK as usize..].copy_from_slice(b"tail");
    let room = Box::pin(share(&home, &bytes)).await;
    let request = pb::FileRequest {
        room: id_bytes(&room).unwrap(),
        sha256: Sha256::digest(&bytes).to_vec(),
        offset: 0,
        max: BODY as u32,
    };
    assert!(!file(&home, &c, request.clone()).await.unwrap().found);
    let offer = delivery::offer(&home.db, &room).await.unwrap();
    Box::pin(sharing::accept(&copy, &h, offer)).await.unwrap();
    for state in [&home, &copy] {
        sqlx::query("UPDATE fed_rooms SET state='live' WHERE room=$1")
            .bind(&room)
            .execute(&state.db)
            .await
            .unwrap();
    }
    let sent = sqlx::query_scalar("SELECT sent FROM fed_rooms WHERE room=$1")
        .bind(&room)
        .fetch_one(&home.db)
        .await
        .unwrap();
    let batch = delivery::batch(&home.db, &room, sent).await.unwrap();
    let reply = Box::pin(protocol::push(&copy, &h, batch.request))
        .await
        .unwrap();
    assert_eq!(reply.stored, batch.ids);
    let (event,name,media):(String,String,Option<String>)=sqlx::query_as(
        "SELECT a.event,m.media_filename,m.media_id FROM fed_room_files a JOIN messages m ON m.id=a.message")
        .fetch_one(&copy.db).await.unwrap();
    assert_eq!(name, UNAVAILABLE);
    assert!(media.is_none());
    let job = pending(
        &copy,
        &mut copy.db.acquire().await.unwrap(),
        &room,
        &event,
        0,
    )
    .await
    .unwrap();
    assert_eq!(job.author, "owner@home.example");
    let hash = hex::encode(&request.sha256);
    for (kind, target) in [
        ("file", hash.as_str()),
        ("event", event.as_str()),
        ("host", "home.example"),
    ] {
        for state in [&home, &copy] {
            sqlx::query("INSERT INTO room_hidden(room,kind,target,at) VALUES($1,$2,$3,1)")
                .bind(&room)
                .bind(kind)
                .bind(target)
                .execute(&state.db)
                .await
                .unwrap();
        }
        assert!(!file(&home, &c, request.clone()).await.unwrap().found);
        assert!(
            pending(
                &copy,
                &mut copy.db.acquire().await.unwrap(),
                &room,
                &event,
                0
            )
            .await
            .is_err()
        );
        for state in [&home, &copy] {
            sqlx::query("DELETE FROM room_hidden WHERE room=$1 AND kind=$2 AND target=$3")
                .bind(&room)
                .bind(kind)
                .bind(target)
                .execute(&state.db)
                .await
                .unwrap();
        }
    }
    let pending_media = api::messages::load_broadcast(&copy.db, job.message)
        .await
        .unwrap()
        .unwrap()
        .media
        .unwrap();
    assert!(pending_media.id.is_empty() && pending_media.removed);
    assert_eq!(pending_media.filename, UNAVAILABLE);
    let mut range = request.clone();
    range.offset = BLOCK - 1;
    range.max = 4;
    let part = file(&home, &c, range).await.unwrap();
    assert_eq!(part.data, b"xtai");
    assert!(!part.eof);
    let other = peers::origin("other.example").unwrap();
    assert!(!file(&home, &other, request.clone()).await.unwrap().found);
    let mut wrong = request.clone();
    wrong.room[0] ^= 1;
    assert!(!file(&home, &c, wrong).await.unwrap().found);
    sqlx::query("UPDATE members SET gate=1 WHERE server='club' AND username='owner'")
        .execute(&home.db)
        .await
        .unwrap();
    assert!(!file(&home, &c, request.clone()).await.unwrap().found);
    sqlx::query("UPDATE members SET gate=0 WHERE server='club' AND username='owner'")
        .execute(&home.db)
        .await
        .unwrap();
    let full = file(&home, &c, request.clone()).await.unwrap();
    assert_eq!(full.data, bytes);
    assert!(full.found && full.eof);
    site_sets(&copy, json!({"asset_uploads":false})).await;
    let denied = buffered(&copy, &job.author, &full.data).await;
    assert!(Box::pin(job.store(&copy, denied)).await.is_err());
    let still_pending: (String, Option<String>, i64) = sqlx::query_as(
        "SELECT m.media_filename,m.media_id,(SELECT COUNT(*) FROM media WHERE uploader=m.author)
         FROM messages m WHERE id=$1",
    )
    .bind(job.message)
    .fetch_one(&copy.db)
    .await
    .unwrap();
    assert_eq!(still_pending, (UNAVAILABLE.to_owned(), None, 0));
    site_sets(&copy, json!({"asset_uploads":true})).await;
    sqlx::query("UPDATE fed_rooms SET state='leaving' WHERE room=$1")
        .bind(&room)
        .execute(&copy.db)
        .await
        .unwrap();
    assert!(
        Box::pin(job.store(&copy, buffered(&copy, &job.author, &full.data).await))
            .await
            .is_err()
    );
    sqlx::query("UPDATE fed_rooms SET state='live' WHERE room=$1")
        .bind(&room)
        .execute(&copy.db)
        .await
        .unwrap();
    bytes[0] ^= 1;
    assert!(
        Box::pin(job.store(&copy, buffered(&copy, &job.author, &bytes).await))
            .await
            .is_err()
    );
    let data = buffered(&copy, &job.author, &full.data).await;
    Box::pin(job.store(&copy, data)).await.unwrap();
    assert!(
        pending(
            &copy,
            &mut copy.db.acquire().await.unwrap(),
            &room,
            &event,
            0
        )
        .await
        .is_err()
    );
    let (id,spoiler,alt):(String,i64,String)=sqlx::query_as(
        "SELECT m.media_id,m.media_spoiler,m.media_alt FROM messages m JOIN media f ON f.id=m.media_id
         WHERE m.media_removed=0 AND f.uploader=m.author AND m.media_expires_at>m.created_at")
        .fetch_one(&copy.db).await.unwrap();
    assert_ne!(id, "upload");
    let ready = api::messages::load_broadcast(&copy.db, job.message)
        .await
        .unwrap()
        .unwrap()
        .media
        .unwrap();
    assert!(!ready.removed && ready.id == id && ready.filename == "notes.txt");
    assert_eq!((spoiler, alt), (1, "notes".to_string()));
    assert_eq!(
        file(&copy, &h, request.clone()).await.unwrap().data,
        full.data
    );
    sqlx::query(
        "UPDATE media_chunks SET data=zeroblob(length(data)) WHERE media_id='upload' AND seq=0",
    )
    .execute(&home.db)
    .await
    .unwrap();
    assert!(!file(&home, &c, request.clone()).await.unwrap().found);
    sqlx::query(
        "INSERT INTO fed_room_parked(room,event,message,channel,entry) VALUES($1,$2,$3,$4,$5)",
    )
    .bind(&room)
    .bind(&event)
    .bind(job.message)
    .bind(job.channel)
    .bind(vec![0_u8])
    .execute(&copy.db)
    .await
    .unwrap();
    assert!(!file(&copy, &h, request.clone()).await.unwrap().found);
    sqlx::query("DELETE FROM messages WHERE media_id=$1")
        .bind(&id)
        .execute(&copy.db)
        .await
        .unwrap();
    assert!(!file(&copy, &h, request.clone()).await.unwrap().found);
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    sqlx::query("INSERT INTO messages(id,channel_id,author,content,created_at,media_id,media_filename,media_spoiler,media_alt)
                 VALUES($1,$2,$3,'',$4,$5,'notes.txt',1,'notes')")
        .bind(job.message).bind(job.channel).bind(&job.author).bind(copy.clock.unix()).bind(&id)
        .execute(&mut *tx).await.unwrap();
    restored(&mut tx, &room, &event, job.message).await.unwrap();
    sqlx::query("DELETE FROM fed_room_parked WHERE room=$1 AND event=$2")
        .bind(&room)
        .bind(&event)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(file(&copy, &h, request.clone()).await.unwrap().found);
    sqlx::query("DELETE FROM media WHERE id=$1")
        .bind(&id)
        .execute(&copy.db)
        .await
        .unwrap();
    restored(
        &mut copy.db.acquire().await.unwrap(),
        &room,
        &event,
        job.message,
    )
    .await
    .unwrap();
    assert!(!file(&copy, &h, request).await.unwrap().found);
    let expired = api::messages::load_broadcast(&copy.db, job.message)
        .await
        .unwrap()
        .unwrap()
        .media
        .unwrap();
    assert!(expired.removed && expired.id.is_empty() && expired.filename == UNAVAILABLE);
    assert!(
        pending(
            &copy,
            &mut copy.db.acquire().await.unwrap(),
            &room,
            &event,
            0
        )
        .await
        .is_err()
    );
    db::close(&home.db).await;
    db::close(&copy.db).await;
}

#[tokio::test]
async fn hosted_file_removal_cannot_bypass_signed_room_redaction() {
    let state = holder("https://home.example").await;
    let room = Box::pin(share(&state, b"remove me")).await;
    let db = &state.db;
    let id: i64 = sqlx::query_scalar("SELECT message FROM fed_room_files WHERE room=$1")
        .bind(&room)
        .fetch_one(db)
        .await
        .unwrap();
    let owner = db::get_user(db, "owner").await.unwrap().unwrap();
    let denied = Box::pin(media::delete_media(
        State(state.clone()),
        Path(id),
        Authed(owner),
    ))
    .await
    .err()
    .unwrap();
    assert_eq!(denied.status(), StatusCode::CONFLICT);
    assert!(denied.error().contains("whole message"));
    assert_eq!(media::references(db, "upload").await.unwrap(), 1);
    sqlx::query("UPDATE fed_rooms SET state='stopped' WHERE room=$1")
        .bind(&room)
        .execute(db)
        .await
        .unwrap();
    let owner = db::get_user(db, "owner").await.unwrap().unwrap();
    let _ = Box::pin(media::delete_media(
        State(state.clone()),
        Path(id),
        Authed(owner),
    ))
    .await
    .unwrap();
    assert_eq!(media::references(db, "upload").await.unwrap(), 0);
    db::close(db).await;
}

#[tokio::test]
async fn a_pending_file_is_visible_and_forwards_only_its_unavailable_label() {
    let state = holder("https://copy.example").await;
    let channel = club(&state).await;
    let db = &state.db;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO messages(channel_id,author,content,created_at,media_filename,media_removed)
        VALUES($1,'owner','',$2,$3,1) RETURNING id",
    )
    .bind(channel)
    .bind(state.clock.unix())
    .bind(UNAVAILABLE)
    .fetch_one(db)
    .await
    .unwrap();
    let original = api::messages::load_broadcast(db, id)
        .await
        .unwrap()
        .unwrap();
    let media = original.media.unwrap();
    assert_eq!(media.filename, UNAVAILABLE);
    assert!(media.id.is_empty() && media.removed && !media.removed_by_author);
    let user = db::get_user(db, "owner").await.unwrap().unwrap();
    let request = serde_json::from_value(json!({"content":"","forward_of":id})).unwrap();
    let Json(copy) = Box::pin(api::messages::send_channel_message(
        State(state.clone()),
        Path(channel),
        Authed(user),
        Json(request),
    ))
    .await
    .unwrap();
    assert!(copy.media.is_none());
    assert_eq!(copy.forward.unwrap().dropped.as_deref(), Some(UNAVAILABLE));
    let original = api::messages::load_broadcast(db, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(original.media.unwrap().filename, UNAVAILABLE);
    db::close(db).await;
}

#[tokio::test]
async fn the_same_digest_never_rebinds_another_carrier() {
    let home = holder("https://home.example").await;
    let data = b"same bytes";
    let room = Box::pin(share(&home, data)).await;
    let db = &home.db;
    let at = home.clock.unix();
    sqlx::query("UPDATE fed_rooms SET state='live' WHERE room=$1")
        .bind(&room)
        .execute(db)
        .await
        .unwrap();
    media::store_media(
        db,
        "upload2",
        "other.txt",
        "text/plain",
        data.len() as i64,
        Some(data),
        "owner",
        at,
    )
    .await
    .unwrap();
    let mut tx = db::begin_write(db).await.unwrap();
    let channel: i64 = sqlx::query_scalar("SELECT channel FROM fed_room_channels WHERE room=$1")
        .bind(&room)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO messages(channel_id,author,content,created_at,media_id,media_filename)
        VALUES($1,'owner','other',$2,'upload2','other.txt') RETURNING id",
    )
    .bind(channel)
    .bind(at)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    Box::pin(post(&home, &mut tx, channel, id, "owner", true))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let peer = peers::origin("copy.example").unwrap();
    let req = pb::FileRequest {
        room: id_bytes(&room).unwrap(),
        sha256: Sha256::digest(data).to_vec(),
        offset: 0,
        max: 128,
    };
    sqlx::query("UPDATE messages SET media_removed=2 WHERE id=$1")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(file(&home, &peer, req.clone()).await.unwrap().data, data);
    sqlx::query("UPDATE messages SET media_id='upload2' WHERE media_id='upload'")
        .execute(db)
        .await
        .unwrap();
    assert!(!file(&home, &peer, req.clone()).await.unwrap().found);
    sqlx::query("UPDATE messages SET media_removed=0 WHERE id=$1")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(file(&home, &peer, req.clone()).await.unwrap().data, data);
    sqlx::query("UPDATE media SET ttl=1,uploaded_at=$1 WHERE id='upload2'")
        .bind(at - 2)
        .execute(db)
        .await
        .unwrap();
    assert!(!file(&home, &peer, req).await.unwrap().found);
    db::close(db).await;
}
