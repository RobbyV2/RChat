use super::*;
use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der},
    rsa::{KeyPair, KeySize},
};
use base64::engine::general_purpose::STANDARD;

#[tokio::test]
async fn a_mobile_registration_matches_the_site_application_and_uses_its_live_session_and_preview_choices()
 {
    const TOKEN: &str = "c000000000000000000001";
    let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let der: Pkcs8V1Der = pair.as_der().unwrap();
    let creds=crate::secret::Secret::new(json!({
        "project_id":"own-mobile","client_email":"service@mobile.example",
        "private_key":format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",STANDARD.encode(der.as_ref()))
    }).to_string());
    for (mut state, temp) in each_db("mobile_push").await {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, mut deliveries) = mpsc::channel::<Value>(8);
        let relay=Router::new()
            .route("/token",post(|| async {axum::Json(json!({"token_type":"bearer","access_token":"fixture-provider","expires_in":3600}))}))
            .route("/v1/projects/own-mobile/messages:send",post(move |headers:HeaderMap,axum::Json(message):axum::Json<Value>| {
                let tx=tx.clone();async move {
                    assert_eq!(headers["authorization"],"Bearer fixture-provider");
                    tx.send(message).await.unwrap();
                    axum::Json(json!({"name":"local-receipt"}))
                }
            }));
        let task = tokio::spawn(async move { axum::serve(listener, relay).await.unwrap() });
        let mut providers =
            super::super::mobile::Providers::configured(None, Some(&creds)).unwrap();
        providers.test_origin = Some(url::Url::parse(&format!("http://{addr}")).unwrap());
        state.push = Arc::new(Runtime {
            mobile: providers,
            ..Default::default()
        });
        let register = |name: &str| {
            request(
                &state,
                "POST",
                "/auth/register",
                "",
                json!({"username":name,"password":"pw","avatar_kind":"identicon"}),
            )
        };
        let sender = register("mobile_sender").await.1["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let owner = register("mobile_owner").await.1["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let site = ok(&state, "GET", "/push/config", "", Value::Null).await;
        assert!(site["mobile"]["fcm"].is_null());
        let mut registration = json!({"device":"phone-one","provider":"fcm","application":"own-mobile","token":TOKEN,"label":"Android app","previews":false,"sound":true});
        assert_eq!(
            request(
                &state,
                "POST",
                "/me/push/mobile",
                &owner,
                registration.clone()
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        sqlx::query("INSERT INTO settings(key,value) VALUES('push_mobile','1') ON CONFLICT(key) DO UPDATE SET value='1'").execute(&state.db).await.unwrap();
        let site = ok(&state, "GET", "/push/config", "", Value::Null).await;
        assert_eq!(site["mobile"]["fcm"], "own-mobile");
        assert!(site["mobile"]["apns"].is_null());
        registration["application"] = "other-mobile".into();
        assert_eq!(
            request(
                &state,
                "POST",
                "/me/push/mobile",
                &owner,
                registration.clone()
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        registration["application"] = "own-mobile".into();
        let row = ok(
            &state,
            "POST",
            "/me/push/mobile",
            &owner,
            registration.clone(),
        )
        .await;
        assert_eq!(row["service"], "FCM");
        assert!(!row.to_string().contains(TOKEN));
        let saved: Vec<u8> =
            sqlx::query_scalar("SELECT attachment FROM push_subscriptions WHERE transport='fcm'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert!(!saved.windows(TOKEN.len()).any(|v| v == TOKEN.as_bytes()));
        let listed = ok(
            &state,
            "GET",
            "/me/push/subscriptions",
            &sender,
            Value::Null,
        )
        .await;
        assert_eq!(listed, json!([]));
        let dm: i64 = sqlx::query_scalar(
            "INSERT INTO dms(user_a,user_b) VALUES('mobile_owner','mobile_sender') RETURNING id",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        let path = format!("/dms/{dm}/messages");
        for (body, preview, visible) in [
            ("unshared-preview", false, false),
            ("chosen-preview", true, true),
            ("||sensitive-content||", true, false),
        ] {
            registration["previews"] = preview.into();
            ok(
                &state,
                "POST",
                "/me/push/mobile",
                &owner,
                registration.clone(),
            )
            .await;
            let msg = ok(&state, "POST", &path, &sender, json!({"content":body})).await;
            delivery::drain(&state).await.unwrap();
            let pushed = deliveries.try_recv().expect("a real mobile delivery");
            assert_eq!(pushed["message"]["fid"], TOKEN);
            let data = &pushed["message"]["data"];
            assert_eq!(data["rchat_device"], "phone-one");
            assert_eq!(data["rchat_body"], "New direct message");
            assert_eq!(data["rchat_path"], format!("/dm/{dm}/{}/", msg["id"]));
            assert_eq!(
                data["rchat_preview"].as_str(),
                if visible { Some(body) } else { None }
            );
        }
        // The OS shares one installation identifier between accounts on this phone.
        registration["device"] = "phone-two".into();
        registration["previews"] = false.into();
        ok(&state, "POST", "/me/push/mobile", &sender, registration).await;
        ok(
            &state,
            "POST",
            &path,
            &owner,
            json!({"content":"private-to-second-account"}),
        )
        .await;
        delivery::drain(&state).await.unwrap();
        let other = deliveries
            .try_recv()
            .expect("the second account is independently enrolled");
        assert_eq!(other["message"]["fid"], TOKEN);
        assert_eq!(other["message"]["data"]["rchat_device"], "phone-two");
        assert!(other["message"]["data"]["rchat_preview"].is_null());
        ok(
            &state,
            "POST",
            &path,
            &sender,
            json!({"content":"awaiting notification"}),
        )
        .await;
        sqlx::query("DELETE FROM tokens WHERE token=$1")
            .bind(crate::db::secret_key(&owner))
            .execute(&state.db)
            .await
            .unwrap();
        delivery::drain(&state).await.unwrap();
        assert!(deliveries.try_recv().is_err());
        let remaining: String = sqlx::query_scalar("SELECT device FROM push_subscriptions")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(remaining, "phone-two");
        task.abort();
        temp.done(state).await;
    }
}
