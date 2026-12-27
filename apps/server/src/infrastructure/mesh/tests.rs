//! No socket or radio. Build actual H1 exchanges, wrapped day roots and
//! encrypted frames, and run the same handlers as an authenticated client.

use super::*;
use crate::api::reauth::Session;
use crate::api::test_util::{add_member, done, mem_user, temp_state};
use crate::db::{self, NewUser};
use axum::http::StatusCode;
use rchat_crypto::kem::EncapsulationKey;
use rchat_mesh::body::{Message, Prepared};
use rchat_mesh::frame::EPOCH_UNIX;
use rchat_mesh::keys::{DeviceKey, KeyId, Scope, route_of};
use rchat_mesh::roots::Wrapped;
use rchat_mesh::seal::{Advance, Authority, Node, Refused, Send, Store};

struct Counter(u64);

impl Store for Counter {
    fn reserve(
        &mut self,
        _: KeyId,
        update: impl FnOnce(Option<u64>, Option<u64>) -> Result<Advance, Refused>,
    ) -> Result<Advance, Refused> {
        let advance = update(Some(self.0), None)?;
        self.0 = advance.fields().0;
        Ok(advance)
    }
}

async fn session(state: &AppState, account: &str, token: &str) -> Session {
    let db = &state.db;
    if db::get_user(db, account).await.unwrap().is_none() {
        NewUser::plain(account).add(db).await;
        add_member(db, "rchat", account, 0, 0, 1).await;
    }
    sqlx::query("INSERT INTO tokens(token,username,created_at,last_used_at,session_id) VALUES($1,$2,$3,$3,$4)")
        .bind(db::secret_key(token)).bind(account).bind(state.clock.unix()).bind(token)
        .execute(db).await.unwrap();
    Session {
        user: db::get_user(db, account).await.unwrap().unwrap(),
        token: token.to_string(),
        created_at: state.clock.unix(),
    }
}

async fn channel(state: &AppState) -> String {
    let id: i64 =
        sqlx::query_scalar("SELECT id FROM channels WHERE server='rchat' AND kind='text' LIMIT 1")
            .fetch_one(&state.db)
            .await
            .unwrap();
    format!("c{id}")
}

struct Client {
    session: Session,
    key: DeviceKey,
    cipher: String,
    scope: String,
}

impl Client {
    async fn new(state: &AppState, account: &str, token: &str) -> Self {
        let session = session(state, account, token).await;
        let site = mesh_devices(State(state.clone()), AuthedSession(session.clone()))
            .await
            .unwrap()
            .0;
        let kem =
            EncapsulationKey::decode(&keys::decode(&site.kem_public, "kem").unwrap()).unwrap();
        let (key, cipher) = DeviceKey::pair(&kem).unwrap();
        Self {
            session,
            key,
            cipher: keys::encode(cipher),
            scope: channel(state).await,
        }
    }

    fn auth(&self) -> AuthedSession {
        AuthedSession(self.session.clone())
    }

    fn request(&self) -> MeshPair {
        MeshPair {
            device_id: self.session.token.clone(),
            node_num: 17,
            ciphertext: self.cipher.clone(),
            scopes: vec![self.scope.clone()],
        }
    }

    async fn pair(&self, state: &AppState) -> MeshPaired {
        pair_mesh_device(State(state.clone()), self.auth(), Json(self.request()))
            .await
            .unwrap()
            .0
    }

    fn frame(&self, state: &AppState, device: &MeshPaired, counter: u64, at: i64) -> Vec<u8> {
        let paired = &device.scopes[0];
        let scope = Scope::parse(&paired.scope).unwrap();
        let pair = keys::pairing(&keys::decode(&paired.pairing, "pairing").unwrap()).unwrap();
        let first = &paired.roots[0];
        let wrapped = Wrapped {
            row: first.row as u64,
            day: first.day,
            wire: keys::decode(&first.wire, "wire").unwrap(),
        };
        let root = wrapped.open(&self.key, &scope, &pair).unwrap();
        let reader = root
            .reader(
                route_of(&state.instance.id),
                &scope,
                &pair,
                gate::minute(at).unwrap() / 1440,
            )
            .unwrap();
        let node = Node::connected(true, Some(false), 30).unwrap();
        let send = Send {
            node: &node,
            authority: Authority::Hosted(&self.key),
            reader: &reader,
            highest_accepted: None,
            now_unix: at as u64,
        };
        let text = Prepared::new(
            &Message::Text {
                reply: None,
                text: "Meet by the ridge".into(),
            },
            false,
        )
        .unwrap();
        send.seal(&text, &mut Counter(counter)).unwrap()
    }

    async fn post(
        &self,
        state: &AppState,
        id: i64,
        frames: &[&[u8]],
    ) -> Result<Vec<MeshResult>, ApiError> {
        let frames = frames.iter().map(keys::encode).collect();
        let req = MeshUpload { device: id, frames };
        Ok(mesh_uplink(State(state.clone()), self.auth(), Json(req))
            .await?
            .0
            .results)
    }
}

#[tokio::test]
async fn pairing_checks_every_scope_and_rejects_guests_and_disabled_sites() {
    let (state, path) = temp_state("mesh_gate").await;
    let alice = Client::new(&state, "alice", "tablet").await;
    let mut req = alice.request();
    req.scopes.push("c9999999".to_owned());
    assert!(
        matches!(pair_mesh_device(State(state.clone()),alice.auth(),Json(req)).await,
        Err(e) if e.status()==StatusCode::NOT_FOUND)
    );
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mesh_devices")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(n, 0);
    let guest = Session {
        user: mem_user("@guest:123", false),
        ..alice.session.clone()
    };
    assert!(
        matches!(mesh_devices(State(state.clone()),AuthedSession(guest)).await,Err(e) if e.status()==StatusCode::UNAUTHORIZED)
    );
    sqlx::query("INSERT INTO settings(key,value) VALUES('mesh','0') ON CONFLICT(key) DO UPDATE SET value='0'")
        .execute(&state.db).await.unwrap();
    assert!(
        matches!(pair_mesh_device(State(state.clone()),alice.auth(),Json(alice.request())).await,
        Err(e) if e.status()==StatusCode::FORBIDDEN)
    );
    done(state, path).await;
}

#[tokio::test]
async fn own_text_is_admitted_once_and_only_after_tag_and_scope_checks() {
    let (mut state, path) = temp_state("mesh_uplink").await;
    state.clock = crate::clock::Clock::fixed(EPOCH_UNIX as i64 + 100 * 86400 + 3600);
    let alice = Client::new(&state, "alice", "tablet").await;
    let other = Client::new(&state, "alice", "phone").await;
    let paired = alice.pair(&state).await;
    let scope = &paired.scopes[0];
    assert!(scope.send);
    assert_eq!(scope.roots.len(), 8);
    assert_eq!(scope.members.pairings.len(), 1);
    let at = state.clock.unix();
    let packet = alice.frame(&state, &paired, 9, at);
    assert!(
        matches!(other.post(&state,paired.id,&[&packet]).await,Err(e) if e.status()==StatusCode::NOT_FOUND)
    );
    let mut forged = packet.clone();
    *forged.last_mut().unwrap() ^= 1;
    let future = alice.frame(&state, &paired, 10, at + 11 * 60);
    let results = alice
        .post(&state, paired.id, &[&forged, &future, &packet, &packet])
        .await
        .unwrap();
    assert_eq!(
        results.iter().map(|r| r.status).collect::<Vec<_>>(),
        ["forged", "future", "accepted", "duplicate"]
    );
    assert_eq!(results[2].message_id, results[3].message_id);
    let id = results[2].message_id.unwrap();
    let author: String = sqlx::query_scalar(
        "SELECT m.author FROM messages m JOIN mesh_frames f ON f.message_id=m.id WHERE m.id=$1",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(author, "alice");
    let refreshed = alice.pair(&state).await;
    assert_eq!(refreshed.scopes[0].pairing, scope.pairing);
    assert_eq!(refreshed.scopes[0].roots[0].floor, Some(9));
    sqlx::query("UPDATE channels SET member_posts=0 WHERE server='rchat'")
        .execute(&state.db)
        .await
        .unwrap();
    let denied = alice.frame(&state, &paired, 11, at);
    assert_eq!(
        alice.post(&state, paired.id, &[&denied]).await.unwrap()[0].status,
        "not_ours"
    );
    assert!(!alice.pair(&state).await.scopes[0].send);
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mesh_frames")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(n, 1);
    done(state, path).await;
}

#[tokio::test]
async fn self_unpair_preserves_root_exposure_until_membership_ends() {
    let (state, path) = temp_state("mesh_leave").await;
    let alice = Client::new(&state, "alice", "tablet").await;
    let bob = Client::new(&state, "bob", "phone").await;
    let original = alice.pair(&state).await;
    let old = original.scopes[0].roots[0].row;
    let paired = bob.pair(&state).await;
    assert_eq!(paired.scopes[0].members.pairings.len(), 2);
    assert_eq!(paired.scopes[0].roots[0].row, old);
    let _ = unpair_mesh_device(State(state.clone()), alice.auth(), Path(original.id))
        .await
        .unwrap();
    assert_eq!(bob.pair(&state).await.scopes[0].roots[0].row, old);
    sqlx::query("DELETE FROM members WHERE username='alice' AND server='rchat'")
        .execute(&state.db)
        .await
        .unwrap();
    add_member(&state.db, "rchat", "alice", 0, 0, 2).await;
    let fresh = bob.pair(&state).await;
    assert_ne!(fresh.scopes[0].roots[0].row, old);
    let packet = bob.frame(&state, &paired, 1, state.clock.unix());
    assert_eq!(
        bob.post(&state, paired.id, &[&packet]).await.unwrap()[0].status,
        "accepted"
    );
    done(state, path).await;
}

#[tokio::test]
async fn another_session_revoking_a_device_replaces_its_roots() {
    let (state, path) = temp_state("mesh_revoke").await;
    let alice = Client::new(&state, "alice", "tablet").await;
    let other = Client::new(&state, "alice", "phone").await;
    let original = alice.pair(&state).await;
    let _ = unpair_mesh_device(State(state.clone()), other.auth(), Path(original.id))
        .await
        .unwrap();
    let paired = other.pair(&state).await;
    assert_ne!(
        paired.scopes[0].roots[0].row,
        original.scopes[0].roots[0].row
    );
    assert_ne!(paired.scopes[0].pairing, original.scopes[0].pairing);
    done(state, path).await;
}

#[tokio::test]
async fn a_block_or_end_to_end_encryption_closes_the_dm_gate() {
    let (state, path) = temp_state("mesh_dm").await;
    let mut alice = Client::new(&state, "alice", "tablet").await;
    let _ = session(&state, "bob", "phone").await;
    let id: i64 =
        sqlx::query_scalar("INSERT INTO dms(user_a,user_b) VALUES('alice','bob') RETURNING id")
            .fetch_one(&state.db)
            .await
            .unwrap();
    alice.scope = format!("d{id}");
    let paired = alice.pair(&state).await;
    let packet = alice.frame(&state, &paired, 11, state.clock.unix());
    sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES('bob','alice',1)")
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(
        alice.post(&state, paired.id, &[&packet]).await.unwrap()[0].status,
        "not_ours"
    );
    sqlx::query("DELETE FROM blocks WHERE blocker='bob' AND blocked='alice'")
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO e2ee_spaces(id,dm_id,generation,state,created_by,created_at,updated_at) VALUES('private',$1,1,'on','alice',1,1)")
        .bind(id).execute(&state.db).await.unwrap();
    assert_eq!(
        alice.post(&state, paired.id, &[&packet]).await.unwrap()[0].status,
        "not_ours"
    );
    done(state, path).await;
}

#[tokio::test]
async fn replay_and_burst_refusals_do_not_commit_a_second_message() {
    let (mut state, path) = temp_state("mesh_rates").await;
    state.clock = crate::clock::Clock::fixed(EPOCH_UNIX as i64 + 100 * 86400 + 3600);
    let alice = Client::new(&state, "alice", "tablet").await;
    let paired = alice.pair(&state).await;
    let now = state.clock.unix();
    let first = alice.frame(&state, &paired, 1, now);
    let frames = [first.as_slice()];
    let (a, b) = tokio::join!(
        Box::pin(alice.post(&state, paired.id, &frames)),
        Box::pin(alice.post(&state, paired.id, &frames)),
    );
    let mut statuses = [a.unwrap()[0].status, b.unwrap()[0].status];
    statuses.sort();
    assert_eq!(statuses, ["accepted", "duplicate"]);
    let second = alice.frame(&state, &paired, 2, now);
    let third = alice.frame(&state, &paired, 3, now);
    let results = alice
        .post(&state, paired.id, &[&second, &third])
        .await
        .unwrap();
    assert_eq!(results[0].status, "accepted");
    assert_eq!(results[1].status, "over_burst");
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE author='alice'")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(alice.pair(&state).await.scopes[0].roots[0].floor, Some(2));
    state.clock.advance(11 * 60);
    assert_eq!(
        alice.post(&state, paired.id, &[&third]).await.unwrap()[0].status,
        "accepted"
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_server_switch_requires_management_and_revokes_existing_pairings() {
    let (state, path) = temp_state("mesh_policy").await;
    let alice = Client::new(&state, "alice", "tablet").await;
    let bob = Client::new(&state, "bob", "phone").await;
    let paired = alice.pair(&state).await;
    let scope = alice.scope.clone();
    assert!(matches!(
        mesh_pairings(State(state.clone()),bob.auth(),Path(scope.clone()),Query(Page{after:None})).await,
        Err(e) if e.status()==StatusCode::NOT_FOUND
    ));
    let set = async |by: &Client, enabled| {
        set_server_mesh(
            State(state.clone()),
            by.auth(),
            Path("rchat".to_owned()),
            Json(ServerMesh { enabled }),
        )
        .await
    };
    assert!(matches!(set(&bob,false).await,Err(e) if e.status()==StatusCode::FORBIDDEN));
    sqlx::query("UPDATE members SET is_admin=1 WHERE server='rchat' AND username='bob'")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(!set(&bob, false).await.unwrap().0.enabled);
    assert!(
        matches!(pair_mesh_device(State(state.clone()),alice.auth(),Json(alice.request())).await,
        Err(e) if e.status()==StatusCode::NOT_FOUND)
    );
    assert!(set(&bob, true).await.unwrap().0.enabled);
    let packet = alice.frame(&state, &paired, 2, state.clock.unix());
    assert_eq!(
        alice.post(&state, paired.id, &[&packet]).await.unwrap()[0].status,
        "not_ours"
    );
    let fresh = alice.pair(&state).await;
    assert_ne!(fresh.scopes[0].pairing, paired.scopes[0].pairing);
    assert_ne!(fresh.scopes[0].roots[0].row, paired.scopes[0].roots[0].row);
    done(state, path).await;
}

#[tokio::test]
async fn lost_read_permission_rotates_keys_and_stops_delivery() {
    let (state, path) = temp_state("mesh_read_loss").await;
    let alice = Client::new(&state, "alice", "tablet").await;
    let bob = Client::new(&state, "bob", "phone").await;
    let paired = alice.pair(&state).await;
    let previous = bob.pair(&state).await;
    let packet = alice.frame(&state, &paired, 1, state.clock.unix());
    let id: i64 = alice.scope[1..].parse().unwrap();
    sqlx::query("INSERT INTO channel_perms(channel_id,subject,deny) VALUES($1,'u:alice',$2)")
        .bind(id)
        .bind(rchat_perms::masks::VIEW as i64)
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(
        alice.post(&state, paired.id, &[&packet]).await.unwrap()[0].status,
        "not_ours"
    );
    let refreshed = bob.pair(&state).await;
    assert_ne!(
        refreshed.scopes[0].roots[0].row,
        previous.scopes[0].roots[0].row
    );
    assert_eq!(refreshed.scopes[0].members.pairings.len(), 1);
    done(state, path).await;
}

#[tokio::test]
async fn a_secrets_rotation_keeps_the_instance_device_and_day_keys_usable() {
    use crate::crypt::Purpose;
    for (mut state, temp) in crate::api::test_util::each_db_keyed("mesh_rotation").await {
        state.clock = crate::clock::Clock::fixed(state.clock.unix());
        let alice = Client::new(&state, "alice", "tablet").await;
        let paired = alice.pair(&state).await;
        let packet = alice.frame(&state, &paired, 99, state.clock.unix());
        let ring = db::ring(&state.db);
        let (old, _) = ring
            .data_key(&state.db, Purpose::Secrets)
            .await
            .unwrap()
            .unwrap();
        let (current, _) = ring
            .rotate(&state.db, Purpose::Secrets)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(old, current);
        let mut cursor = String::new();
        let mut moved = 0;
        loop {
            let tally = reseal(&state.db, &[old], &cursor).await.unwrap();
            assert_eq!((tally.left, tally.lost), (0, 0));
            moved += tally.moved;
            let Some(next) = tally.next else { break };
            cursor = next;
        }
        assert_eq!(moved, paired.scopes[0].roots.len() as u64 + 2);
        let records: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT seed_wrapped FROM mesh_instance_key
         UNION ALL SELECT key_wrapped FROM mesh_devices
         UNION ALL SELECT root_wrapped FROM mesh_day_roots",
        )
        .fetch_all(&state.db)
        .await
        .unwrap();
        assert_eq!(records.len() as u64, moved);
        for record in records {
            assert_eq!(crate::crypt::header(&record).unwrap().key_id, current);
        }
        drop(ring);
        let state =
            crate::infrastructure::tests::reopen_keyed(state, &temp, &Default::default()).await;
        assert_eq!(
            alice.pair(&state).await.scopes[0].roots[0].row,
            paired.scopes[0].roots[0].row
        );
        assert_eq!(
            alice.post(&state, paired.id, &[&packet]).await.unwrap()[0].status,
            "accepted"
        );
        let refreshed = alice.pair(&state).await;
        assert_eq!(refreshed.scopes[0].roots[0].floor, Some(99));
        assert_eq!(
            alice.post(&state, paired.id, &[&packet]).await.unwrap()[0].status,
            "duplicate"
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn maintenance_expires_old_devices_and_traffic_even_after_mesh_is_disabled() {
    let (mut state, path) = temp_state("mesh_maintenance").await;
    state.clock = crate::clock::Clock::fixed(EPOCH_UNIX as i64 + 100 * 86400 + 3600);
    let alice = Client::new(&state, "alice", "tablet").await;
    let paired = alice.pair(&state).await;
    let frame = alice.frame(&state, &paired, 1, state.clock.unix());
    let accepted = alice.post(&state, paired.id, &[&frame]).await.unwrap();
    assert_eq!(accepted[0].status, "accepted");
    let message_id = accepted[0].message_id.unwrap();
    sqlx::query("INSERT INTO settings(key,value) VALUES('mesh','0') ON CONFLICT(key) DO UPDATE SET value='0'")
        .execute(&state.db).await.unwrap();
    state.clock.advance(40 * 86400);
    expire(&state).await.unwrap();
    let remaining: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM mesh_devices) + (SELECT COUNT(*) FROM mesh_scopes)
              + (SELECT COUNT(*) FROM mesh_day_roots) + (SELECT COUNT(*) FROM mesh_roots_held)
              + (SELECT COUNT(*) FROM mesh_uploads) + (SELECT COUNT(*) FROM mesh_frames)
              + (SELECT COUNT(*) FROM mesh_id_index)",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(remaining, 0);
    let still_sent: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE id=$1")
        .bind(message_id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(still_sent, 1);
    done(state, path).await;
}
