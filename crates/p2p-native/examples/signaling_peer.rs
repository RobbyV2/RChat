//! The native end of scripts/p2p_native_peerjs.ts. Signaling goes through the instance.
use rchat_p2p_native::{
    core::{
        host::{Channel, LinkInput, Links, Signal},
        proto::{
            keys::KeyPair,
            limits,
            rng::{Rng, SystemRng},
        },
    },
    peerjs::{Config, Peer},
};
use rchat_route::{Platform, Policy, parse_settings};
use std::{env, error::Error, time::Duration};
use tokio::{task::LocalSet, time::timeout};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(25), exchange()))
        .await?
}

async fn exchange() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let instance = args.next().ok_or("expected instance URL")?.parse()?;
    let interface = args.next().ok_or("expected interface")?.parse()?;
    let browser = args.next().ok_or("expected browser id")?;
    let channel = match args.next().as_deref() {
        Some("rcp1") => Channel::Session,
        Some("rcp1b") => Channel::Bulk,
        _ => return Err("expected label".into()),
    };
    let config = Config {
        instance,
        interface,
        owner: None,
        policy: Policy::new(parse_settings(None), Platform::Runtime),
        servers: vec![],
        allowed_relays: vec![],
        relay_only: false,
        limits: limits::registry().local([]),
    };
    let key = KeyPair::from_seed(SystemRng.bytes());
    let (peer, mut events) = Peer::connect(config, &key).await?;
    peer.listen(&peer.id()).await?;
    println!("{}", peer.id());
    let link = match args.next().as_deref() {
        Some("offer") => peer.dial(&peer.id(), &browser, channel).await?,
        Some("answer") => match events.recv().await {
            Some(LinkInput::Opened {
                link,
                peer,
                channel: ch,
            }) if ch == channel && peer == browser => link,
            _ => return Err("expected incoming PeerJS connection".into()),
        },
        _ => return Err("expected offer or answer".into()),
    };
    let mut data = (0..16384).map(|n| n as u8).collect::<Vec<_>>();
    if events.recv().await
        != Some(LinkInput::Data {
            link,
            frames: vec![data.clone()],
        })
    {
        return Err("PeerJS frame mismatch".into());
    }
    data.reverse();
    peer.send(link, data)?;
    if events.recv().await
        != Some(LinkInput::Data {
            link,
            frames: vec![vec![7]],
        })
    {
        return Err("PeerJS acknowledgement missing".into());
    }
    peer.close(link);
    Ok(())
}
