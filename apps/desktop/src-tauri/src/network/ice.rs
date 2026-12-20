use crate::MAIN;
use rchat_forwarder::{
    Forwarder, SecretString,
    relay::{Grant, RelayPool},
    route::{
        Tag, Target,
        guard::Destination,
        route_conn,
        rtc::{self, Context, Credentials, Server, Stream},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Deserialize)]
pub struct Owner {
    kind: String,
    id: String,
}

impl Owner {
    fn tag(self) -> Option<Tag> {
        if self.id.is_empty() || self.id.len() > 256 || self.id.chars().any(char::is_control) {
            return None;
        }
        match self.kind.as_str() {
            "account" => Some(Tag::Account(self.id)),
            "identity" => Some(Tag::Identity(self.id)),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
pub struct Offer {
    urls: String,
    username: Option<String>,
    credential: Option<String>,
}

impl Offer {
    fn credentials(&self) -> Option<Credentials> {
        Credentials::new(self.username.clone()?, self.credential.clone()?)
    }

    fn server(&self) -> Option<Server> {
        Server::parse(&self.urls, self.credentials())
    }
}

#[derive(Deserialize)]
pub struct Ticket {
    ticket: String,
    expires_at: u64,
}

pub(super) fn events(app: &AppHandle, pool: &RelayPool) {
    let mut renew = pool.subscribe();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match renew.recv().await {
                Ok(request) => {
                    let (kind, id) = match request.owner {
                        Tag::Account(id) => ("account", id),
                        Tag::Identity(id) => ("identity", id),
                    };
                    let _ = app.emit_to(
                        MAIN,
                        "tunnel_renew",
                        json!({
                            "owner":{"kind":kind,"id":id},
                            "host":request.instance.host().as_str(),
                            "port":request.instance.port(),
                        }),
                    );
                }
                Err(_) if renew.is_closed() => break,
                Err(_) => {}
            }
        }
    });
}

// The first request asks whether this route needs a ticket. Only then does
// the signed-in page request one. Login tokens never enter the tunnel pool.
#[tauri::command]
pub async fn network_ice(
    app: AppHandle,
    origin: String,
    owner: Owner,
    servers: Vec<Offer>,
    stream: Option<usize>,
    ticket: Option<Ticket>,
) -> Result<Value, &'static str> {
    const OFF: &str = "Calls are off. No relay is available for proxied calls.";
    let owner = owner.tag().ok_or(OFF)?;
    let url = url::Url::parse(&origin).map_err(|_| OFF)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(OFF);
    }
    let instance = Destination::from_url(&url).ok_or(OFF)?;
    let policy = app.state::<Forwarder>().policy();
    let route = route_conn(
        &policy,
        Target {
            destination: instance.clone(),
            tag: Some(owner.clone()),
        },
    );
    if route.held().is_some() {
        return Err(OFF);
    }
    if route.udp() && !(policy.proxy_set() && instance.host().loopback()) {
        return Ok(json!({"kind":"direct"}));
    }
    if servers.len() > 32 {
        return Err(OFF);
    }
    let builtin = stream
        .and_then(|index| servers.get(index))
        .filter(|o| o.urls.starts_with("turn:") && o.urls.ends_with("?transport=udp"));
    if builtin.is_some() && ticket.is_none() {
        return Ok(json!({"kind":"ticket"}));
    }
    let relay = builtin.and_then(Offer::server);
    let credentials = builtin.and_then(Offer::credentials);
    let expires_at = ticket.as_ref().map_or(0, |t| t.expires_at);
    let grant = ticket.and_then(|t| {
        Grant::new(
            credentials.as_ref()?.for_ice().0,
            SecretString::from(t.ticket),
            t.expires_at,
            url.scheme() == "https",
        )
    });
    let stream = match (&relay, &credentials, &grant) {
        (Some(relay), Some(credentials), Some(_)) => Some(Stream {
            relay: relay.destination().host(),
            instance: &instance,
            owner: &owner,
            credentials,
            expires_at,
        }),
        _ => None,
    };
    let servers: Vec<_> = servers.iter().filter_map(Offer::server).collect();
    let pool = app.state::<RelayPool>();
    #[cfg(desktop)]
    let own_ports =
        crate::server::running(&app).then(|| app.state::<crate::Shell>().settings().server.port);
    #[cfg(mobile)]
    let own_ports: Option<u16> = None;
    let mut tunnels = pool.plan(grant, own_ports.as_slice());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let result = rtc::rtc_for(
        &policy,
        &route,
        &servers,
        Context::App {
            stream,
            tunnels: &mut tunnels,
        },
        now,
    )
    .map_err(|_| OFF)?;
    if !result.relay_only() {
        return Err(OFF);
    }
    let entries: Vec<_> = result
        .servers()
        .iter()
        .filter_map(|server| {
            let (username, credential) = server.credentials?.for_ice();
            Some(json!({"urls":server.url,"username":username,"credential":credential}))
        })
        .collect();
    if entries.is_empty() {
        return Err(OFF);
    }
    Ok(json!({"kind":"relay","servers":entries}))
}
