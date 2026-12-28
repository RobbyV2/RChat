use super::{
    Client, Error, Exit, LocalAccount, LocalBook, Result, check_owner, name, offline, plugin,
    requests,
};

// Only the session check and logout endpoint can establish this. A proxy
// challenge, an unparseable response or a second-factor prompt cannot.
fn rejected(error: &Error) -> bool {
    let Error::Api(e) = error else { return false };
    let body = &e.api.body;
    e.api.status == 401
        && body.second_factor.is_none()
        && body.setup.is_none()
        && match &body.reason {
            Some(reason) => reason.kind == rchat_client::wire::ReasonKind::SignIn,
            None => e.kind.is_none() && body.error == "Unauthorized",
        }
}

// The caller holds the account book lock and has already unlocked the
// selected vault and checked the instance's saved origin and identity.
pub(super) async fn run(
    book: &mut LocalBook,
    local: &LocalAccount,
    client: &Client,
    confirm: impl FnOnce(&str) -> Result<String>,
) -> Result<()> {
    let stale = match client.account().await {
        Ok(user) => {
            check_owner(local, &user.username)?;
            eprintln!("Account {} on {}", name(&user.username), client.origin());
            false
        }
        Err(error) if rejected(&error) && local.instance_id.is_some() && local.id.is_some() => {
            eprintln!(
                "The saved session for {} on {} has expired or been revoked.",
                name(local.username.as_deref().ok_or(Exit::Refused)?),
                client.origin()
            );
            true
        }
        Err(error) => return Err(requests::failure(error)),
    };
    let prompt = if stale {
        "Type logout to remove this saved account, its offline copies and local plugins."
    } else {
        "Type logout to sign out of this session."
    };
    if confirm(prompt)? != "logout" {
        return Err(Exit::Cancelled);
    }
    if !stale {
        // The session may have ended while the user was confirming. Keep
        // the saved credential for a retry if the outcome is uncertain.
        match client.api().logout().send().await {
            Ok(reply) if reply.value.ok => {}
            Ok(_) => return Err(Exit::Error),
            Err(error) if rejected(&error) => {}
            Err(error) => return Err(requests::failure(error)),
        }
    }
    if !client.forget_session().await.map_err(requests::failure)? {
        eprintln!("The saved session changed. Check the account list and try again.");
        return Err(Exit::Conflict);
    }
    let offline = offline::purge(local);
    let plugins = plugin::purge(local);
    if let Some(id) = &local.id {
        book.remove(id)?;
    }
    if offline.is_err() || plugins.is_err() {
        eprintln!("Signed out. Some offline copies or local plugins could not be removed.");
        return Err(Exit::Partial);
    }
    eprintln!("Signed out.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use rchat_client::Secret;
    use serde_json::{Value, json};
    use tokio::net::TcpListener;

    fn user(name: &str) -> Value {
        json!({
            "username": name, "display_name": name, "avatar_kind": "identicon",
            "appear_offline": false, "can_create_servers": false, "is_site_admin": false,
            "has_password": true, "password_kind": "text", "dms": [], "dms_more": false,
            "servers": [], "servers_more": false
        })
    }

    async fn site() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route(
                "/api/v1/auth/register",
                post(|Json(body): Json<Value>| async move {
                    let username = body["username"].as_str().unwrap();
                    Json(json!({"token": username, "user": user(username)}))
                }),
            )
            .route(
                "/api/v1/me",
                get(|headers: HeaderMap| async move {
                    let (status, body) = match headers["authorization"].to_str().unwrap() {
                        "Bearer expired" => (
                            StatusCode::UNAUTHORIZED,
                            json!({"error":"Ended","reason":{"kind":"sign_in"}}),
                        ),
                        "Bearer revoked" => {
                            (StatusCode::UNAUTHORIZED, json!({"error":"Unauthorized"}))
                        }
                        "Bearer proxy" => (
                            StatusCode::UNAUTHORIZED,
                            json!({"error":"Proxy login required"}),
                        ),
                        "Bearer malformed" => (
                            StatusCode::UNAUTHORIZED,
                            json!({"reason":{"kind":"sign_in"}}),
                        ),
                        "Bearer stranger" => (StatusCode::OK, user("other")),
                        "Bearer sibling" => (StatusCode::OK, user("sibling")),
                        _ => panic!("unexpected session"),
                    };
                    (status, Json(body))
                }),
            )
            .route(
                "/api/v1/auth/logout",
                post(|| async { StatusCode::SERVICE_UNAVAILABLE }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, server)
    }

    async fn save(book: &mut LocalBook, origin: &str, name: &str) -> (LocalAccount, Client) {
        let local = book.login(origin, name).unwrap();
        let vault = book
            .unlock(&local, false, |_| {
                Ok(rchat_cli_core::output::Secret::new(
                    "local test passphrase".to_owned(),
                ))
            })
            .unwrap();
        let base = Client::builder(origin)
            .data_dir(&local.data_dir)
            .storage_vault(vault)
            .build()
            .unwrap();
        base.register(name, Secret::new("example".into()), None)
            .await
            .unwrap()
            .client
            .save_session()
            .await
            .unwrap();
        book.remember(&local, "test-site").unwrap();
        (book.resolve(None, local.id.as_deref(), true).unwrap(), base)
    }

    #[tokio::test]
    async fn expired_and_revoked_sessions_require_confirmation_and_leave_the_sibling_selected() {
        let (origin, server) = site().await;
        let dir = tempfile::tempdir().unwrap();
        let mut book = LocalBook::open(dir.path()).unwrap();
        let (sibling, other) = save(&mut book, &origin, "sibling").await;
        let id = sibling.id.unwrap();
        book.select(&id).unwrap();
        for name in ["expired", "revoked"] {
            let (local, base) = save(&mut book, &origin, name).await;
            let client = base.restore_session().await.unwrap().unwrap();
            assert_eq!(
                run(&mut book, &local, &client, |_| Ok(String::new())).await,
                Err(Exit::Cancelled)
            );
            assert_eq!(book.list().len(), 2);
            assert!(base.restore_session().await.unwrap().is_some());
            run(&mut book, &local, &client, |prompt| {
                assert!(prompt.contains("remove this saved account"));
                Ok("logout".to_owned())
            })
            .await
            .unwrap();
            assert!(base.restore_session().await.unwrap().is_none());
            assert_eq!(book.list(), [(id.clone(), true)]);
            assert_eq!(
                other
                    .restore_session()
                    .await
                    .unwrap()
                    .unwrap()
                    .account()
                    .await
                    .unwrap()
                    .username,
                "sibling"
            );
        }
        server.abort();
    }

    #[tokio::test]
    async fn mismatched_user_unknown_401_failed_logout_and_newer_session_keep_local_data() {
        let (origin, server) = site().await;
        let dir = tempfile::tempdir().unwrap();
        let mut book = LocalBook::open(dir.path()).unwrap();
        for (name, expected) in [
            ("stranger", Exit::Refused),
            ("proxy", Exit::SignIn),
            ("malformed", Exit::SignIn),
            ("sibling", Exit::Server),
            ("revoked", Exit::Conflict),
        ] {
            let (local, base) = save(&mut book, &origin, name).await;
            let client = base.restore_session().await.unwrap().unwrap();
            if name == "revoked" {
                base.register("sibling", Secret::new("example".into()), None)
                    .await
                    .unwrap()
                    .client
                    .save_session()
                    .await
                    .unwrap();
            }
            let before = book.list();
            assert_eq!(
                run(&mut book, &local, &client, |_| {
                    assert!(matches!(name, "sibling" | "revoked"));
                    Ok("logout".to_owned())
                })
                .await,
                Err(expected)
            );
            assert_eq!(book.list(), before);
            assert!(base.restore_session().await.unwrap().is_some());
        }
        server.abort();
    }
}
