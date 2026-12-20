#![cfg(feature = "e2ee")]

use rchat_client::{Client, Error, Result, Secret, api, encryption::Application};
use std::{env, fs, path::PathBuf, time::Duration};
use tokio::time::{sleep, timeout};

/// Communicate only through the harness's private directory. The owner
/// and peer use separate browser profiles and keep their account keys.
#[tokio::test]
#[ignore = "run by scripts/identity/encrypted_application.ts"]
async fn application_device() -> Result<()> {
    let path = PathBuf::from(env::var_os("RCHAT_DEVICE_TEST").unwrap());
    let origin = env::var("RCHAT_DEVICE_SITE").unwrap();
    let application = Application::new(&env::var("RCHAT_DEVICE_APP").unwrap(), "alice", "first")?;
    let build = || Client::builder(&origin).data_dir(&path);
    let keys = application.keys(&build().build()?).await?;
    let publish = |name: &str, bytes: &[u8]| {
        let tmp = path.join("out.tmp");
        fs::write(&tmp, bytes).unwrap();
        fs::rename(tmp, path.join(name)).unwrap();
    };
    let wait = |name: &'static str| {
        let file = path.join(name);
        async move {
            timeout(Duration::from_secs(100), async {
                loop {
                    if let Ok(s) = fs::read_to_string(&file) {
                        return s;
                    }
                    sleep(Duration::from_millis(150)).await;
                }
            })
            .await
            .expect(name)
        }
    };
    publish("public", &serde_json::to_vec(&keys).unwrap());
    let dm: i64 = env::var("RCHAT_DEVICE_DM").unwrap().parse().unwrap();
    let query = api::DmMessagesParams::default();
    let client = build().token(Secret::new(wait("issued").await)).build()?;
    let device = application.connect(&client).await?;
    assert_eq!(device.id(), keys.device_id);
    assert!(device.approval().is_none());
    assert!(device.approve(Secret::new(String::new())).await.is_err());
    timeout(Duration::from_secs(90), async {
        while !device.joined_dm(dm).await? {
            sleep(Duration::from_millis(800)).await;
        }
        Ok::<_, Error>(())
    })
    .await
    .expect("application joins the selected DM")?;
    let page = client.api().dm_messages(dm, &query).send().await?.value;
    assert_eq!(page.len(), 1);
    assert!(page[0].e2ee.is_none());
    assert!(device.decrypt_dm(&page[0]).await.is_err());
    publish("joined", b"");
    wait("sent").await;
    let history = client.api().dm_messages(dm, &query).send().await?.value;
    let from_peer = history
        .iter()
        .find(|m| m.author.username == "bob")
        .expect("peer sent");
    assert_eq!(device.decrypt_dm(from_peer).await?, "from the peer");
    let sent = device.send_dm(dm, "from the application").await?;
    assert_eq!(sent.e2ee.as_ref().unwrap().device, device.id());
    assert_ne!(sent.content, "from the application");
    publish("reply", b"");
    device.close().await;
    let refreshed = build()
        .token(Secret::new(wait("refreshed").await))
        .build()?;
    let device = application.connect(&refreshed).await?;
    assert_eq!(device.id(), keys.device_id);
    assert!(device.joined_dm(dm).await?);
    assert!(device.rotate_dm(dm).await?);
    assert!(device.resync_dm(dm).await?);
    device.send_dm(dm, "after reconnect").await?;
    publish("reconnected", b"");
    wait("removed").await;
    assert!(device.decrypt_dm(from_peer).await.is_err());
    assert!(device.send_dm(dm, "must stay private").await.is_err());
    device.close().await;
    assert!(application.connect(&refreshed).await.is_err());
    Ok(())
}
