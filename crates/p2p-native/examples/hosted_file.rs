//! Native end of scripts/hosted_files_browser.ts. The gateway grant is
//! supplied on stdin, separately from the attachment metadata.
use rchat_p2p_native::{
    hosted::{Fetch, Source},
    peerjs::Config,
};
use serde_json::Value;
use std::{
    env,
    error::Error,
    io::{self, BufRead},
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let instance = args.next().ok_or("expected instance URL")?.parse()?;
    let interface = args.next().ok_or("expected interface")?.parse()?;
    let destination = args.next().ok_or("expected output path")?.into();
    let mut lines = io::stdin().lock().lines();
    let input: Value = serde_json::from_str(&lines.next().ok_or("expected message")??)?;
    let media = &input["media"];
    let fetch = Fetch::new(
        input["id"].as_i64().ok_or("missing message id")?,
        media["id"].as_str().ok_or("missing attachment")?.into(),
        media["size"].as_i64(),
        media["sha256"].as_str().map(String::from),
        media["expires_at"].as_i64(),
    )?;
    println!("{}", serde_json::to_string(&fetch.request())?);
    let grant: Value = serde_json::from_str(&lines.next().ok_or("expected grant")??)?;
    let source = Source {
        message_id: grant["message_id"].as_i64().ok_or("missing message id")?,
        peer_id: grant["peer_id"].as_str().ok_or("host offline")?.into(),
        token: grant["token"].as_str().ok_or("no grant")?.into(),
        relays: serde_json::from_value(
            grant
                .get("relays")
                .cloned()
                .unwrap_or_else(|| serde_json::json!([])),
        )?,
    };
    let receipt = fetch
        .save(Config::direct(instance, interface), source, destination)
        .await?;
    if !receipt.verified {
        return Err("expected a verified attachment".into());
    }
    eprintln!("verified {} bytes", receipt.bytes);
    Ok(())
}
