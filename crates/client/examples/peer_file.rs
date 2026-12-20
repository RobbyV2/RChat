//! The recipient of an attachment supplies a session and message ids on stdin.
use futures_util::StreamExt;
use rchat_client::{Client, Secret, Subscriptions, api::DmMessagesParams};
use std::{env, error::Error, io};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let instance = args.next().ok_or("expected URL")?;
    let interface = args.next().ok_or("expected interface")?.parse()?;
    let path = args.next().ok_or("expected destination")?.into();
    let (token, dm, id): (String, i64, i64) = serde_json::from_reader(io::stdin().lock())?;
    let client = Client::builder(instance)
        .token(Secret::new(token))
        .build()?;
    let messages = client
        .api()
        .dm_messages(
            dm,
            &DmMessagesParams {
                around: Some(id),
                ..Default::default()
            },
        )
        .send()
        .await?
        .value;
    let message = messages
        .iter()
        .find(|m| m.id == id)
        .ok_or("message unavailable")?;
    let mut gateway = client.gateway(Subscriptions::default()).await?;
    let files = gateway.peer_files();
    let receipt = tokio::select! {
        saved=files.save(message,interface,path)=>saved?,
        _=async {while let Some(event)=gateway.next().await {event?;} Ok::<_,rchat_client::Error>(())}=>return Err("gateway ended".into()),
    };
    if !receipt.verified {
        return Err("missing file digest".into());
    }
    eprintln!("verified {} bytes through the client", receipt.bytes);
    Ok(())
}
