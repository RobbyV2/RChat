//! Run with 'cargo bench -p rchat-forwarder --bench loopback -- --soak'.
//! Other invocations exercise one round so all-target checks stay fast.
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::future::try_join_all;
use rchat_forwarder::{
    Endpoint, Forwarder, Principal, SecretString, Secrets,
    route::{Hop, Platform, Policy, parse_settings},
};
use std::{net::Ipv4Addr, sync::Arc, time::Duration};
use tokio::{
    io::{self, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::{Instant, sleep_until, timeout},
};
use zeroize::Zeroizing;

struct Local;
impl Secrets for Local {
    fn read(&self, _: &Hop) -> Option<SecretString> {
        None
    }
}

fn rss_kib() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|row| {
            row.strip_prefix("VmRSS:")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
}

async fn connect(endpoint: &Endpoint, port: u16) -> io::Result<TcpStream> {
    let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port().get())).await?;
    socket.set_nodelay(true)?;
    let mut socket = BufReader::new(socket);
    let (user, key) = endpoint.authentication();
    let pair = Zeroizing::new(format!("{user}:{key}"));
    let token = Zeroizing::new(STANDARD.encode(pair.as_bytes()));
    let header = Zeroizing::new(format!(
        "CONNECT localhost:{port} HTTP/1.1\r\nHost: localhost:{port}\r\nProxy-Authorization: Basic {}\r\n\r\n",
        *token
    ));
    socket.write_all(header.as_bytes()).await?;
    let mut lines = String::new();
    while !lines.ends_with("\r\n\r\n") {
        if socket.read_line(&mut lines).await? == 0 || lines.len() > 8192 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if !lines.starts_with("HTTP/1.1 200 ") {
        return Err(io::ErrorKind::ConnectionRefused.into());
    }
    Ok(socket.into_inner())
}

const SIZE: usize = 8192;
async fn exchange(sockets: &mut [TcpStream], round: u64) -> io::Result<()> {
    try_join_all(
        sockets
            .iter_mut()
            .enumerate()
            .map(|(index, socket)| async move {
                let mut data = [0u8; SIZE];
                data[..8].copy_from_slice(&round.to_be_bytes());
                data[8..16].copy_from_slice(&(index as u64).to_be_bytes());
                let mut echo = [0u8; SIZE];
                socket.write_all(&data).await?;
                socket.read_exact(&mut echo).await?;
                if data != echo {
                    return Err(io::Error::other("incorrect echo"));
                }
                Ok(())
            }),
    )
    .await?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let soak = std::env::args().any(|arg| arg == "--soak");
    let (count, rounds) = if soak { (1000usize, 600u64) } else { (10, 1) };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let echo = tokio::spawn(async move {
        while let Ok((mut conn, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = conn.set_nodelay(true);
                let (mut read, mut write) = conn.split();
                let _ = io::copy(&mut read, &mut write).await;
            });
        }
    });
    let policy = Policy::new(parse_settings(None), Platform::Runtime);
    let forwarder = Forwarder::new(policy, Arc::new(Local));
    let endpoint = forwarder
        .listen(Principal::Webview {
            own_ports: vec![port],
        })
        .await?;
    let mut sockets = Vec::with_capacity(count);
    for _ in 0..count {
        sockets.push(timeout(Duration::from_secs(5), connect(&endpoint, port)).await??);
    }
    for _ in 0..3 {
        timeout(Duration::from_secs(20), exchange(&mut sockets, 0)).await??;
    }
    let warm = rss_kib();
    println!("open={count} warm_rss_kib={warm:?}");
    let started = Instant::now();
    let mut latency = Vec::with_capacity(rounds as usize);
    for round in 1..=rounds {
        let start = Instant::now();
        timeout(Duration::from_secs(20), exchange(&mut sockets, round)).await??;
        latency.push(start.elapsed());
        if soak {
            sleep_until(started + Duration::from_secs(round)).await;
        }
        if round % 60 == 0 || round == rounds {
            println!("round={round} rss_kib={:?}", rss_kib());
        }
    }
    latency.sort_unstable();
    let elapsed = started.elapsed();
    let rate = (count * SIZE * 8) as f64 * rounds as f64 / elapsed.as_secs_f64() / 1e6;
    println!(
        "open={count} elapsed={elapsed:?} mbit_each_way={rate:.2} batch_p50={:?} batch_p95={:?} final_rss_kib={:?}",
        latency[latency.len() / 2],
        latency[latency.len() * 95 / 100],
        rss_kib()
    );
    let paused = parse_settings(Some(br#"{"v":1,"mode":"direct","chain":[],"paused":true}"#));
    let changed = forwarder.update(Policy::new(paused, Platform::Runtime));
    assert_eq!(changed.close.len(), count);
    timeout(Duration::from_secs(10), async {
        for mut socket in sockets {
            assert_eq!(socket.read(&mut [0]).await?, 0);
        }
        Ok::<_, io::Error>(())
    })
    .await??;
    echo.abort();
    println!("paused_closed={count}");
    Ok(())
}
