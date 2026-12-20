use crate::api::SettingsExt as _;
use axum::http::StatusCode;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_crypto::pairing::{Join, Offer, Paired, redeem_message};
use serde_json::json;

use super::*;
use crate::api::reauth::Session;
use crate::api::test_util::{each_db, site_sets, temp_state_env};

const AT: i64 = 1_800_000_000;
const ORIGIN: &str = "https://chat.example.com";

fn paired() -> (Paired, Paired) {
    let offer = Offer::new().expect("offer");
    let fp = offer.fingerprint();
    let join = Join::new(&offer.hello(), Some(&fp)).expect("join");
    let new = offer.answer(ORIGIN, "slot", &join.reply()).expect("answer");
    let old = join.reveal(ORIGIN, "slot", &new.reveal()).expect("reveal");
    let (to_old, to_new) = (new.confirm(), old.confirm());
    (
        new.paired(&to_new).expect("pairs"),
        old.paired(&to_old).expect("pairs"),
    )
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// An account with one session, as the old device holds it.
async fn signed_in(state: &AppState, name: &str) -> Session {
    crate::db::NewUser::plain(name).add(&state.db).await;
    let token = new_token();
    let mut conn = state.db.acquire().await.expect("conn");
    sessions::issue(&mut conn, &token, name, AT, sessions::SignIn::Password)
        .await
        .expect("session");
    drop(conn);
    let user = crate::db::get_user(&state.db, name)
        .await
        .expect("read")
        .expect("user");
    Session {
        user,
        token,
        created_at: AT,
    }
}

async fn granted(state: &AppState, session: &Session, old: &Paired) -> MoveGrant {
    let name = &session.user.username;
    create_grant_at(
        state,
        session,
        &b64(&old.redeem_key(ORIGIN, name).verifying_key().encode()),
        &b64(&old.tag(ORIGIN, name)),
        AT,
    )
    .await
    .expect("grant")
}

fn signature(new: &Paired, name: &str, grant: &MoveGrant) -> String {
    let msg = redeem_message(ORIGIN, &grant.id, &new.tag(ORIGIN, name));
    b64(&new.redeem_key(ORIGIN, name).sign(&msg).encode())
}

fn refused<T>(answer: Result<T, ApiError>) -> (StatusCode, String) {
    match answer {
        Ok(_) => panic!("refused"),
        Err(e) => (e.status(), e.error().to_string()),
    }
}

const GONE: (StatusCode, &str) = (StatusCode::NOT_FOUND, "Not found");

fn gone<T>(answer: Result<T, ApiError>, why: &str) {
    let (status, error) = refused(answer);
    assert_eq!((status, error.as_str()), GONE, "{why}");
}

async fn count(state: &AppState, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql)
        .fetch_one(&state.db)
        .await
        .expect(sql)
}

#[tokio::test]
async fn a_grant_signs_the_new_device_in_once() {
    for (state, temp) in each_db("move_grant_once").await {
        let session = signed_in(&state, "ana").await;
        let (new, old) = paired();
        let grant = granted(&state, &session, &old).await;
        assert_eq!(grant.expires_at, AT + 300);
        let sig = signature(&new, "ana", &grant);
        let answer = redeem_at(&state, ORIGIN, &grant.grant, &sig, AT + 1)
            .await
            .expect("redeemed");
        assert_eq!(answer.token.expose().len(), 64);
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM tokens WHERE username = 'ana' AND sign_in_method = 'device_move'"
            )
            .await,
            1
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM move_grants g JOIN tokens t ON t.session_id = g.used_by WHERE g.used_at IS NOT NULL AND t.sign_in_method = 'device_move'"
            )
            .await,
            1,
            "the grant names the session it made"
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM tokens WHERE username = 'ana' AND sign_in_method = 'password' AND notice_id IS NOT NULL"
            )
            .await,
            1,
            "the old device gets the new sign-in notice"
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM instance_audit WHERE action IN ('user.move_grant', 'user.move_sign_in')"
            )
            .await,
            2
        );
        gone(
            redeem_at(&state, ORIGIN, &grant.grant, &sig, AT + 2).await,
            "used",
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_moved_session_keeps_the_provider_session_of_its_issuer() {
    for (state, temp) in each_db("move_grant_sso").await {
        crate::db::NewUser::plain("ana").add(&state.db).await;
        let token = new_token();
        let mut conn = state.db.acquire().await.expect("conn");
        sessions::issue(
            &mut conn,
            &token,
            "ana",
            AT,
            sessions::SignIn::Sso {
                evidence: rchat_identity::signin::Sso {
                    mode: rchat_identity::signin::SsoMode::Rchat,
                    amr: vec![],
                },
                second: None,
                provider: "corp",
                sid: Some("sid-1"),
            },
        )
        .await
        .expect("session");
        drop(conn);
        let user = crate::db::get_user(&state.db, "ana")
            .await
            .expect("read")
            .expect("user");
        let session = Session {
            user,
            token,
            created_at: AT,
        };
        let (new, old) = paired();
        let grant = granted(&state, &session, &old).await;
        redeem_at(
            &state,
            ORIGIN,
            &grant.grant,
            &signature(&new, "ana", &grant),
            AT + 1,
        )
        .await
        .expect("redeemed");
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM tokens WHERE sign_in_method = 'device_move' AND sso_provider = 'corp' AND sso_sid = 'sid-1'"
            )
            .await,
            1,
            "a sign-out at the provider reaches the moved session too"
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn two_redemptions_at_once_make_one_session() {
    for (state, temp) in each_db("move_grant_race").await {
        let session = signed_in(&state, "ana").await;
        let (new, old) = paired();
        let grant = granted(&state, &session, &old).await;
        let sig = signature(&new, "ana", &grant);
        let (a, b) = tokio::join!(
            redeem_at(&state, ORIGIN, &grant.grant, &sig, AT + 1),
            redeem_at(&state, ORIGIN, &grant.grant, &sig, AT + 1),
        );
        assert_eq!(u8::from(a.is_ok()) + u8::from(b.is_ok()), 1);
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM tokens WHERE sign_in_method = 'device_move'"
            )
            .await,
            1
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn every_refusal_of_a_redemption_is_the_same_404() {
    for (state, temp) in each_db("move_grant_refusals").await {
        let session = signed_in(&state, "ana").await;
        let (new, old) = paired();
        let (other_new, _) = paired();
        let grant = granted(&state, &session, &old).await;
        let sig = signature(&new, "ana", &grant);
        let at = |t| redeem_at(&state, ORIGIN, &grant.grant, &sig, t);
        gone(
            redeem_at(&state, ORIGIN, "0000", &sig, AT + 1).await,
            "unknown grant",
        );
        gone(
            redeem_at(
                &state,
                ORIGIN,
                &grant.grant,
                &signature(&other_new, "ana", &grant),
                AT + 1,
            )
            .await,
            "a signature of another pairing",
        );
        gone(
            redeem_at(
                &state,
                ORIGIN,
                &grant.grant,
                &signature(&new, "bo", &grant),
                AT + 1,
            )
            .await,
            "a signature for another account",
        );
        gone(
            redeem_at(&state, "https://other.example", &grant.grant, &sig, AT + 1).await,
            "another site",
        );
        gone(
            redeem_at(&state, ORIGIN, &grant.grant, "not base64!", AT + 1).await,
            "a malformed signature",
        );
        gone(at(AT + 300).await, "expired");
        site_sets(&state, json!({"device_move": false})).await;
        crate::api::Settings::forget(&state.db);
        gone(at(AT + 1).await, "moves off");
        site_sets(&state, json!({"device_move": true})).await;
        crate::api::Settings::forget(&state.db);
        sqlx::query("UPDATE users SET suspended_at = 1 WHERE username = 'ana'")
            .execute(&state.db)
            .await
            .expect("suspend");
        gone(at(AT + 1).await, "suspended");
        sqlx::query("UPDATE users SET suspended_at = NULL WHERE username = 'ana'")
            .execute(&state.db)
            .await
            .expect("restore");
        assert!(at(AT + 1).await.is_ok(), "none of the refusals used it up");
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_grant_dies_with_the_session_that_made_it() {
    for (state, temp) in each_db("move_grant_issuer").await {
        let limits = crate::limits::Limits {
            session_idle_secs: 86_400,
            ..(*state.limits).clone()
        };
        let state = state.with_limits(std::sync::Arc::new(limits));
        let (new, old) = paired();
        let ended: [(&str, &str); 4] = [
            (
                "ana",
                "DELETE FROM tokens WHERE username = 'ana' AND sign_in_method = 'password'",
            ),
            ("bo", "DELETE FROM tokens WHERE username = 'bo'"),
            (
                "cy",
                "UPDATE tokens SET created_at = 0, last_used_at = 0 WHERE username = 'cy'",
            ),
            (
                "di",
                "UPDATE users SET password_hash = '!purging' WHERE username = 'di'",
            ),
        ];
        for (name, end) in ended {
            let session = signed_in(&state, name).await;
            let grant = granted(&state, &session, &old).await;
            sqlx::query(end).execute(&state.db).await.expect(end);
            gone(
                redeem_at(
                    &state,
                    ORIGIN,
                    &grant.grant,
                    &signature(&new, name, &grant),
                    AT + 1,
                )
                .await,
                end,
            );
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_revoked_grant_stays_counted_and_cannot_be_redeemed() {
    let (state, path) =
        temp_state_env("move_grant_revoke", &[("DEVICE_MOVE_GRANTS_PER_DAY", "2")]).await;
    let limits = crate::limits::Limits::load(&|name| {
        (name == "DEVICE_MOVE_GRANTS_PER_DAY").then(|| "2".to_string())
    })
    .expect("limits");
    let state = state.with_limits(std::sync::Arc::new(limits));
    let session = signed_in(&state, "ana").await;
    let other = signed_in(&state, "bo").await;
    let (new, old) = paired();
    let grant = granted(&state, &session, &old).await;
    let revoke = |user: &crate::db::User, id: &str| {
        revoke_grant(
            axum::extract::State(state.clone()),
            Authed(user.clone()),
            axum::extract::Path(id.to_string()),
        )
    };
    gone(
        revoke(&other.user, &grant.id).await,
        "another account's grant",
    );
    assert!(revoke(&session.user, &grant.id).await.is_ok());
    gone(revoke(&session.user, &grant.id).await, "already revoked");
    gone(
        redeem_at(
            &state,
            ORIGIN,
            &grant.grant,
            &signature(&new, "ana", &grant),
            AT + 1,
        )
        .await,
        "revoked",
    );
    granted(&state, &session, &old).await;
    let name = &session.user.username;
    let third = create_grant_at(
        &state,
        &session,
        &b64(&old.redeem_key(ORIGIN, name).verifying_key().encode()),
        &b64(&old.tag(ORIGIN, name)),
        AT,
    )
    .await;
    let e = third.err().expect("the day's grants are used up");
    assert_eq!(e.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::to_value(e.reason()).expect("json")["kind"],
        json!("limit")
    );
    assert!(
        create_grant_at(
            &state,
            &session,
            &b64(&old.redeem_key(ORIGIN, name).verifying_key().encode()),
            &b64(&old.tag(ORIGIN, name)),
            AT + 86_400,
        )
        .await
        .is_ok(),
        "the next day starts over"
    );
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn a_grant_needs_a_key_a_tag_and_moves_on() {
    for (state, temp) in each_db("move_grant_inputs").await {
        let session = signed_in(&state, "ana").await;
        let (_, old) = paired();
        let key = b64(&old.redeem_key(ORIGIN, "ana").verifying_key().encode());
        let tag = b64(&old.tag(ORIGIN, "ana"));
        let (status, _) = refused(create_grant_at(&state, &session, "AAAA", &tag, AT).await);
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = refused(create_grant_at(&state, &session, &key, "AAAA", AT).await);
        assert_eq!(status, StatusCode::BAD_REQUEST);
        site_sets(&state, json!({"device_move": false})).await;
        crate::api::Settings::forget(&state.db);
        let off = create_grant_at(&state, &session, &key, &tag, AT)
            .await
            .err()
            .expect("off");
        assert_eq!(off.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            serde_json::to_value(off.reason()).expect("json"),
            json!({"kind": "off_site", "control": "device_move"})
        );
        assert_eq!(count(&state, "SELECT COUNT(*) FROM move_grants").await, 0);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn the_sweep_removes_grants_a_day_after_they_end() {
    for (state, temp) in each_db("move_grant_cleanup").await {
        let session = signed_in(&state, "ana").await;
        let (_, old) = paired();
        granted(&state, &session, &old).await;
        let swept = crate::db::sweep_stale_at(&state.db, &state.limits, AT + 300 + 86_399)
            .await
            .expect("sweep");
        assert_eq!(swept.move_grants, 0, "kept a day past its end");
        let swept = crate::db::sweep_stale_at(&state.db, &state.limits, AT + 300 + 86_400)
            .await
            .expect("sweep");
        assert_eq!(swept.move_grants, 1);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn deleting_an_account_removes_its_grants() {
    for (state, temp) in each_db("move_grant_purge").await {
        let session = signed_in(&state, "ana").await;
        let keeps = signed_in(&state, "bo").await;
        let (new, old) = paired();
        let grant = granted(&state, &session, &old).await;
        granted(&state, &keeps, &old).await;
        let _ = crate::api::admin::delete_user(
            axum::extract::State(state.clone()),
            Authed(crate::api::test_util::mem_user("root", true)),
            axum::extract::Path("ana".to_string()),
        )
        .await
        .expect("deleted");
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM move_grants WHERE username = 'ana'"
            )
            .await,
            0
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM move_grants WHERE username = 'bo'"
            )
            .await,
            1,
            "another account's grant stays"
        );
        gone(
            redeem_at(
                &state,
                ORIGIN,
                &grant.grant,
                &signature(&new, "ana", &grant),
                AT + 1,
            )
            .await,
            "the account is gone",
        );
        temp.done(state).await;
    }
}
