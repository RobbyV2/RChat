use crate::{Endpoint, Forwarder, Principal, ProxyState, route::Tag};
use reqwest::{ClientBuilder, Proxy};
use std::sync::Arc;

/// The local entry outlives the HTTP connection pool. Use one per account.
/// Even a pool created while direct must honor a later pause or proxy change.
/// Every new TCP connection, including a redirect, goes through admission.
#[derive(Clone)]
pub struct RoutedClient {
    _endpoint: Arc<Endpoint>,
    proxy: Proxy,
}

impl Forwarder {
    pub async fn client(
        &self,
        owner: Option<Tag>,
        own_ports: Vec<u16>,
    ) -> Result<RoutedClient, ProxyState> {
        let principal = match owner {
            Some(tag) => Principal::Account { tag, own_ports },
            None => Principal::Shell { own_ports },
        };
        let endpoint = self
            .listen(principal)
            .await
            .map_err(|_| ProxyState::Unreachable)?;
        let (user, pass) = endpoint.authentication();
        let proxy = Proxy::all(format!(
            "socks5h://{user}:{pass}@127.0.0.1:{}",
            endpoint.port()
        ))
        .map_err(|_| ProxyState::Refused)?;
        Ok(RoutedClient {
            _endpoint: Arc::new(endpoint),
            proxy,
        })
    }
}

impl RoutedClient {
    pub fn apply(&self, builder: ClientBuilder) -> ClientBuilder {
        builder.no_proxy().proxy(self.proxy.clone())
    }
}
