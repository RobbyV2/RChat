use super::*;
use crate::api::{reauth::Session, two_factor};
use rchat_identity::signin::SsoMode;
use rchat_identity::totp;

impl Fixture {
    async fn account_view(&self, token: &str, path: &str) -> Value {
        let response = self
            .client
            .get(format!("{}/api/me/{path}", self.origin))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        body(response).await
    }

    async fn enable_codes(&self, token: String) -> (String, Vec<String>) {
        let db = &self.state.db;
        let password = "a long enough password";
        let hash = crate::api::auth::hash_password(password).await.unwrap();
        sqlx::query("UPDATE users SET password_hash=$1 WHERE username=$2")
            .bind(hash)
            .bind(&self.name)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(crate::api::seal::COPIES).bind(env!("CARGO_PKG_VERSION"))
            .execute(db).await.unwrap();
        let session = Session {
            user: crate::db::get_user(db, &self.name).await.unwrap().unwrap(),
            token,
            created_at: self.state.clock.unix(),
        };
        let reauth = serde_json::from_value(json!({"password":password})).unwrap();
        let t = self.state.clock.unix() - 60;
        let setup = two_factor::begin_at(&self.state, &session, reauth, t)
            .await
            .expect("begin");
        let key = totp::Secret::from_base32(&setup.key.replace(' ', "")).unwrap();
        let code = totp::totp(key.bytes(), t, totp::DIGITS, totp::Algo::Sha1).unwrap();
        let codes = two_factor::confirm_at(
            &self.state,
            &session,
            two_factor::TotpConfirm {
                enrolment: setup.enrolment,
                code,
                sign_out_others: Some(false),
            },
            t,
        )
        .await
        .expect("confirm");
        (setup.key, codes.recovery_codes)
    }

    async fn finish_provider(&self, step: &Value, proof: Value) -> Response {
        let mut req = json!({"username":self.name,"pending":step["pending"],"remember":true});
        req.as_object_mut()
            .unwrap()
            .extend(proof.as_object().unwrap().clone());
        self.client
            .post(format!("{}/api/auth/second_factor", self.origin))
            .header(header::CONTENT_TYPE, "application/json")
            .body(req.to_string())
            .send()
            .await
            .unwrap()
    }

    async fn evidence(&self, token: &str) -> (String, Option<String>) {
        sqlx::query_as("SELECT amr,sso_two_factor FROM tokens WHERE token=$1 AND sign_in_method='sso' AND sso_provider='fake'")
            .bind(crate::db::secret_key(token)).fetch_one(&self.state.db).await.unwrap()
    }
}

#[tokio::test]
async fn linked_accounts_finish_login_before_receiving_a_bearer_and_logout_ends_the_pending_step() {
    for (state, db) in crate::api::test_util::each_db("oidc_two_factor").await {
        let f = Fixture::with_state(state.clone(), |_, p| p.end_session = true, |_| {}, None).await;
        let token = f.login_session("fake", "original").await;
        let (_, codes) = f.enable_codes(token).await;
        for sid in ["abandoned", "active"] {
            f.idp.set_claims(json!({"sub":"Subject:A","sid":sid,"preferred_username":f.name,"name":"Renewed","amr":["mfa","pwd","unknown"]}));
            let code = param(&f.returned("web").await, "code");
            let result = f.exchange(&code, &f.verifier, None).await;
            assert_eq!(result.status(), 401);
            let question = body(result).await;
            let step = &question["second_factor"];
            assert!(question.get("token").is_none());
            assert_eq!(step["username"], f.name);
            assert_eq!(f.exchange(&code, &f.verifier, None).await.status(), 400);
            let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tokens WHERE username=$1")
                .bind(&f.name)
                .fetch_one(&state.db)
                .await
                .unwrap();
            assert_eq!(count, 1);
            let profile = crate::db::get_user(&state.db, &f.name)
                .await
                .unwrap()
                .unwrap();
            assert_ne!(profile.display_name, "Renewed");
            if sid == "abandoned" {
                let wrong =
                    if codes[0].starts_with('2') { "3" } else { "2" }.to_owned() + &codes[0][1..];
                let refused = f
                    .finish_provider(step, json!({"recovery_code":wrong}))
                    .await;
                assert_eq!(refused.status(), 401);
                assert_eq!(f.backchannel("fake", "sid", sid).await.status(), 200);
            }
            let result = f
                .finish_provider(step, json!({"recovery_code":codes[0]}))
                .await;
            if sid == "abandoned" {
                assert_eq!(result.status(), 400);
                continue;
            }
            assert_eq!(result.status(), 200);
            let answer = body(result).await;
            assert!(answer.get("device").is_none());
            assert_eq!(answer["end_session"], true);
            assert_eq!(answer["user"]["display_name"], "Renewed");
            let token = answer["token"].as_str().unwrap();
            assert_eq!(f.evidence(token).await, ("mfa,otp,pwd".into(), None));
            let session: String = sqlx::query_scalar("SELECT sso_sid FROM tokens WHERE token=$1")
                .bind(crate::db::secret_key(token))
                .fetch_one(&state.db)
                .await
                .unwrap();
            assert_eq!(session, crate::sso::accounts::oidc_key(sid).as_str());
            assert_eq!(
                f.finish_provider(step, json!({"recovery_code":codes[1]}))
                    .await
                    .status(),
                400
            );
        }
        drop(f);
        db.done(state).await;
    }
}

#[tokio::test]
async fn trust_only_the_configured_second_factor_and_registered_id_token_claims() {
    for mode in [SsoMode::Amr, SsoMode::Provider] {
        let f = Fixture::new(|_, p| p.two_factor = mode).await;
        let original = f.login_session("fake", "before").await;
        let status = f.account_view(&original, "two_factor").await;
        assert_eq!(status["on"], false);
        assert_eq!(
            status["two_factor_by"].as_str(),
            (mode == SsoMode::Provider).then_some("Fixture provider")
        );
        let (_, codes) = f.enable_codes(original.clone()).await;
        let status = f.account_view(&original, "two_factor").await;
        assert_eq!(status["on"], true);
        assert!(status.get("two_factor_by").is_none());
        for (amr, expected, method) in [
            (
                json!(["pwd", "otp", "custom", "otp"]),
                "mfa,otp,pwd",
                Some("amr"),
            ),
            (json!(["hwk"]), "hwk,mfa", Some("amr")),
            (json!(["swk"]), "mfa,swk", Some("amr")),
            (json!(["mfa"]), "mfa", Some("amr")),
            (json!(["pwd"]), "mfa,pwd", None),
            (json!("mfa"), "mfa", None),
            (json!(["otp", 1]), "mfa", None),
        ] {
            f.idp
                .set_claims(json!({"sub":"Subject:A","sid":"again","amr":amr}));
            let code = param(&f.returned("web").await, "code");
            let response = f.exchange(&code, &f.verifier, None).await;
            let marked = if mode == SsoMode::Provider {
                Some("provider")
            } else {
                method
            };
            if marked.is_none() {
                assert_eq!(response.status(), 401);
                let step = body(response).await;
                assert_eq!(step["second_factor"]["username"], f.name);
            } else {
                assert_eq!(response.status(), 200);
                let answer = body(response).await;
                let token = answer["token"].as_str().unwrap();
                let sessions = f.account_view(token, "sessions").await;
                let current = &sessions["sessions"][0];
                assert_eq!(current["current"], true);
                assert_eq!(current["two_factor"], true);
                assert_eq!(current["two_factor_by"], "Fixture provider");
                let notice = f.account_view(&original, "sessions/notice").await;
                assert_eq!(notice["notice"]["two_factor_by"], "Fixture provider");
                assert_eq!(
                    f.evidence(token).await,
                    (expected.into(), marked.map(String::from))
                );
                assert_eq!(
                    crate::api::user_for_token(&f.state, token)
                        .await
                        .unwrap()
                        .unwrap()
                        .sso_two_factor,
                    Some(mode)
                );
            }
        }
        if mode == SsoMode::Amr {
            f.idp.set_claims(json!({"sub":"Subject:A","sid":"confirm"}));
            let callback = f.callback("fake", "web&confirm=1").await;
            let code = param(&location(f.get(callback.as_str()).await), "code");
            let res = f
                .client
                .post(format!("{}/api/auth/oidc/exchange/confirmation", f.origin))
                .header(header::CONTENT_TYPE, "application/json")
                .body(json!({"code":code,"verifier":f.verifier,"confirm_as":f.name}).to_string())
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 401);
            let step = body(res).await;
            let reply = f
                .finish_provider(&step["second_factor"], json!({"recovery_code":codes[0]}))
                .await;
            assert_eq!(reply.status(), 200);
            let result = body(reply).await;
            assert_eq!(result["confirmation"]["provider"], "fake");
            assert_eq!(
                f.evidence(result["token"].as_str().unwrap()).await,
                ("mfa,otp".into(), None)
            );
        }
    }
}

#[tokio::test]
async fn unlink_cancels_a_provider_challenge_without_spending_a_recovery_code() {
    let f = Fixture::new(|_, _| {}).await;
    let token = f.login_session("fake", "before").await;
    let (_, codes) = f.enable_codes(token).await;
    f.idp.set_claims(json!({"sub":"Subject:A","sid":"pending"}));
    let code = param(&f.returned("web").await, "code");
    let step = body(f.exchange(&code, &f.verifier, None).await).await;
    let actor = crate::db::get_user(&f.state.db, &f.name)
        .await
        .unwrap()
        .unwrap();
    crate::sso::accounts::unlink(&f.state, &actor, "fake")
        .await
        .unwrap();
    let result = f
        .finish_provider(&step["second_factor"], json!({"recovery_code":codes[0]}))
        .await;
    assert_eq!(result.status(), 400);
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM recovery_codes WHERE uid=$1 AND used_at IS NULL")
            .bind(actor.uid)
            .fetch_one(&f.state.db)
            .await
            .unwrap();
    assert_eq!(remaining, 10);
}

#[tokio::test]
async fn managed_provider_satisfies_account_checks_and_filtered_admin_pages() {
    for (state, db) in crate::api::test_util::each_db("oidc_managed_factor").await {
        let f = Fixture::with_state(
            state.clone(),
            |_, p| p.two_factor = SsoMode::Provider,
            |_| {},
            None,
        )
        .await;
        let token = f.login_session("fake", "managed").await;
        sqlx::query("UPDATE users SET is_site_admin=1 WHERE username=$1")
            .bind(&f.name)
            .execute(&state.db)
            .await
            .unwrap();
        for (key, value) in [
            ("protection_totp", "admins"),
            ("protection_totp_grace_hours", "0"),
        ] {
            sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
                .bind(key).bind(value).execute(&state.db).await.unwrap();
        }
        crate::api::Settings::forget(&state.db);
        let admin = async |path: &str| {
            let response = f
                .client
                .get(format!("{}/api/admin/{path}", f.origin))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200, "{path}");
            body(response).await
        };
        let summary = admin("protections").await;
        assert_eq!(summary["no_usable_admin"], false);
        let totp = summary["keys"]
            .as_array()
            .unwrap()
            .iter()
            .find(|k| k["key"] == "totp")
            .unwrap();
        assert_eq!(totp["met"], 1);
        assert_eq!(totp["overdue"], 0);
        let list = admin("users?protection=totp:met").await;
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["two_factor"], "provider");
        assert_eq!(list[0]["protections"][0]["state"], "met");
        assert_eq!(admin("users?protection=totp:overdue").await, json!([]));
        let details = admin(&format!("users/{}", f.name)).await;
        assert_eq!(details["two_factor"], "provider");
        assert_eq!(details["protections"], list[0]["protections"]);
        // Stale links under a recycled provider id do not count. The old session
        // retains its original proof but the account no longer meets the rule.
        sqlx::query(
            "UPDATE sso_links SET issuer='https://no-longer-configured.example' WHERE username=$1",
        )
        .bind(&f.name)
        .execute(&state.db)
        .await
        .unwrap();
        f.state.protection_counts.invalidate().await;
        let summary = admin("protections").await;
        assert_eq!(summary["no_usable_admin"], true);
        let list = admin("users?protection=totp:overdue").await;
        assert_eq!(list[0]["two_factor"], "off");
        assert_eq!(list[0]["protections"][0]["state"], "overdue");
        drop(f);
        db.done(state).await;
    }
}
