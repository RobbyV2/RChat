#![cfg(feature = "e2ee")]

use rchat_client::{Client, Error, Result, Secret};
use std::{env, time::Duration};
use tokio::time::{sleep, timeout};

/// The browser harness supplies a fresh site, two accounts and a private
/// directory for exchanging the QR payload. No credentials go to stdout.
#[tokio::test]
#[ignore = "run by scripts/identity/encrypted_client.ts"]
async fn approval_messages_and_removal() -> Result<()> {
    let path = std::path::PathBuf::from(env::var_os("RCHAT_DEVICE_TEST").unwrap());
    let client = Client::builder(env::var("RCHAT_DEVICE_SITE").unwrap())
        .data_dir(&path)
        .build()?
        .sign_in(
            "alice",
            Secret::new(env::var("RCHAT_DEVICE_PASSWORD").unwrap()),
            |_| async { None },
        )
        .await?
        .client;
    let mut device = timeout(Duration::from_secs(45), client.encryption("Library", None))
        .await
        .expect("device startup")?;
    let qr = device.approval().expect("second device awaits approval");
    let pending = path.join("pending");
    std::fs::write(&pending, qr.qr.expose()).unwrap();
    std::fs::rename(&pending, path.join("qr")).unwrap();
    timeout(Duration::from_secs(90), async {
        while !device.ready().await? {
            sleep(Duration::from_millis(500)).await;
        }
        Ok::<_, Error>(())
    })
    .await
    .expect("browser approval")?;
    let id = device.id().to_owned();
    device.close().await;
    let mut device = client.encryption("Library", None).await?;
    assert_eq!(device.id(), id);
    assert!(device.approval().is_none());
    assert!(device.ready().await?);
    let dm = client.dm("bob").await?;
    let channel = dm.channels().remove(0);
    let received = timeout(Duration::from_secs(90), async {
        loop {
            for message in channel.history(None).await? {
                if message.author().username == "bob"
                    && message.decrypt(&device).await.as_deref().ok() == Some("from the browser")
                {
                    return Ok::<_, Error>(message);
                }
            }
            sleep(Duration::from_millis(750)).await;
        }
    })
    .await
    .expect("read the browser's encrypted message")?;
    assert_ne!(received.content(), "from the browser");
    let sent = dm.send_encrypted(&device, "from the library").await?;
    assert_ne!(sent.content(), "from the library");
    assert_eq!(sent.decrypt(&device).await?, "from the library");
    timeout(Duration::from_secs(90), async {
        while matches!(device.ready().await, Ok(true)) {
            sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .expect("browser removes the device");
    assert!(received.decrypt(&device).await.is_err());
    assert!(
        dm.send_encrypted(&device, "must stay private")
            .await
            .is_err()
    );
    device.close().await;
    Ok(())
}
