//! Only the in-process policy, message writer and frame codec. No node is opened.
use super::*;
use crate::api::{
    messages::{self, SendReq, SendTo},
    reauth::Session,
    test_util::{add_member, done, temp_state},
};
use crate::db::{self, NewUser};
use crate::infrastructure::mesh::{
    MeshPair, MeshUpload, mesh_devices, mesh_uplink, pair_mesh_device,
};
use rchat_crypto::kem::EncapsulationKey;
use rchat_mesh::airtime::PRESETS;
use rchat_mesh::body::{Message, Prepared};
use rchat_mesh::keys::{KeyId, Reader, Scope};
use rchat_mesh::roots::{Pairing, Wrapped};
use rchat_mesh::seal::{Advance, Authority, Node, Refused, Send, Store};

const NODE: u32 = 3000;
const PRESET: Preset = PRESETS[5];

struct Counter(u64);

impl Store for Counter {
    fn reserve(
        &mut self,
        _: KeyId,
        update: impl FnOnce(Option<u64>, Option<u64>) -> Result<Advance, Refused>,
    ) -> Result<Advance, Refused> {
        update(Some(self.0), None)
    }
}

struct Paired {
    session: Session,
    channel: i64,
    id: i64,
    key: DeviceKey,
    pairing: Pairing,
    scope: Scope,
    reader: Reader,
}

async fn account(state: &AppState, username: &str) -> User {
    NewUser::plain(username).add(&state.db).await;
    add_member(&state.db, "rchat", username, 0, 0, 1).await;
    db::get_user(&state.db, username).await.unwrap().unwrap()
}

impl Paired {
    async fn new(state: &AppState) -> Self {
        let session = Session {
            user: account(state, "alice").await,
            token: "test-local-radio".into(),
            created_at: state.clock.unix(),
        };
        sqlx::query(
            "INSERT INTO tokens(token,username,created_at,last_used_at,session_id)
                     VALUES($1,'alice',$2,$2,'current-device')",
        )
        .bind(db::secret_key(&session.token))
        .bind(session.created_at)
        .execute(&state.db)
        .await
        .unwrap();
        let channel: i64 = sqlx::query_scalar(
            "SELECT id FROM channels WHERE server='rchat' AND kind='text' LIMIT 1",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        let auth = || AuthedSession(session.clone());
        let site = mesh_devices(State(state.clone()), auth()).await.unwrap().0;
        let public =
            EncapsulationKey::decode(&keys::decode(&site.kem_public, "kem").unwrap()).unwrap();
        let (key, cipher) = DeviceKey::pair(&public).unwrap();
        let scope = Scope::parse(&format!("c{channel}")).unwrap();
        let paired = pair_mesh_device(
            State(state.clone()),
            auth(),
            Json(MeshPair {
                device_id: "local-radio".into(),
                node_num: NODE,
                ciphertext: keys::encode(cipher),
                scopes: vec![scope.name().to_owned()],
            }),
        )
        .await
        .unwrap()
        .0;
        let pairing =
            keys::pairing(&keys::decode(&paired.scopes[0].pairing, "pairing").unwrap()).unwrap();
        let first = &paired.scopes[0].roots[0];
        let root = Wrapped {
            row: first.row as u64,
            day: first.day,
            wire: keys::decode(&first.wire, "wire").unwrap(),
        }
        .open(&key, &scope, &pairing)
        .unwrap();
        let reader = root
            .reader(route_of(&site.instance_id), &scope, &pairing, first.day)
            .unwrap();
        Self {
            session,
            channel,
            id: paired.id,
            key,
            pairing,
            scope,
            reader,
        }
    }

    fn frame(&self, state: &AppState, counter: u64) -> Vec<u8> {
        let msg = Message::Text {
            reply: None,
            text: "Radio check".into(),
        };
        let node = Node::connected(true, Some(false), PRESET.rate_secs).unwrap();
        let sender = Send {
            node: &node,
            reader: &self.reader,
            authority: Authority::Hosted(&self.key),
            highest_accepted: None,
            now_unix: state.clock.unix() as u64,
        };
        sender
            .seal(&Prepared::new(&msg, false).unwrap(), &mut Counter(counter))
            .unwrap()
    }

    async fn choose(&self, state: &AppState, enabled: bool) -> Result<MeshSettings, ApiError> {
        set_mesh_settings(
            State(state.clone()),
            AuthedSession(self.session.clone()),
            Json(MeshSetting {
                device: self.id,
                scope: self.scope.name().to_owned(),
                enabled,
            }),
        )
        .await
        .map(|Json(settings)| settings)
    }

    async fn online(&self, state: &AppState, author: &User, text: &str) {
        Box::pin(messages::send_to(
            state,
            author,
            SendTo::Channel(self.channel),
            SendReq::text(text.to_owned(), None),
            None,
        ))
        .await
        .unwrap();
    }

    fn open(&self, state: &AppState, bytes: &[u8]) -> String {
        let day = frame::split(bytes).unwrap().head.day();
        let reader = Reader::hosted(
            route_of(&state.instance.id),
            &self.key.downlink(day),
            &self.scope,
            &self.pairing,
            day,
        );
        assert!(self.reader.open(bytes).is_none());
        let Some(Message::Text { text, .. }) = reader.open(bytes) else {
            panic!("private downlink")
        };
        text
    }
}

#[tokio::test]
async fn verified_address_uses_the_same_replay_and_send_gates_as_the_app() {
    let (state, path) = temp_state("mesh_radio_ingress").await;
    let alice = Paired::new(&state).await;
    let packet = super::super::node::tests::via_node(NODE, &alice.frame(&state, 1)).await;
    assert_eq!(packet.from, NODE);
    let original = packet.frame;
    let mut forged = original.clone();
    *forged.last_mut().unwrap() ^= 1;
    assert_eq!(
        receive(&state, NODE + 1, &original).await.unwrap(),
        Uplink::NotOurs
    );
    assert_eq!(
        receive(&state, NODE, &forged).await.unwrap(),
        Uplink::Forged
    );
    assert_eq!(
        receive(&state, NODE, &original).await.unwrap(),
        Uplink::Accepted
    );
    let receipt = mesh_uplink(
        State(state.clone()),
        AuthedSession(alice.session.clone()),
        Json(MeshUpload {
            device: alice.id,
            frames: vec![keys::encode(&original)],
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(receipt.results[0].status, "duplicate");
    sqlx::query("UPDATE channels SET member_posts=0 WHERE id=$1")
        .bind(alice.channel)
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(
        receive(&state, NODE, &alice.frame(&state, 2))
            .await
            .unwrap(),
        Uplink::NotOurs
    );
    let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mesh_frames")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(messages, 1);
    done(state, path).await;
}

#[tokio::test]
async fn downlink_requires_both_consents_and_a_new_verified_contact() {
    let (mut state, path) = temp_state("mesh_radio_consents").await;
    state.clock = crate::clock::Clock::fixed(state.clock.unix());
    let alice = Paired::new(&state).await;
    let bob = account(&state, "bob").await;
    assert!(matches!(alice.choose(&state,true).await,Err(e) if e.status()==StatusCode::FORBIDDEN));
    state.mesh_downlink = true;
    let before = alice.frame(&state, 1);
    assert_eq!(
        receive(&state, NODE, &before).await.unwrap(),
        Uplink::Accepted
    );
    alice.online(&state, &bob, "before opting in").await;
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    let chosen = alice.choose(&state, true).await.unwrap();
    assert_eq!(chosen.device, Some(alice.id));
    assert_eq!(chosen.scopes, [alice.scope.name()]);
    let mut other = alice.session.clone();
    other.token = "other-session".to_string();
    sqlx::query("INSERT INTO tokens(token,username,created_at,last_used_at,session_id) VALUES($1,'alice',$2,$2,'other-device')")
        .bind(db::secret_key(&other.token))
        .bind(other.created_at)
        .execute(&state.db)
        .await
        .unwrap();
    let Json(list) = mesh_settings(State(state.clone()), AuthedSession(other.clone()))
        .await
        .unwrap();
    assert!(list.device.is_none() && list.scopes.is_empty());
    let disable = MeshSetting {
        device: alice.id,
        scope: alice.scope.name().to_string(),
        enabled: false,
    };
    assert!(
        matches!(set_mesh_settings(State(state.clone()),AuthedSession(other),Json(disable)).await,
        Err(e) if e.status() == StatusCode::NOT_FOUND)
    );
    assert_eq!(
        receive(&state, NODE, &before).await.unwrap(),
        Uplink::Duplicate
    );
    alice.online(&state, &bob, "before contact").await;
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    assert_eq!(
        receive(&state, NODE, &alice.frame(&state, 2))
            .await
            .unwrap(),
        Uplink::Accepted
    );
    alice.online(&state, &bob, "answer one").await;
    let first = next_downlink(&state, PRESET).await.unwrap().unwrap();
    let delivered = super::super::node::tests::via_node(NODE + 1, &first).await;
    assert_eq!(alice.open(&state, &delivered.frame), "answer one");
    assert_eq!(
        receive(&state, NODE, &first).await.unwrap(),
        Uplink::NotOurs
    );
    alice.online(&state, &bob, "answer two").await;
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    state.clock.advance(120);
    let second = next_downlink(&state, PRESET).await.unwrap().unwrap();
    assert_eq!(alice.open(&state, &second), "answer two");
    assert_eq!(
        frame::split(&first).unwrap().head.counter + 1,
        frame::split(&second).unwrap().head.counter
    );
    alice.online(&state, &bob, "wrong receiver").await;
    state.clock.advance(120);
    sqlx::query("UPDATE mesh_radio_choices SET receiver=$1")
        .bind(LOCAL.0.map(|byte| !byte).to_vec())
        .execute(&state.db)
        .await
        .unwrap();
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    state.clock.advance(HEARD_SECS);
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    let expired: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM mesh_radio_choices WHERE heard_until<>0 OR receiver IS NOT NULL",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(expired, 0);
    assert!(alice.choose(&state, false).await.unwrap().scopes.is_empty());
    alice.online(&state, &bob, "after opting out").await;
    state.clock.advance(120);
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    done(state, path).await;
}

#[tokio::test]
async fn permission_loss_and_sign_out_stop_queued_delivery() {
    let (mut state, path) = temp_state("mesh_radio_revocation").await;
    state.mesh_downlink = true;
    let alice = Paired::new(&state).await;
    let bob = account(&state, "bob").await;
    alice.choose(&state, true).await.unwrap();
    assert_eq!(
        receive(&state, NODE, &alice.frame(&state, 1))
            .await
            .unwrap(),
        Uplink::Accepted
    );
    alice.online(&state, &bob, "private").await;
    sqlx::query("INSERT INTO channel_perms(channel_id,subject,deny) VALUES($1,'u:alice',$2)")
        .bind(alice.channel)
        .bind(rchat_perms::masks::VIEW as i64)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    sqlx::query("DELETE FROM channel_perms WHERE channel_id=$1 AND subject='u:alice'")
        .bind(alice.channel)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    let Json(settings) = mesh_settings(State(state.clone()), AuthedSession(alice.session.clone()))
        .await
        .unwrap();
    assert!(settings.scopes.is_empty());
    alice.choose(&state, true).await.unwrap();
    assert_eq!(
        receive(&state, NODE, &alice.frame(&state, 2))
            .await
            .unwrap(),
        Uplink::Accepted
    );
    alice.online(&state, &bob, "later").await;
    sqlx::query("DELETE FROM tokens WHERE username='alice'")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    assert_eq!(
        receive(&state, NODE, &alice.frame(&state, 3))
            .await
            .unwrap(),
        Uplink::NotOurs
    );
    done(state, path).await;
}

#[tokio::test]
async fn the_node_airtime_budget_is_shared_and_never_reset_by_an_older_clock() {
    let (state, path) = temp_state("mesh_radio_budget").await;
    let mut conn = state.db.acquire().await.unwrap();
    assert!(
        charge(&mut conn, "airtime", 42, AIRTIME_MS, AIRTIME_MS)
            .await
            .unwrap()
    );
    assert!(
        !charge(&mut conn, "airtime", 42, 1, AIRTIME_MS)
            .await
            .unwrap()
    );
    assert!(
        !charge(&mut conn, "airtime", 41, 1, AIRTIME_MS)
            .await
            .unwrap()
    );
    assert!(
        charge(&mut conn, "airtime", 43, 1, AIRTIME_MS)
            .await
            .unwrap()
    );
    drop(conn);
    done(state, path).await;
}

#[tokio::test]
async fn mqtt_and_local_radio_share_replay_checks_but_not_return_paths() {
    use super::super::broker::via_mqtt;
    let (mut state, path) = temp_state("mesh_mqtt_delivery").await;
    state.mesh_downlink = true;
    let alice = Paired::new(&state).await;
    let bob = account(&state, "bob").await;
    alice.choose(&state, true).await.unwrap();
    let receiver = Gateway(LOCAL.0.map(|byte| !byte));
    let frame = alice.frame(&state, 7);
    assert_eq!(
        via_mqtt(&state, NODE, frame.clone(), receiver).await,
        Uplink::Accepted
    );
    assert_eq!(
        receive(&state, NODE, &frame).await.unwrap(),
        Uplink::Duplicate
    );
    alice
        .online(&state, &bob, "only the selected gateway")
        .await;
    assert!(next_downlink(&state, PRESET).await.unwrap().is_none());
    let bytes = next_on(&state, PRESET, receiver).await.unwrap().unwrap();
    assert_eq!(alice.open(&state, &bytes), "only the selected gateway");
    done(state, path).await;
}
