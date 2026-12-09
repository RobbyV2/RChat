use std::future::Future;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_crypto::kem::DecapsulationKey;
use rchat_crypto::sig::SigningKey;
use rchat_e2ee::client::Device as MlsDevice;
use rchat_e2ee::codec::{
    Identity, Kind, account_bytes, bind_bytes, cert_bytes, replace_bytes, rotate_bytes,
};
use rchat_e2ee::profile::KEY_SUITE;
use serde_json::{Value, json};

use super::devices::*;
use crate::api::reauth::{Purpose, Session};
use crate::api::test_util::{done, pg_done, pg_state, temp_state};
use crate::api::{ApiError, Authed};
use crate::clock::Clock;
use crate::db::{NewUser, get_user};
use crate::limits::Limits;
use crate::state::AppState;
use crate::ws::WsEvent;

pub(super) type Refused = (StatusCode, String);

pub(super) fn refused<T>(res: Result<T, ApiError>) -> Option<Refused> {
    res.err().map(|e| (e.status(), e.error().to_string()))
}

pub(super) fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// KeyPackage lifetimes are checked against the system clock, so tests run at its time.
pub(super) fn now() -> i64 {
    Clock::system().unix()
}

pub(super) async fn each_db<F, Fut>(tag: &str, test: F)
where
    F: Fn(AppState) -> Fut,
    Fut: Future<Output = ()>,
{
    let (state, path) = temp_state(tag).await;
    test(state.clone().with_clock(Clock::fixed(now()))).await;
    done(state, path).await;
    if let Some((state, pg)) = pg_state(tag).await {
        test(state.clone().with_clock(Clock::fixed(now()))).await;
        pg_done(state, pg).await;
    }
}

pub(super) async fn state_of(tag: &str) -> (AppState, std::path::PathBuf) {
    let (state, path) = temp_state(tag).await;
    (state.with_clock(Clock::fixed(now())), path)
}

pub(super) async fn user(state: &AppState, name: &str) {
    NewUser::plain(name).hash("!").at(1).add(&state.db).await;
}

pub(super) fn session(state: &AppState, name: &str, token: &str, age: i64) -> Session {
    let mut user = crate::api::test_util::mem_user(name, false);
    user.password_hash = "!".to_string();
    Session {
        user,
        token: token.to_string(),
        created_at: state.clock.unix() - age,
    }
}

/// An account identity key.
pub(super) struct Aek(SigningKey);

impl Aek {
    pub(super) fn new(seed: u8) -> Aek {
        Aek(SigningKey::from_seed(KEY_SUITE, &[seed; 32]))
    }

    fn public(&self) -> String {
        b64(&self.public_bytes())
    }

    pub(super) fn public_bytes(&self) -> Vec<u8> {
        self.0.verifying_key().encode()
    }

    pub(super) fn sign(&self, msg: &[u8]) -> String {
        b64(&self.0.sign(msg).encode())
    }

    fn record(&self, name: &str, at: i64) -> Value {
        json!({"approved_only": false, "at": at, "sig": self.sign(&account_bytes(name, false, at as u64).expect("bytes"))})
    }

    pub(super) fn cert(&self, name: &str, device: &Dev, seq: i64) -> Value {
        let issued_at = 5;
        let bytes = cert_bytes(
            Kind::Device,
            name,
            &device.id,
            &device.mls.signature_pub(),
            &device.history,
            issued_at,
            seq as u32,
        )
        .expect("bytes");
        json!({"issued_at": issued_at, "identity_seq": seq, "sig": self.sign(&bytes)})
    }
}

/// A device: its MLS keys and history key.
pub(super) struct Dev {
    pub(super) id: String,
    pub(super) mls: MlsDevice,
    /// The history key, with its suite id.
    history: Vec<u8>,
}

impl Dev {
    pub(super) fn new(name: &str, n: u8) -> Dev {
        let id = format!("{n:02x}").repeat(16);
        let identity = Identity {
            kind: Kind::Device,
            username: name.to_string(),
            device_id: id.clone(),
        };
        Dev {
            id,
            mls: MlsDevice::new(identity, None).expect("device"),
            history: DecapsulationKey::from_seed(KEY_SUITE, &[n; 32])
                .encapsulation_key()
                .encode(),
        }
    }

    pub(super) fn packages(
        &mut self,
        n: usize,
        last_resort: bool,
        at: i64,
        days: u32,
    ) -> Vec<String> {
        self.mls
            .key_packages(n, last_resort, at as u64, days)
            .expect("packages")
            .iter()
            .map(|kp| b64(kp))
            .collect()
    }

    fn signature_pub(&self) -> String {
        b64(&self.mls.signature_pub())
    }

    pub(super) fn body(&mut self, at: i64, cert: Option<Value>) -> Value {
        json!({
            "device_id": self.id,
            "signature_pub": self.signature_pub(),
            "history_pub": b64(&self.history),
            "label": " Laptop ",
            "keypackages": self.packages(2, false, at, 56),
            "last_resort": self.packages(1, true, at, 56)[0],
            "cert": cert,
        })
    }
}

pub(super) async fn set_identity(
    state: &AppState,
    session: Session,
    aek: &Aek,
    extra: Value,
) -> Result<IdentityOut, ApiError> {
    let name = session.user.username.clone();
    let mut body = json!({
        "identity_pub": aek.public(),
        "account": aek.record(&name, 10),
        "reauth": {"fresh_session": true},
    });
    if let (Value::Object(body), Value::Object(extra)) = (&mut body, extra) {
        body.extend(extra);
    }
    put_identity(
        State(state.clone()),
        super::E2eeOn(()),
        crate::api::reauth::AuthedSession(session),
        Json(serde_json::from_value(body).expect("body")),
    )
    .await
    .map(|Json(out)| out)
}

pub(super) async fn register(
    state: &AppState,
    session: Session,
    body: Value,
) -> Result<Device, ApiError> {
    register_device(
        State(state.clone()),
        super::E2eeOn(()),
        crate::api::reauth::AuthedSession(session),
        Json(serde_json::from_value(body).expect("body")),
    )
    .await
    .map(|Json(out)| out.device)
}

fn events(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> Vec<WsEvent> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

#[tokio::test]
async fn first_identity_needs_reauth_and_one_wins() {
    each_db("e2ee_first_identity", async |state: AppState| {
        user(&state, "alice").await;
        let aek = Aek::new(1);
        let body = |reauth: Value| {
            json!({"identity_pub": aek.public(), "account": aek.record("alice", 10), "reauth": reauth})
        };
        let call = |s: Session, b: Value| {
            let state = state.clone();
            async move {
                put_identity(
                    State(state),
                    super::E2eeOn(()),
                    crate::api::reauth::AuthedSession(s),
                    Json(serde_json::from_value(b).expect("body")),
                )
                .await
            }
        };
        let none = call(session(&state, "alice", "t1", 0), body(json!({}))).await;
        assert_eq!(refused(none).map(|r| r.0), Some(StatusCode::BAD_REQUEST));
        let stale = call(
            session(&state, "alice", "t1", 3_600),
            body(json!({"fresh_session": true})),
        )
        .await;
        assert_eq!(
            refused(stale),
            Some((
                StatusCode::UNAUTHORIZED,
                "Confirm with your password".to_string()
            ))
        );
        let other = Aek::new(2);
        let (a, b) = tokio::join!(
            set_identity(&state, session(&state, "alice", "t1", 0), &aek, json!({})),
            set_identity(&state, session(&state, "alice", "t2", 0), &other, json!({})),
        );
        let outcomes = [
            a.as_ref().map(|o| o.identity_seq).map_err(|e| e.status()),
            b.as_ref().map(|o| o.identity_seq).map_err(|e| e.status()),
        ];
        assert!(outcomes.contains(&Ok(1)), "{outcomes:?}");
        assert!(outcomes.contains(&Err(StatusCode::CONFLICT)), "{outcomes:?}");
        let rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_accounts WHERE username = 'alice'")
                .fetch_one(&state.db)
                .await
                .expect("count");
        assert_eq!(rows, 1);
        let again = set_identity(&state, session(&state, "alice", "t3", 0), &aek, json!({})).await;
        assert_eq!(
            refused(again),
            Some((
                StatusCode::CONFLICT,
                "Identity changed. Try again.".to_string()
            ))
        );
    })
    .await;
}

#[tokio::test]
async fn registration_rotation_and_recertification() {
    let (state, path) = state_of("e2ee_rotation").await;
    let t = state.clock.unix();
    user(&state, "alice").await;
    let k1 = Aek::new(1);
    set_identity(&state, session(&state, "alice", "t1", 0), &k1, json!({}))
        .await
        .expect("first key");
    let mut d1 = Dev::new("alice", 1);
    let cert = k1.cert("alice", &d1, 1);
    let mut rx = state.hub.subscribe();
    let first = register(
        &state,
        session(&state, "alice", "t1", 0),
        d1.body(t, Some(cert)),
    )
    .await
    .expect("first device");
    assert_eq!(
        (first.state.as_str(), first.label.as_deref()),
        ("active", Some("Laptop"))
    );
    assert!(events(&mut rx).iter().any(|e| matches!(e,
        WsEvent::E2eeDevice { username, device_id, state, .. }
            if username == "alice" && *device_id == d1.id && state == "active")));
    let again = register(
        &state,
        session(&state, "alice", "t1", 0),
        Dev::new("alice", 9).body(t, None),
    )
    .await;
    assert_eq!(
        refused(again),
        Some((
            StatusCode::CONFLICT,
            "Device already registered".to_string()
        ))
    );
    let mut d2 = Dev::new("alice", 2);
    let certified = d2.body(t, Some(k1.cert("alice", &d2, 1)));
    assert_eq!(
        refused(register(&state, session(&state, "alice", "t2", 0), certified).await),
        Some((
            StatusCode::BAD_REQUEST,
            "Approve this device from one of your devices".to_string()
        ))
    );
    let second = register(&state, session(&state, "alice", "t2", 0), d2.body(t, None))
        .await
        .expect("second device");
    assert_eq!(second.state, "pending");

    let k2 = Aek::new(2);
    let sig =
        k1.sign(&rotate_bytes("alice", &k1.public_bytes(), &k2.public_bytes(), 2).expect("bytes"));
    let certs = json!([
        {"device_id": d1.id, "cert": k2.cert("alice", &d1, 2)},
        {"device_id": d2.id, "cert": k2.cert("alice", &d2, 2)},
    ]);
    let stale = set_identity(
        &state,
        session(&state, "alice", "t1", 0),
        &k2,
        json!({"rotation": {"old_pub": k2.public()}, "certs": certs}),
    )
    .await;
    assert_eq!(refused(stale).map(|r| r.0), Some(StatusCode::CONFLICT));
    let forged = set_identity(
        &state,
        session(&state, "alice", "t1", 0),
        &k2,
        json!({"rotation": {"old_pub": k1.public(), "sig": k2.sign(b"x")}}),
    )
    .await;
    assert_eq!(refused(forged).map(|r| r.0), Some(StatusCode::BAD_REQUEST));
    let rotated = set_identity(
        &state,
        session(&state, "alice", "t1", 0),
        &k2,
        json!({"rotation": {"old_pub": k1.public(), "sig": sig}, "certs": certs}),
    )
    .await
    .expect("rotated");
    assert_eq!(rotated.identity_seq, 2);
    assert!(events(&mut rx).iter().any(|e| matches!(e,
        WsEvent::E2eeIdentity { username, identity_seq: 2, .. } if username == "alice")));
    let seqs: Vec<(i64, Option<String>)> = sqlx::query_as(
        "SELECT seq, device_id FROM e2ee_identity_rotations WHERE username = 'alice' ORDER BY seq",
    )
    .fetch_all(&state.db)
    .await
    .expect("rotations");
    assert_eq!(seqs, [(1, None), (2, Some(d1.id.clone()))]);
    let Json(me) = get_me(
        State(state.clone()),
        super::E2eeOn(()),
        crate::api::reauth::AuthedSession(session(&state, "alice", "t2", 0)),
    )
    .await
    .expect("me");
    assert_eq!(
        (
            me.account.as_ref().map(|a| a.identity_seq),
            me.device.as_ref().map(|d| (d.id.clone(), d.state.clone()))
        ),
        (Some(2), Some((d2.id.clone(), "pending".to_string())))
    );

    let mut d3 = Dev::new("alice", 3);
    let base = d3.body(t, None);
    let replace = |sig: String| {
        let mut body = base.clone();
        body["replaces"] = json!({"device_id": d2.id, "sig": sig});
        body
    };
    let wrong = replace(k2.sign(b"not the device"));
    assert_eq!(
        refused(register(&state, session(&state, "alice", "t3", 0), wrong).await),
        Some((
            StatusCode::BAD_REQUEST,
            "That signature doesn't verify".to_string()
        ))
    );
    let signed = b64(&d2
        .mls
        .sign(&replace_bytes("alice", &d2.id, &d3.id).expect("bytes")));
    register(&state, session(&state, "alice", "t3", 0), replace(signed))
        .await
        .expect("replaced");
    let old: (String, Option<String>) =
        sqlx::query_as("SELECT state, revoked_reason FROM e2ee_devices WHERE id = $1")
            .bind(&d2.id)
            .fetch_one(&state.db)
            .await
            .expect("old");
    assert_eq!(old, ("revoked".to_string(), Some("replaced".to_string())));
    done(state, path).await;
}

#[tokio::test]
async fn device_changes_and_the_device_cap_are_paced() {
    let (state, path) = state_of("e2ee_device_pace").await;
    let state = state.with_limits(Arc::new(Limits {
        e2ee_device_changes_per_day: 2,
        e2ee_devices_per_account: 1,
        ..Limits::default()
    }));
    let t = state.clock.unix();
    user(&state, "dora").await;
    register(
        &state,
        session(&state, "dora", "t1", 0),
        Dev::new("dora", 1).body(t, None),
    )
    .await
    .expect("first");
    assert_eq!(
        refused(
            register(
                &state,
                session(&state, "dora", "t2", 0),
                Dev::new("dora", 2).body(t, None)
            )
            .await
        ),
        Some((StatusCode::BAD_REQUEST, "Too many devices".to_string()))
    );
    assert_eq!(
        refused(
            register(
                &state,
                session(&state, "dora", "t3", 0),
                Dev::new("dora", 3).body(t, None)
            )
            .await
        ),
        Some((
            StatusCode::TOO_MANY_REQUESTS,
            "Too many device changes today. Try again tomorrow.".to_string()
        ))
    );
    done(state, path).await;
}

#[tokio::test]
async fn binds_need_the_device_key_once_and_are_paced() {
    let (state, path) = state_of("e2ee_binds").await;
    let state = state.with_limits(Arc::new(Limits {
        e2ee_binds_per_day: 10,
        ..Limits::default()
    }));
    let t = state.clock.unix();
    user(&state, "erin").await;
    let mut dev = Dev::new("erin", 1);
    register(&state, session(&state, "erin", "old", 0), dev.body(t, None))
        .await
        .expect("device");
    let challenge = |token: &'static str| {
        let state = state.clone();
        let id = dev.id.clone();
        async move {
            bind_challenge(
                State(state.clone()),
                super::E2eeOn(()),
                crate::api::reauth::AuthedSession(session(&state, "erin", token, 0)),
                Path(id),
            )
            .await
            .expect("challenge")
            .0
            .nonce
        }
    };
    let bind_with = |token: &'static str, nonce: String, sig: String| {
        let state = state.clone();
        let id = dev.id.clone();
        async move {
            bind(
                State(state.clone()),
                super::E2eeOn(()),
                crate::api::reauth::AuthedSession(session(&state, "erin", token, 0)),
                Path(id),
                Json(BindReq { nonce, sig }),
            )
            .await
        }
    };
    let signed = |nonce: &str| {
        b64(&dev
            .mls
            .sign(&bind_bytes("erin", &dev.id, nonce).expect("bytes")))
    };
    let nonce = challenge("new").await;
    let other = Dev::new("erin", 2);
    let forged = b64(&other
        .mls
        .sign(&bind_bytes("erin", &dev.id, &nonce).expect("bytes")));
    assert_eq!(
        refused(bind_with("new", nonce.clone(), forged).await).map(|r| r.0),
        Some(StatusCode::BAD_REQUEST)
    );
    let nonce = challenge("new").await;
    let _ = bind_with("new", nonce.clone(), signed(&nonce))
        .await
        .expect("bound");
    assert_eq!(
        refused(bind_with("new", nonce.clone(), signed(&nonce)).await),
        Some((
            StatusCode::BAD_REQUEST,
            "That challenge expired. Try again.".to_string()
        ))
    );
    assert_eq!(
        super::device_of_token(&state.db, "new")
            .await
            .expect("read"),
        Some(dev.id.clone())
    );
    assert_eq!(
        super::device_of_token(&state.db, "old")
            .await
            .expect("read"),
        None
    );
    for _ in 1..10 {
        let nonce = challenge("new").await;
        let _ = bind_with("new", nonce.clone(), signed(&nonce))
            .await
            .expect("within the pace");
    }
    let nonce = challenge("new").await;
    assert_eq!(
        refused(bind_with("new", nonce.clone(), signed(&nonce)).await).map(|r| r.0),
        Some(StatusCode::TOO_MANY_REQUESTS)
    );
    done(state, path).await;
}

#[tokio::test]
async fn keypackages_are_checked_capped_and_warned_about() {
    let (state, path) = state_of("e2ee_keypackages").await;
    let t = state.clock.unix();
    user(&state, "finn").await;
    let mut dev = Dev::new("finn", 1);
    let mut body = dev.body(t, None);
    body["keypackages"] = json!(
        [
            dev.packages(15, false, t, 56),
            dev.packages(17, false, t, 20)
        ]
        .concat()
    );
    let mut rx = state.hub.subscribe();
    register(&state, session(&state, "finn", "t1", 0), body)
        .await
        .expect("device");
    assert!(events(&mut rx).iter().any(|e| matches!(e,
        WsEvent::E2eeKeypackagesLow { device_id, count: 15, username } if *device_id == dev.id && username == "finn")));
    let device_id = dev.id.clone();
    let upload = |packages: Vec<String>, last_resort: Option<String>| {
        let state = state.clone();
        let id = device_id.clone();
        async move {
            upload_keypackages(
                State(state.clone()),
                super::E2eeOn(()),
                crate::api::reauth::AuthedSession(session(&state, "finn", "t1", 0)),
                Path(id),
                Json(KeyPackagesUp {
                    keypackages: packages,
                    last_resort,
                }),
            )
            .await
            .map(|Json(c)| c.count)
        }
    };
    let bad = || {
        Some((
            StatusCode::BAD_REQUEST,
            "That KeyPackage isn't valid for this device".to_string(),
        ))
    };
    let mut stranger = Dev::new("finn", 2);
    assert_eq!(
        refused(upload(stranger.packages(1, false, t, 56), None).await),
        bad()
    );
    let as_last = dev.packages(1, true, t, 56);
    assert_eq!(refused(upload(as_last, None).await), bad());
    let not_last = dev.packages(1, false, t, 56).remove(0);
    assert_eq!(
        refused(upload(dev.packages(1, false, t, 56), Some(not_last)).await),
        bad()
    );
    assert_eq!(refused(upload(vec!["@@".to_string()], None).await), bad());
    let Json(me) = get_me(
        State(state.clone()),
        super::E2eeOn(()),
        crate::api::reauth::AuthedSession(session(&state, "finn", "t1", 0)),
    )
    .await
    .expect("me");
    let seen = me
        .device
        .map(|d| (d.keypackages, d.last_resort_at.is_some()));
    assert_eq!(seen, Some((15, true)), "aging KeyPackages aren't usable");
    assert_eq!(
        upload(dev.packages(17, false, t, 56), None)
            .await
            .expect("aging KeyPackages leave room"),
        49
    );
    assert_eq!(
        refused(upload(dev.packages(1, false, t, 56), None).await),
        Some((StatusCode::BAD_REQUEST, "Too many KeyPackages".to_string()))
    );
    sqlx::query("DELETE FROM e2ee_keypackages WHERE device_id = $1 AND last_resort = 0")
        .bind(&dev.id)
        .execute(&state.db)
        .await
        .expect("used up");
    let slow = dev.packages(2, false, t - 3 * 3_600, 56);
    assert_eq!(upload(slow, None).await.expect("a slow clock"), 2);
    let resorted = dev.packages(1, true, t, 56).remove(0);
    upload(dev.packages(1, false, t, 56), Some(resorted))
        .await
        .expect("new last resort");
    let last: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM e2ee_keypackages WHERE device_id = $1 AND last_resort = 1",
    )
    .bind(&dev.id)
    .fetch_one(&state.db)
    .await
    .expect("count");
    assert_eq!(last, 1);
    done(state, path).await;
}

#[tokio::test]
async fn the_directory_is_for_people_sharing_a_space() {
    let (state, path) = state_of("e2ee_directory").await;
    let t = state.clock.unix();
    for name in ["gina", "hal", "ivy"] {
        user(&state, name).await;
    }
    sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('gina', 'hal')")
        .execute(&state.db)
        .await
        .expect("dm");
    let aek = Aek::new(7);
    set_identity(&state, session(&state, "gina", "t1", 0), &aek, json!({}))
        .await
        .expect("key");
    let mut dev = Dev::new("gina", 1);
    let cert = aek.cert("gina", &dev, 1);
    register(
        &state,
        session(&state, "gina", "t1", 0),
        dev.body(t, Some(cert)),
    )
    .await
    .expect("device");
    let read = |who: &'static str, whom: &'static str| {
        let state = state.clone();
        async move {
            let res = user_devices(
                State(state.clone()),
                super::E2eeOn(()),
                Authed(get_user(&state.db, who).await.expect("load").expect("user")),
                Path(whom.to_string()),
                Query(DirectoryQuery { cursor: None }),
            )
            .await?;
            let body = axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .expect("body");
            Ok::<Value, ApiError>(serde_json::from_slice(&body).expect("json"))
        }
    };
    let own = read("gina", "gina").await.expect("own");
    assert_eq!(own["devices"][0]["label"], "Laptop");
    assert_eq!(own["identity_pub"], aek.public());
    assert_eq!(own["rotations"].as_array().map(Vec::len), Some(1));
    let peer = read("hal", "gina").await.expect("a DM peer");
    assert_eq!(
        (&peer["devices"][0]["label"], &peer["devices"][0]["state"]),
        (&Value::Null, &json!("active"))
    );
    let stranger = refused(read("ivy", "gina").await);
    let missing = refused(read("ivy", "nobody").await);
    assert_eq!(
        stranger,
        Some((StatusCode::NOT_FOUND, "Not found".to_string()))
    );
    assert_eq!(stranger, missing);
    let none = read("gina", "hal").await.expect("no key yet");
    assert_eq!(
        (&none["identity_pub"], &none["devices"]),
        (&Value::Null, &json!([]))
    );
    sqlx::query("INSERT INTO e2ee_devices(id, username, kind, signature_pub, history_pub, cert, label, state, created_at, last_seen_at) VALUES($1, '-', 'compliance', 'k', 'k', '{}', 'Compliance', 'active', $2, $2)")
        .bind("c".repeat(32))
        .bind(t)
        .execute(&state.db)
        .await
        .expect("compliance device");
    let compliance = read("ivy", "-")
        .await
        .expect("anyone may check the compliance member");
    assert_eq!(
        (
            &compliance["devices"][0]["kind"],
            &compliance["identity_pub"]
        ),
        (&json!("compliance"), &Value::Null)
    );
    assert_eq!(compliance["devices"].as_array().map(Vec::len), Some(1));
    done(state, path).await;
}

#[tokio::test]
async fn phrase_only_purposes_refuse_other_proofs() {
    let (state, path) = state_of("e2ee_purposes").await;
    user(&state, "jo").await;
    let approve = Purpose::ApproveDevice {
        device: "ab:cd".to_string(),
    };
    assert_eq!(
        (approve.as_str(), approve.context()),
        ("approve_device", "ab:cd")
    );
    let revoke = Purpose::RevokeDevice {
        device: "ab".to_string(),
    };
    let me = crate::api::test_util::mem_user("jo", false);
    assert!(!approve.fresh_session_ok(&me) && revoke.fresh_session_ok(&me));
    let fresh = crate::api::reauth::check(
        &state,
        &session(&state, "jo", "t1", 0),
        crate::api::reauth::ReAuth::FreshSession,
        approve,
    )
    .await;
    assert_eq!(
        refused(fresh),
        Some((StatusCode::UNAUTHORIZED, "Wrong backup phrase".to_string()))
    );
    crate::api::reauth::check(
        &state,
        &session(&state, "jo", "t1", 0),
        crate::api::reauth::ReAuth::FreshSession,
        revoke,
    )
    .await
    .expect("a fresh session revokes");
    done(state, path).await;
}

#[test]
fn every_e2ee_route_is_documented() {
    let doc = serde_json::to_value(crate::api::openapi::ApiDoc::full()).expect("doc");
    for (path, method) in [
        ("/api/v1/e2ee/me", "get"),
        ("/api/v1/e2ee/me/identity", "put"),
        ("/api/v1/e2ee/me/account", "put"),
        ("/api/v1/e2ee/devices", "post"),
        ("/api/v1/e2ee/devices/{id}/bind", "get"),
        ("/api/v1/e2ee/devices/{id}/bind", "post"),
        ("/api/v1/e2ee/users/{username}/devices", "get"),
        ("/api/v1/e2ee/devices/{id}/keypackages", "post"),
        ("/api/v1/e2ee/groups/{gid}", "get"),
        ("/api/v1/e2ee/groups/{gid}", "put"),
        ("/api/v1/e2ee/groups/{gid}/commit", "post"),
        ("/api/v1/e2ee/groups/{gid}/handshakes", "get"),
        ("/api/v1/e2ee/welcomes", "get"),
        ("/api/v1/e2ee/welcomes/{id}", "delete"),
        ("/api/v1/e2ee/groups/{gid}/tree", "get"),
        ("/api/v1/e2ee/groups/{gid}/group_info", "get"),
        ("/api/v1/e2ee/groups/{gid}/external_commit", "post"),
        ("/api/v1/dms/{id}/e2ee_group", "post"),
        ("/api/v1/e2ee/groups/{gid}/self_update", "post"),
        ("/api/v1/e2ee/groups/{gid}/leave", "post"),
        ("/api/v1/e2ee/groups/{gid}/rejoin", "post"),
        ("/api/v1/e2ee/groups/{gid}/problem", "post"),
        ("/api/v1/e2ee/groups/{gid}/members", "get"),
        ("/api/v1/e2ee/devices/{id}/approve", "post"),
        ("/api/v1/e2ee/devices/{id}/approval", "get"),
        ("/api/v1/e2ee/devices/{id}/revoke", "post"),
        ("/api/v1/e2ee/devices/{id}", "patch"),
        ("/api/v1/e2ee/devices/{id}/share", "get"),
        ("/api/v1/messages/{id}/annotations", "post"),
        ("/api/v1/messages/{id}/annotations", "get"),
        ("/api/v1/messages/{id}/annotations/{aid}", "delete"),
    ] {
        let op = &doc["paths"][path][method];
        assert_eq!(
            op["tags"],
            json!(["End-to-end encryption"]),
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn a_key_of_the_older_suite_hands_over_to_nothing_and_its_devices_are_replaced() {
    let (state, path) = state_of("e2ee_older_key").await;
    let t = state.clock.unix();
    user(&state, "alice").await;
    let bare = b64(&[4; 32]);
    sqlx::query("INSERT INTO e2ee_accounts(username, identity_pub, identity_seq, approved_only, account_sig, account_at, created_at) VALUES('alice', $1, 1, 0, $2, 1, $3)")
        .bind(&bare)
        .bind(b64(&[0; 64]))
        .bind(t)
        .execute(&state.db)
        .await
        .expect("older account");
    for (id, key) in [("0e".repeat(16), [5; 32]), ("0f".repeat(16), [6; 32])] {
        sqlx::query("INSERT INTO e2ee_devices(id, username, kind, signature_pub, history_pub, label, state, created_at, last_seen_at) VALUES($1, 'alice', 'device', $2, $2, 'Old', 'active', $3, $3)")
            .bind(&id)
            .bind(b64(&key))
            .bind(t)
            .execute(&state.db)
            .await
            .expect("older device");
    }
    let k = Aek::new(7);
    let signed = set_identity(
        &state,
        session(&state, "alice", "t1", 0),
        &k,
        json!({"rotation": {"old_pub": bare, "sig": k.sign(b"x")}}),
    )
    .await;
    assert_eq!(refused(signed).map(|r| r.0), Some(StatusCode::BAD_REQUEST));
    let mut rx = state.hub.subscribe();
    let out = set_identity(
        &state,
        session(&state, "alice", "t1", 0),
        &k,
        json!({"rotation": {"old_pub": bare}}),
    )
    .await
    .expect("new key");
    assert_eq!(out.identity_seq, 2);
    let states: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT state, revoked_reason FROM e2ee_devices WHERE username = 'alice' ORDER BY id",
    )
    .fetch_all(&state.db)
    .await
    .expect("devices");
    let replaced = ("revoked".to_string(), Some("replaced".to_string()));
    assert_eq!(states, [replaced.clone(), replaced]);
    assert!(events(&mut rx).iter().any(|e| matches!(e,
        WsEvent::E2eeDevice { username, state, .. } if username == "alice" && state == "revoked")));
    let mut d = Dev::new("alice", 1);
    let first = register(
        &state,
        session(&state, "alice", "t1", 0),
        d.body(t, Some(k.cert("alice", &d, 2))),
    )
    .await
    .expect("the first device of the new key");
    assert_eq!(first.state, "active");
    let k2 = Aek::new(8);
    let rotated = set_identity(
        &state,
        session(&state, "alice", "t1", 0),
        &k2,
        json!({"rotation": {"old_pub": k.public()}}),
    )
    .await
    .expect("a hybrid key hands over");
    assert_eq!(rotated.identity_seq, 3);
    let live: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM e2ee_devices WHERE username = 'alice' AND state <> 'revoked'",
    )
    .fetch_one(&state.db)
    .await
    .expect("live");
    assert_eq!(live, 1, "a key of the profile's suite supersedes no device");
    done(state, path).await;
}

#[tokio::test]
async fn every_encryption_route_is_gone_while_the_site_switch_is_off() {
    let (state, path) = temp_state("e2ee_switch_routes").await;
    NewUser::plain("alice").add(&state.db).await;
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'alice', $2)")
        .bind(crate::db::secret_key("alice-token"))
        .bind(state.clock.unix())
        .execute(&state.db)
        .await
        .expect("token");
    let trusted =
        crate::server::client_ip::ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
    let app = crate::api::routes(
        state.clone(),
        &crate::config::Roles::ALL,
        crate::server::client_ip::ClientIp(trusted),
        None,
    )
    .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    let client = reqwest::Client::new();
    let ask = |method: reqwest::Method, path: &'static str| {
        client
            .request(method, format!("http://{addr}{path}"))
            .header("x-forwarded-for", "198.51.100.30")
            .bearer_auth("alice-token")
            .header("content-type", "application/json")
            .body("{}")
            .send()
    };
    let routes = [
        (reqwest::Method::GET, "/e2ee/me"),
        (reqwest::Method::POST, "/e2ee/devices"),
        (reqwest::Method::PUT, "/e2ee/me/identity"),
        (reqwest::Method::GET, "/e2ee/backup"),
        (reqwest::Method::PUT, "/e2ee/backup/items"),
        (reqwest::Method::GET, "/e2ee/users/alice/devices"),
        (reqwest::Method::GET, "/e2ee/welcomes"),
        (reqwest::Method::GET, "/e2ee/groups/00/members"),
    ];
    for (method, route) in routes.clone() {
        let res = ask(method, route).await.expect("ask");
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{route}");
    }
    super::request_tests::switch(&state, true).await;
    let me = ask(reqwest::Method::GET, "/e2ee/me").await.expect("me");
    assert_eq!(me.status(), StatusCode::OK);
    server.abort();
    done(state, path).await;
}
