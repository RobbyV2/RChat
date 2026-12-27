use super::*;
use crate::{
    api::test_util::{done, mem_user, temp_state},
    fed::tests::introduce,
    instance::Instance,
};
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use rchat_fed::call::{Call, Signer, sign_call};
use serde_json::json;
use tower::ServiceExt;

const HOME: &str = "https://home.example";
const PEER: &str = "https://other.example";
const HOST: &str = "other.example";

async fn signed(
    state: &AppState,
    signer: &Signer,
    method: &str,
    request: impl prost::Message,
) -> Response {
    let body = request.encode_to_vec();
    let signed = sign_call(
        signer,
        &Call {
            aud: PEER,
            method,
            body: &body,
            now: state.clock.unix(),
            jti: rchat_crypto::random::array().unwrap(),
            stamp: &[],
        },
    );
    let request = Request::post(format!("/fed{method}"))
        .header(header::AUTHORIZATION, signed.authorization)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(Body::from(body))
        .unwrap();
    protocol_routes()
        .with_state(state.clone())
        .oneshot(request)
        .await
        .unwrap()
}

async fn decode<M: prost::Message + Default>(response: Response) -> M {
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 512 * 1024).await.unwrap();
    M::decode(bytes).unwrap()
}

async fn shown(state: &AppState, signer: &Signer) -> Vec<String> {
    let usernames = ["alice", "bob", "carol", "missing"]
        .map(str::to_owned)
        .to_vec();
    let answer: pb::GetResponse =
        decode(signed(state, signer, GET, pb::GetRequest { usernames }).await).await;
    answer.profiles.into_iter().map(|p| p.username).collect()
}

#[tokio::test]
async fn signed_profiles_need_local_consent_or_an_actual_correspondent() {
    let (home, a) = temp_state("lookup_read").await;
    let (peer, b) = temp_state("lookup_show").await;
    let home = home.with_instance(Instance::ephemeral_at(HOME));
    let peer = peer.with_instance(Instance::ephemeral_at(PEER));
    let signer = introduce(&home, &peer).await;
    for name in ["alice", "bob", "carol"] {
        db::NewUser::plain(name).add(&peer.db).await;
    }
    sqlx::query(
        "INSERT INTO privacy(username,profile_remote) VALUES ('bob','everyone'),('carol','nobody')",
    )
    .execute(&peer.db)
    .await
    .unwrap();
    assert_eq!(shown(&peer, &signer).await, ["bob"]);
    let now = peer.clock.unix();
    let core = serde_json::to_vec(
        &json!({"v":1,"kind":"msg","cid":"","parent":null,"author":"writer",
        "subject":"hello","body":"Hello","to":["alice@other.example"],"cc":[],"ts":now,"files":[]}),
    )
    .unwrap();
    let id = db::letters::content_id(&core);
    db::letters::land_remote(
        &peer.db,
        "alice",
        "home.example",
        &id,
        &id,
        "writer",
        pb::Via::To,
        "hello",
        "Hello",
        &core,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        shown(&peer, &signer).await,
        ["bob"],
        "requests do not grant access"
    );
    assert!(
        db::letters::accept_request(&peer.db, "alice", &id)
            .await
            .unwrap()
    );
    assert_eq!(shown(&peer, &signer).await, ["alice", "bob"]);
    let draft = db::letters::SendInput {
        to: vec!["writer@home.example".into()],
        cc: vec![],
        bcc: vec![],
        subject: "hello".into(),
        body: "Hello".into(),
        files: vec![],
    };
    db::letters::create(&peer.db, "carol", &draft, None, now)
        .await
        .unwrap();
    assert_eq!(
        shown(&peer, &signer).await,
        ["alice", "bob"],
        "nobody overrides a known host"
    );
    sqlx::query("UPDATE privacy SET profile_remote='known' WHERE username='carol'")
        .execute(&peer.db)
        .await
        .unwrap();
    assert_eq!(shown(&peer, &signer).await, ["alice", "bob", "carol"]);
    let too_many = pb::GetRequest {
        usernames: vec!["alice".to_owned(); 51],
    };
    assert_eq!(
        signed(&peer, &signer, GET, too_many).await.status(),
        StatusCode::BAD_REQUEST
    );
    let mut settings = Settings::cached(&peer.db).await;
    settings.fed_profiles = false;
    Settings::keep(&peer.db, settings);
    assert!(
        !signed(&peer, &signer, GET, pb::GetRequest::default())
            .await
            .status()
            .is_success()
    );
    done(home, a).await;
    done(peer, b).await;
}

#[tokio::test]
async fn guest_directory_and_preview_apply_the_host_rules() {
    let (home, a) = temp_state("lookup_visitor").await;
    let (peer, b) = temp_state("lookup_directory").await;
    let home = home.with_instance(Instance::ephemeral_at(HOME));
    let peer = peer.with_instance(Instance::ephemeral_at(PEER));
    let signer = introduce(&home, &peer).await;
    db::NewUser::plain("alice").add(&peer.db).await;
    let hash = api::auth::hash_password("real password").await.unwrap();
    sqlx::query("INSERT INTO servers(name,display_name,creator,created_at,listed,public_read,password_hash,join_mode)
        VALUES ('club','Club','alice',0,1,1,NULL,'name'),('club2','Club2','alice',0,0,1,NULL,'name'),
        ('club3','Club3','alice',0,1,0,NULL,'name'),('club4','Club4','alice',0,1,1,$1,'password'),
        ('club5','Club5','alice',0,0,1,'!none','closed')")
        .bind(hash).execute(&peer.db).await.unwrap();
    let channel: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES('club4','chat',0) RETURNING id",
    )
    .fetch_one(&peer.db)
    .await
    .unwrap();
    for at in 1..=4_i64 {
        sqlx::query(
            "INSERT INTO messages(channel_id,author,content,created_at) VALUES($1,'alice',$2,$3)",
        )
        .bind(channel)
        .bind(at.to_string())
        .bind(at)
        .execute(&peer.db)
        .await
        .unwrap();
    }
    let query = pb::SearchRequest {
        query: "club".into(),
        cursor: vec![],
    };
    let result: pb::SearchResponse =
        decode(signed(&peer, &signer, SEARCH, query.clone()).await).await;
    assert_eq!(result.servers.len(), 1);
    assert_eq!(result.servers[0].server, "club");
    let preview = |server: &str, password: &str| pb::PreviewRequest {
        server: server.into(),
        password: password.into(),
    };
    for (name, pw) in [
        ("missing", ""),
        ("club3", ""),
        ("club4", ""),
        ("club4", "wrong"),
        ("club5", ""),
    ] {
        let answer: pb::PreviewResponse =
            decode(signed(&peer, &signer, PREVIEW, preview(name, pw)).await).await;
        assert_eq!(answer, pb::PreviewResponse::default());
    }
    let good = preview("club4", "real password");
    let answer: pb::PreviewResponse =
        decode(signed(&peer, &signer, PREVIEW, good.clone()).await).await;
    let invite = answer.invite.unwrap();
    assert_eq!(invite.preview.len(), 3);
    assert_eq!(invite.preview[0].text, "2");
    assert_eq!(invite.preview[0].author, "alice@other.example");
    sqlx::query("UPDATE channels SET sensitive=1 WHERE id=$1")
        .bind(channel)
        .execute(&peer.db)
        .await
        .unwrap();
    let answer: pb::PreviewResponse = decode(signed(&peer, &signer, PREVIEW, good).await).await;
    assert!(answer.invite.unwrap().preview.is_empty());
    let mut settings = Settings::cached(&peer.db).await;
    settings.guests_enabled = false;
    Settings::keep(&peer.db, settings);
    let page: pb::SearchResponse = decode(signed(&peer, &signer, SEARCH, query).await).await;
    assert!(page.servers.is_empty());
    let hidden: pb::PreviewResponse =
        decode(signed(&peer, &signer, PREVIEW, preview("club", "")).await).await;
    assert!(!hidden.found);
    done(home, a).await;
    done(peer, b).await;
}

#[tokio::test]
async fn cached_profiles_stay_recipient_scoped_and_obey_the_allowlist() {
    let (home, a) = temp_state("lookup_cache").await;
    let (peer, b) = temp_state("lookup_cache_peer").await;
    let home = home.with_instance(Instance::ephemeral_at(HOME));
    let peer = peer.with_instance(Instance::ephemeral_at(PEER));
    introduce(&home, &peer).await;
    for name in ["alice", "bob", "carol"] {
        db::NewUser::plain(name).add(&home.db).await;
    }
    let draft = db::letters::SendInput {
        to: vec!["bob".into()],
        cc: vec![],
        bcc: vec!["reader@other.example".into()],
        subject: "hello".into(),
        body: "Hello".into(),
        files: vec![],
    };
    db::letters::create(&home.db, "alice", &draft, None, home.clock.unix())
        .await
        .unwrap();
    let profile = pb::Profile {
        username: "reader".into(),
        display_name: "Reader".into(),
        ..Default::default()
    };
    cache::store(
        &home,
        HOST,
        "profile",
        "reader",
        &profile.encode_to_vec(),
        60,
    )
    .await
    .unwrap();
    let get = |viewer: &str| {
        fed_profile(
            State(home.clone()),
            Authed(mem_user(viewer, false)),
            Path((HOST.into(), "reader".into())),
        )
    };
    assert_eq!(get("alice").await.unwrap().0.display_name, "Reader");
    assert!(get("bob").await.is_err(), "BCC is private to the author");
    assert!(get("carol").await.is_err());
    let mut settings = Settings::cached(&home.db).await;
    settings.fed_allowlist = true;
    Settings::keep(&home.db, settings);
    assert!(get("alice").await.is_err());
    done(home, a).await;
    done(peer, b).await;
}

#[tokio::test]
async fn only_checked_raster_bytes_reach_storage_and_images_are_sandboxed() {
    let (state, path) = temp_state("lookup_image").await;
    let gif = b"GIF89a".to_vec();
    let hash = hex::encode(Sha256::digest(&gif));
    for invalid in [b"GIF87a".to_vec(), b"<svg/>".to_vec()] {
        let expected = if invalid.starts_with(b"<") {
            hex::encode(Sha256::digest(&invalid))
        } else {
            hash.clone()
        };
        assert!(
            cache::serve(&state, HOST, &expected, invalid, true)
                .await
                .is_err()
        );
    }
    assert!(cache::blob(&state, HOST, &hash).await.unwrap().is_none());
    let response = cache::serve(&state, HOST, &hash, gif.clone(), true)
        .await
        .unwrap();
    assert_eq!(response.headers()[header::CONTENT_TYPE], "image/gif");
    for (name, value) in rchat_fed::blobs::SERVE_HEADERS {
        assert_eq!(response.headers()[name], value);
    }
    assert_eq!(cache::blob(&state, HOST, &hash).await.unwrap(), Some(gif));
    assert!(
        cache::blob(&state, "unrelated.example", &hash)
            .await
            .unwrap()
            .is_none()
    );
    done(state, path).await;
}
