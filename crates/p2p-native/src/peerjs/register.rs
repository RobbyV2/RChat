use super::{FRAME_MAX, config::Plan};
use crate::socket::{self, Socket};
use futures_util::StreamExt;
use rchat_p2p::{
    host::Local,
    proto::{
        bytes::hex,
        keys::{self, KeyPair},
        rng::{Rng, SystemRng},
    },
};
use rchat_wire::peerjs::KEY;
use serde_json::Value;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

pub(super) fn valid(challenge: &str) -> bool {
    challenge.split_once('.').is_some_and(|(ts, mac)| {
        (1..=15).contains(&ts.len())
            && ts.bytes().all(|b| b.is_ascii_digit())
            && mac.len() == 32
            && mac
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

async fn challenge(plan: &Plan) -> Result<Option<String>, Local> {
    let failed = || Local::new("PeerJS challenge unavailable");
    let url = plan
        .instance
        .join("/peerjs/peerjs/challenge")
        .map_err(|_| failed())?;
    let mut response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(plan.wait)
        .build()
        .map_err(|_| failed())?
        .get(url)
        .send()
        .await
        .map_err(|_| failed())?;
    // Older signaling services have no challenge endpoint.
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(failed());
    }
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| failed())? {
        if chunk.len() + bytes.len() > 128 {
            return Err(failed());
        }
        bytes.extend_from_slice(&chunk);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| failed())?.trim();
    if !valid(text) {
        return Err(failed());
    }
    Ok(Some(text.to_owned()))
}

pub(super) async fn register(plan: &Plan, dk: &KeyPair) -> Result<(String, Socket), Local> {
    let challenge = challenge(plan).await?;
    for id in keys::peer_ids(&dk.pk) {
        let token = match &challenge {
            Some(c) => keys::join_token(dk, &id, c),
            None => hex(&SystemRng.bytes::<8>()),
        };
        if let Some(socket) = reserve(plan, &id, &token).await? {
            return Ok((id, socket));
        }
    }
    Err(Local::new("PeerJS device id already in use"))
}

pub(super) async fn reserve(plan: &Plan, id: &str, token: &str) -> Result<Option<Socket>, Local> {
    let mut url = socket::endpoint(&plan.instance, "/peerjs/peerjs")?;
    url.query_pairs_mut()
        .append_pair("key", KEY)
        .append_pair("id", id)
        .append_pair("token", token);
    let mut socket = socket::connect(url, None, FRAME_MAX, plan.wait).await?;
    let first = timeout(plan.wait, socket.next())
        .await
        .map_err(|_| Local::new("PeerJS registration timed out"))?;
    if let Some(Ok(Message::Text(frame))) = first
        && let Ok(reply) = serde_json::from_str::<Value>(&frame)
    {
        match reply["type"].as_str() {
            Some("OPEN") => return Ok(Some(socket)),
            Some("ID-TAKEN") => return Ok(None),
            _ => (),
        }
    }
    Err(Local::new("PeerJS registration failed"))
}
