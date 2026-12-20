//! Liveness and readiness of this server's listener.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result, ensure};

use crate::config::AppConfig;

fn destination(mut addr: SocketAddr) -> SocketAddr {
    if addr.ip().is_unspecified() {
        addr.set_ip(match addr.ip() {
            IpAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
        });
    }
    addr
}

pub async fn health(config: &AppConfig, ready: bool) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(4), check(config, ready))
        .await
        .context("Timed out waiting for the local server")?
}

async fn check(config: &AppConfig, ready: bool) -> Result<()> {
    let addr = tokio::net::lookup_host(config.addr())
        .await?
        .next()
        .context("HOST did not resolve to an address")?;
    let addr = destination(addr);
    let mut client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none());
    let scheme = match &config.tls {
        Some(files) => {
            client = client.tls_backend_preconfigured(files.probe_client()?);
            "https"
        }
        None => "http",
    };
    let path = if ready { "ready" } else { "health" };
    let mut response = client
        .build()?
        .get(format!("{scheme}://{addr}/api/v1/{path}"))
        .send()
        .await?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "{path} returned HTTP {}",
        response.status()
    );
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            body.len() + chunk.len() <= 4096,
            "Unexpected {path} response size"
        );
        body.extend_from_slice(&chunk);
    }
    let answer: serde_json::Value = serde_json::from_slice(&body)?;
    ensure!(answer["ok"] == true, "The server failed its {path} check");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, temp_state};
    use crate::server::build_router;

    #[test]
    fn wildcards_use_loopback_and_keep_the_listener_port() {
        for (listen, target) in [
            ("0.0.0.0:3543", "127.0.0.1:3543"),
            ("[::]:3543", "[::1]:3543"),
            ("192.0.2.1:99", "192.0.2.1:99"),
        ] {
            assert_eq!(
                destination(listen.parse().unwrap()),
                target.parse().unwrap()
            );
        }
    }

    #[tokio::test]
    async fn a_draining_server_is_live_but_not_ready() {
        let (state, path) = temp_state("probe").await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = AppConfig::from_map(&[("HOST", "0.0.0.0")][..]).unwrap();
        config.server_port = listener.local_addr().unwrap().port();
        let app = build_router(None, None, &config, state.clone());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        health(&config, false).await.unwrap();
        health(&config, true).await.unwrap();
        state.hub.begin_drain(tokio::time::Instant::now());
        health(&config, false).await.unwrap();
        assert!(
            health(&config, true)
                .await
                .unwrap_err()
                .to_string()
                .contains("503")
        );
        server.abort();
        let _ = server.await;
        done(state, path).await;
    }
}
