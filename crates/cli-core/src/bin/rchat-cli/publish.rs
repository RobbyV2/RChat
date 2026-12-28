//! Explicit one-way copies. No background synchronization or saved consent.
#[path = "publish/config.rs"]
mod config;
#[path = "publish/mastodon.rs"]
mod mastodon;
#[path = "publish/matrix.rs"]
mod matrix;
#[path = "publish/peertube.rs"]
mod peertube;
#[path = "publish/source.rs"]
mod source;
#[path = "publish/xmpp.rs"]
mod xmpp;

use super::{Client, Exit, input};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use config::Target;
use rchat_cli_core::clean::{Mode, text};
use serde::de::DeserializeOwned;
use std::{path::PathBuf, time::Duration};

#[derive(clap::Args)]
pub(super) struct Args {
    /// Name from [destinations] in the selected local configuration.
    destination: String,
    /// ID of your own public, guest-readable profile post.
    #[arg(value_parser = clap::value_parser!(i64).range(1..))]
    post_id: i64,
    /// Private TOML file containing service URLs and paths to credentials.
    #[arg(long)]
    config: PathBuf,
    /// Ask for confirmation and send one copy. The default is a preview.
    #[arg(long)]
    send: bool,
}

type Check<T> = Result<T, &'static str>;

fn transport() -> Check<reqwest::Client> {
    reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|_| "Could not start a secure connection.")
}

async fn bounded(mut response: reqwest::Response, limit: usize) -> Check<Vec<u8>> {
    const INVALID: &str = "Missing, incomplete or oversized response.";
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|len| len > limit as u64)
    {
        return Err(INVALID);
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| INVALID)? {
        if chunk.len() > limit - data.len() {
            return Err(INVALID);
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

async fn read_json<T: DeserializeOwned>(response: reqwest::Response) -> Check<T> {
    let data = bounded(response, 1024 * 1024).await?;
    serde_json::from_slice(&data).map_err(|_| "Unexpected service response.")
}

fn refuse(reason: &'static str) -> Exit {
    eprintln!("{reason}");
    Exit::Refused
}

fn describe(target: &Target) -> String {
    match target {
        Target::Matrix { sender, room } => format!("Matrix room {room} as {sender} (unencrypted)"),
        Target::Xmpp { sender, recipient } => {
            format!("XMPP message to {recipient} as {sender} (no end-to-end encryption)")
        }
        Target::Mastodon => "Public Mastodon status".into(),
        Target::PeerTube { channel } => format!("Public PeerTube video on channel {channel}"),
    }
}

pub(super) async fn run(args: Args, client: &Client, author: &str) -> super::Result<()> {
    let destination = config::load(&args.config, &args.destination).map_err(refuse)?;
    let target = &destination.target;
    let endpoint = &destination.endpoint;
    let source = source::Source::new(client, author, args.post_id).map_err(refuse)?;
    let post = source.review().await.map_err(refuse)?;
    let description = describe(target);
    let message = post.message();
    let video = if let Target::PeerTube { channel } = target {
        let video = post.video(*channel, &message).map_err(refuse)?;
        Some(video)
    } else {
        None
    };
    eprintln!("Preview for {} at {endpoint}", args.destination);
    eprintln!("{}", text(&description, Mode::Message));
    if let Some(video) = &video {
        eprintln!("Title   {}", text(&video.title, Mode::Message));
        eprintln!(
            "{} bytes of {}. This copy can outlive the original attachment.",
            video.size, video.mime
        );
    } else {
        eprintln!("Only the text and public link will be sent.");
    }
    for line in message.split('\n') {
        eprintln!("  | {}", text(line, Mode::Message));
    }
    if !args.send {
        eprintln!("Preview only. Add --send to confirm this copy.");
        return Ok(());
    }
    eprintln!(
        "Edits and deletions in RChat will not update the copy. Check the destination and any mentions."
    );
    if input(&format!("Type {} to send", args.destination))? != args.destination {
        eprintln!("Cancelled. No copy sent.");
        return Err(Exit::Cancelled);
    }
    let secret = destination.secret().map_err(refuse)?;
    let http = transport().map_err(refuse)?;
    let upload = if let Some(video) = video {
        let bytes = source.download(&http, &video).await.map_err(refuse)?;
        Some((video, bytes))
    } else {
        None
    };
    // A terminal can sit at the prompt indefinitely. Repeat both the author's
    // authenticated read and the anonymous one after any video transfer.
    if source.review().await.map_err(refuse)? != post {
        eprintln!("The post changed. Preview it again before sending.");
        return Err(Exit::Conflict);
    }
    let transaction = URL_SAFE_NO_PAD.encode(rchat_crypto::hash::sha256(
        format!("{endpoint}\0{description}\0{message}").as_bytes(),
    ));
    match target {
        Target::Matrix { sender, room } => {
            matrix::send(
                &http,
                endpoint,
                sender,
                &secret,
                room,
                &message,
                &transaction,
            )
            .await
        }
        Target::Xmpp { sender, recipient } => {
            xmpp::send(&http, endpoint, sender, &secret, recipient, &message).await
        }
        Target::Mastodon => mastodon::send(&http, endpoint, &secret, &message, &transaction).await,
        Target::PeerTube { channel } => {
            let (video, bytes) = upload.ok_or(Exit::Error)?;
            peertube::send(
                &http,
                endpoint,
                &secret,
                *channel,
                &video.title,
                &message,
                video.mime,
                bytes,
            )
            .await
        }
    }
    .map_err(|message| {
        eprintln!("{message}");
        Exit::UnknownOutcome
    })?;
    eprintln!("Submission accepted by {}.", args.destination);
    Ok(())
}
