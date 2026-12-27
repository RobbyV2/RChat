use rchat_cli_core::{account::LocalBook, output::Secret as Passphrase};

use rchat_client::{Client, Error, Result, Secret, api, encryption::Application};
use std::{env, fs, path::PathBuf, time::Duration};
use tokio::time::{sleep, timeout};

/// Set up two real encrypted DMs with the CLI's saved account, then release
/// its local store before the CLI reviews the application. Only the public
/// registration keys and the DM and group IDs go to the harness.
#[tokio::test(flavor = "current_thread")]
#[ignore = "run by scripts/identity/encrypted_cli.ts"]
async fn cli_approval() -> Result<()> {
    let dir = PathBuf::from(env::var_os("RCHAT_DEVICE_TEST").unwrap());
    let origin = env::var("RCHAT_DEVICE_SITE").unwrap();
    let app = Application::new(&env::var("RCHAT_DEVICE_APP").unwrap(), "alice", "first")?;
    let keys = app
        .keys(&Client::builder(&origin).data_dir(dir.join("app")).build()?)
        .await?;
    let book = LocalBook::open(&dir.join("alice")).unwrap();
    let account = book.resolve(Some(&origin), None, false).unwrap();
    let vault = book
        .unlock(&account, false, |new| {
            assert!(!new);
            Ok(Passphrase::new(
                env::var("RCHAT_DEVICE_TEST_PHRASE").unwrap(),
            ))
        })
        .unwrap();
    drop(book);
    let client = Client::builder(&origin)
        .data_dir(account.data_dir)
        .storage_vault(vault)
        .build()?
        .restore_session()
        .await?
        .expect("CLI sign-in");
    let alice = client.approved_encryption().await?;
    let mut chats = serde_json::Map::new();
    for name in ["bob", "carol"] {
        let peer = Client::builder(&origin)
            .data_dir(dir.join(name))
            .build()?
            .sign_in(
                name,
                Secret::new(env::var("RCHAT_DEVICE_PASSWORD").unwrap()),
                |_| async { None },
            )
            .await?
            .client;
        let proof = api::ReAuthBody {
            fresh_session: Some(Some(true)),
            password: None,
            code: None,
            phrase: None,
            recovery_code: None,
            words: None,
            idp: None,
        };
        let device = peer.encryption(name, Some(proof)).await?;
        let dm = client.dm(name).await?.id().parse().unwrap();
        let text = format!("private message for {name}");
        let message = timeout(Duration::from_secs(60), async {
            // Creation can complete just before the peer's add is committed.
            loop {
                match alice.send_dm(dm, &text).await {
                    Err(Error::Api(e))
                        if e.api.status == 409
                            && e.api
                                .body
                                .reason
                                .as_ref()
                                .and_then(|r| r.control.as_deref())
                                == Some("peer_pending") =>
                    {
                        sleep(Duration::from_millis(300)).await;
                        alice.joined_dm(dm).await?;
                        device.joined_dm(dm).await?;
                    }
                    other => {
                        let message = other?;
                        while !device.joined_dm(dm).await? {
                            sleep(Duration::from_millis(200)).await;
                        }
                        return Ok::<_, Error>(message);
                    }
                }
            }
        })
        .await
        .expect("both devices joined the DM")?;
        assert_eq!(alice.decrypt_dm(&message).await?, text);
        assert_eq!(device.decrypt_dm(&message).await?, text);
        assert!(!message.content.contains(&text));
        chats.insert(
            name.to_owned(),
            serde_json::json!({
                "dm": dm, "group": message.e2ee.unwrap().group
            }),
        );
        device.close().await;
    }
    alice.close().await;
    let public = serde_json::json!({"keys": keys, "chats": chats});
    fs::write(dir.join("public.json"), public.to_string()).unwrap();
    Ok(())
}
