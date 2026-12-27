use super::*;
use crate::api::test_util::{done, site_sets, temp_state};
use crate::sfu::Cmd;
use serde_json::json;

// Exercise the actual worker command boundary without opening a media port.
fn worker() -> (Arc<Sfu>, mpsc::Receiver<Cmd>) {
    let (tx, rx) = mpsc::channel(8);
    let addr = ([127, 0, 0, 1], 10_000).into();
    let sfu = Sfu {
        workers: vec![tx],
        placement: Default::default(),
        local: addr,
        public: addr,
        max_participants: 8,
        tasks: vec![],
    };
    (Arc::new(sfu), rx)
}

#[tokio::test]
async fn standalone_dispatch_keeps_the_worker_sid_and_original_wire() {
    let (state, path) = temp_state("sfu_local_dispatch").await;
    let (media, mut rx) = worker();
    let state = state.with_sfu(Some(media));
    let target = SfuTarget::Voice { channel_id: 3 };
    let admit = || Admitted::fixture("ann", target.clone());
    let request = Peer::join(&state, "local", 1, admit(), "offer".into(), true);
    let worker = async {
        let Some(Cmd::Join {
            admitted,
            offer,
            receiver_offers,
            out,
            reply,
            ..
        }) = rx.recv().await
        else {
            panic!("expected media join")
        };
        assert!(receiver_offers);
        assert_eq!(admitted.target(), &target);
        assert_eq!(admitted.user(), "ann");
        assert_eq!(offer, "offer");
        reply.send(Ok((17, "answer".into()))).unwrap();
        out
    };
    let (joined, out) = tokio::join!(request, worker);
    let (mut peer, answer) = joined.unwrap();
    assert_eq!((peer.sid, answer.as_str()), (17, "answer"));
    out.send(Signal::Gone { sid: 44 }).await.unwrap();
    let text = peer.next().await.unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text).unwrap(),
        json!({"type":"gone","sid":44})
    );
    assert!(peer.command(&state, Control::Answer("next".into())).await);
    assert!(matches!(rx.recv().await, Some(Cmd::Answer { sid:17, sdp }) if sdp == "next"));
    assert!(peer.renew(&state, admit()).await);
    assert!(matches!(
        rx.recv().await,
        Some(Cmd::Readmit { sid: 17, .. })
    ));
    peer.leave(&state).await;
    assert!(matches!(rx.recv().await, Some(Cmd::Leave { sid: 17 })));
    done(state, path).await;
}

async fn account(state: &AppState) -> (owner::Caller, i64) {
    site_sets(state, json!({"sfu":true})).await;
    crate::db::NewUser::plain("ann")
        .hash("x")
        .add(&state.db)
        .await;
    let uid = crate::db::get_user(&state.db, "ann")
        .await
        .unwrap()
        .unwrap()
        .uid;
    let handle = "a".repeat(32);
    sqlx::query("INSERT INTO tokens(token,username,created_at,session_id) VALUES($1,'ann',$2,$3)")
        .bind(crate::db::secret_key("ann-token"))
        .bind(state.clock.unix())
        .bind(&handle)
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO servers(name,display_name,creator,created_at) VALUES('club','Club','ann',1)",
    )
    .execute(&state.db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO members(server,username,joined_at) VALUES('club','ann',1)")
        .execute(&state.db)
        .await
        .unwrap();
    let channel_id = sqlx::query_scalar("INSERT INTO channels(server,name,kind,created_at) VALUES('club','talk','voice',1) RETURNING id")
        .fetch_one(&state.db).await.unwrap();
    (
        owner::Caller {
            handle,
            uid,
            target: SfuTarget::Voice { channel_id },
        },
        channel_id,
    )
}

#[tokio::test]
async fn the_owner_requires_the_exact_live_session_and_current_voice_seat() {
    let (state, path) = temp_state("sfu_owner_admit").await;
    let (media, _commands) = worker();
    let state = state.with_sfu(Some(media));
    let (mut caller, channel_id) = account(&state).await;
    let uid = caller.uid;
    assert!(caller.admit(&state).await.is_err());
    state.hub.voice_join("ann", 3, "club", channel_id).await;
    assert!(caller.admit(&state).await.is_ok());
    caller.uid += 1;
    assert!(caller.admit(&state).await.is_err());
    caller.uid = uid;
    state.hub.voice_leave("ann").await;
    assert!(caller.admit(&state).await.is_err());
    state.hub.voice_join("ann", 4, "club", channel_id).await;
    sqlx::query("DELETE FROM tokens WHERE session_id=$1")
        .bind(&caller.handle)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(caller.admit(&state).await.is_err());
    done(state, path).await;
}

#[test]
fn control_frames_have_no_bearer_or_client_selectable_worker_sid() {
    let open = Body::Open(Open {
        handle: "1".repeat(32),
        uid: 3,
        target: SfuTarget::Dm { dm_id: 7 },
        offer: "offer".into(),
        subscriptions: true,
    });
    let serialized = serde_json::to_value(open).unwrap();
    assert_eq!(
        serialized,
        json!({"Open":{
            "handle":"1".repeat(32),"uid":3,"target":{"kind":"dm","dm_id":7},
            "offer":"offer","subscriptions":true
        }})
    );
    let offer: Binding =
        serde_json::from_value(json!({"sid":7, "mid":"0","track":"audio"})).unwrap();
    let outgoing = Body::Command(Control::Offer("sdp".into(), vec![offer]));
    let encoded = serde_json::to_vec(&outgoing).unwrap();
    let decoded: Body = serde_json::from_slice(&encoded).unwrap();
    assert!(matches!(decoded, Body::Command(Control::Offer(sdp,b)) if sdp=="sdp" && b.len()==1));
    for reason in [
        Refusal::NotFound,
        Refusal::Full,
        Refusal::CallFull,
        Refusal::BadOffer,
        Refusal::TooMany,
    ] {
        let encoded = serde_json::to_vec(&Reply::Rejected(reason)).unwrap();
        assert!(
            matches!(serde_json::from_slice::<Reply>(&encoded), Ok(Reply::Rejected(r)) if r == reason)
        );
    }
}

#[tokio::test]
async fn edge_and_owner_recheck_caps_on_the_exact_media_session() {
    use super::super::{Joined, admit, still};
    use crate::api::user_for_token;
    use crate::infrastructure::domains::{Domains, SocketDomain, request_id};
    use crate::instance::Instance;

    let (state, path) = temp_state("sfu_session_caps").await;
    let (media, mut rx) = worker();
    let mut state = state.with_sfu(Some(media));
    let (primary, channel) = account(&state).await;
    state.hub.voice_join("ann", 3, "club", channel).await;
    state.instance = Instance::ephemeral_at("https://chat.example");
    state.domains = Domains::load(&state, Some("school.example")).await.unwrap();
    let alias: i64 = sqlx::query_scalar("SELECT id FROM site_domains WHERE host='school.example'")
        .fetch_one(&state.db)
        .await
        .unwrap();
    let cap: i64 = sqlx::query_scalar(
        "INSERT INTO profiles(name,name_key,created_at,updated_at) VALUES('School','school',1,1) RETURNING id",
    ).fetch_one(&state.db).await.unwrap();
    sqlx::query("INSERT INTO profile_values(profile_id,key,value) VALUES($1,'calls','false')")
        .bind(cap)
        .execute(&state.db)
        .await
        .unwrap();
    let school = owner::Caller {
        handle: "b".repeat(32),
        uid: primary.uid,
        target: primary.target.clone(),
    };
    let key = crate::db::secret_key("school-token");
    sqlx::query("INSERT INTO tokens(token,username,created_at,session_id) VALUES($1,'ann',$2,$3)")
        .bind(&key)
        .bind(state.clock.unix())
        .bind(&school.handle)
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO domain_sessions(token,domain_id) VALUES($1,$2)")
        .bind(&key)
        .bind(alias)
        .execute(&state.db)
        .await
        .unwrap();

    SocketDomain::capture(&state)
        .run(async {
            let user = user_for_token(&state, "school-token")
                .await
                .unwrap()
                .unwrap();
            let voice = school.target.clone();
            let accepted = admit(&state, Some(&user), voice.clone()).await.unwrap();
            assert_eq!(request_id(), alias);
            let mut changed = user.clone();
            changed.uid += 1;
            assert!(admit(&state, Some(&changed), voice.clone()).await.is_err());
            assert!(school.admit(&state).await.is_ok());
            let opening = Peer::join(
                &state,
                "school-token",
                user.uid,
                accepted,
                "offer".into(),
                true,
            );
            let answer = async {
                let Some(Cmd::Join { reply, out, .. }) = rx.recv().await else {
                    panic!("expected local media join");
                };
                reply.send(Ok((19, "answer".into()))).unwrap();
                out
            };
            let (peer, _signals) = timeout(Duration::from_secs(5), async {
                tokio::join!(opening, answer)
            })
            .await
            .expect("local admission reached the worker");
            let joined = Joined {
                peer: peer.unwrap().0,
                user: user.username.clone(),
                uid: user.uid,
                target: voice.clone(),
            };
            assert!(still(&state, "school-token", &joined).await.is_some());
            sqlx::query("UPDATE site_domains SET cap_profile_id=$1 WHERE id=$2")
                .bind(cap)
                .bind(alias)
                .execute(&state.db)
                .await
                .unwrap();
            assert!(still(&state, "school-token", &joined).await.is_none());
            let refused = admit(&state, Some(&user), voice.clone()).await.unwrap_err();
            assert_eq!(refused.error(), crate::api::access::NOT_FOUND);
            assert!(refused.reason().is_none());
            assert!(matches!(school.admit(&state).await, Err(Refusal::NotFound)));
            assert!(primary.admit(&state).await.is_ok());
            assert_eq!(request_id(), alias);
            joined.peer.leave(&state).await;
            assert!(matches!(rx.recv().await, Some(Cmd::Leave { sid: 19 })));

            let p2p = owner::Caller {
                handle: school.handle.clone(),
                uid: user.uid,
                target: SfuTarget::P2p { rid: [9; 32] },
            };
            assert!(p2p.admit(&state).await.is_ok());
            sqlx::query("UPDATE profile_values SET key='p2p' WHERE profile_id=$1 AND key='calls'")
                .bind(cap)
                .execute(&state.db)
                .await
                .unwrap();
            assert!(school.admit(&state).await.is_ok());
            assert!(matches!(p2p.admit(&state).await, Err(Refusal::NotFound)));
            assert!(admit(&state, Some(&user), p2p.target).await.is_err());
            sqlx::query("UPDATE site_domains SET state='disabled' WHERE id=$1")
                .bind(alias)
                .execute(&state.db)
                .await
                .unwrap();
            assert!(matches!(school.admit(&state).await, Err(Refusal::NotFound)));
            assert!(admit(&state, Some(&user), voice).await.is_err());
            assert!(primary.admit(&state).await.is_ok());
        })
        .await;
    done(state, path).await;
}

// Two real bus processes sharing a database. Stop at the media command
// boundary so this test uses no UDP socket, ICE server or browser.
#[tokio::test]
#[ignore = "needs a disposable Redis-protocol server at REDIS_URL"]
async fn sealed_dispatch_reaches_the_remote_worker_and_stops_on_revocation() {
    use crate::config::Roles;
    use crate::crypt::frames::Frames;
    use crate::infrastructure::placement::{Config, voice};
    use crate::instance::{Instance, InstanceConfig};
    let Some(url) = crate::config::test_env("REDIS_URL") else {
        return;
    };
    let client = redis::Client::open(url.as_str()).unwrap();
    let prefix = format!("rchat-test-sfu-{}", crate::identity::random_id());
    let path = crate::db::temp_db_path("sfu_placed");
    let db = crate::db::open_keyed(path.to_str()).await.unwrap();
    let instance = Instance::load(&db, &InstanceConfig::default())
        .await
        .unwrap();
    let connect = async |id: &str, roles: Roles| {
        let frames = Arc::new(Frames::new(crate::db::keyed_ring(), db.clone()));
        let config = Config::parse("", false, Some(id.to_owned())).unwrap();
        let (hub, bus) = crate::bus::connect_placed(
            client.clone(),
            &prefix,
            crate::bus::DEFAULT_HUB_MAXLEN,
            roles,
            frames,
            &db,
            &config,
        )
        .await
        .unwrap();
        AppState::new(db.clone(), hub, None, Some(bus), instance.clone())
    };
    let (media, mut rx) = worker();
    let owner = connect(
        "media",
        Roles {
            sfu: true,
            ..Roles::NONE
        },
    )
    .await
    .with_sfu(Some(media));
    let edge = connect(
        "front",
        Roles {
            gateway: true,
            ..Roles::NONE
        },
    )
    .await;
    let a = follow(owner.clone(), client.clone());
    let b = follow(edge.clone(), client);
    let checked = timeout(Duration::from_secs(45), async {
        while !forwarding(&owner) || !forwarding(&edge) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        voice::advertise(&owner).await;
        let (caller, channel) = account(&owner).await;
        edge.hub
            .voice_join("ann", edge.hub.next_conn(), "club", channel)
            .await;
        while !owner.hub.in_room("club", channel, "ann") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let admitted = caller.admit(&edge).await.unwrap();
        let join = Peer::join(
            &edge,
            "ann-token",
            caller.uid,
            admitted,
            "offer".into(),
            true,
        );
        let worker = async {
            let Some(Cmd::Join {
                admitted,
                offer,
                out,
                reply,
                ..
            }) = rx.recv().await
            else {
                panic!("expected a remote join")
            };
            assert_eq!(admitted.user(), "ann");
            assert_eq!(admitted.target(), &caller.target);
            assert_eq!(offer, "offer");
            reply.send(Ok((17, "answer".into()))).unwrap();
            out
        };
        let (joined, out) = tokio::join!(join, worker);
        let (mut peer, answer) = joined.unwrap();
        assert_eq!((peer.sid, answer.as_str()), (17, "answer"));
        out.send(Signal::Gone { sid: 44 }).await.unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&peer.next().await.unwrap()).unwrap(),
            json!({"type":"gone","sid":44})
        );
        assert!(peer.command(&edge, Control::Answer("updated".into())).await);
        assert!(matches!(rx.recv().await, Some(Cmd::Answer {sid:17,sdp}) if sdp=="updated"));
        assert!(peer.renew(&edge, caller.admit(&edge).await.unwrap()).await);
        assert!(matches!(
            rx.recv().await,
            Some(Cmd::Readmit { sid: 17, .. })
        ));
        // Even a stale edge cannot keep a revoked session on the worker.
        let stale = caller.admit(&edge).await.unwrap();
        sqlx::query("DELETE FROM tokens WHERE session_id=$1")
            .bind(&caller.handle)
            .execute(&db)
            .await
            .unwrap();
        assert!(peer.renew(&edge, stale).await);
        assert!(matches!(rx.recv().await, Some(Cmd::Leave { sid: 17 })));
        assert!(peer.next().await.is_none());
    })
    .await;
    a.abort();
    b.abort();
    owner.bus.as_ref().unwrap().stop();
    edge.bus.as_ref().unwrap().stop();
    done(owner, path).await;
    checked.expect("the Redis copies did not complete SFU dispatch");
}
