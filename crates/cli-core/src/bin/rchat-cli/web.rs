//! One static export, two entry points. The public server only receives the
//! hosted router. The standalone client has no route to the account APIs.
#[path = "web/assets.rs"]
mod assets;
#[path = "web/profile.rs"]
mod profile;
#[path = "web/tls.rs"]
mod tls;

use super::{Exit, Result};
use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use profile::Page;
use rchat_cli_core::account::web::WebFolder;
use rchat_crypto::random;
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
};
use tokio::{net::TcpListener, task::JoinSet};

const CAUTION: &str = "Extensions allowed on this page can see what it shows. Another program that holds this address when you open it could show its own page. Open the address only while rchat-cli web is running.\nBackground push, offline downloads and devices that require native IndexedDB are unavailable in this mode.";
const UNPROTECTED: &str = "Unprotected: anyone on the network path can read and change this page, and encryption is off there.";

#[derive(clap::Args)]
#[command(after_help = CAUTION)]
pub(super) struct Args {
    /// Listen on this IP address. Network access requires TLS or --unprotected-http.
    #[arg(long, short = 'H', default_value = "127.0.0.1")]
    host: IpAddr,
    /// Choose the listening port. The default private port is saved for this data folder.
    #[arg(long, short = 'p')]
    port: Option<u16>,
    /// Use 127.0.0.1 for browsers that cannot open *.localhost.
    #[arg(long)]
    ip_address: bool,
    /// TLS certificate chain in PEM format.
    #[arg(long, requires = "tls_key", conflicts_with = "unprotected_http")]
    tls_cert: Option<PathBuf>,
    /// TLS private key in PEM format.
    #[arg(long, requires = "tls_cert", conflicts_with = "unprotected_http")]
    tls_key: Option<PathBuf>,
    /// Allow unencrypted HTTP beyond loopback. Anyone on the network path can change this page.
    #[arg(long)]
    unprotected_http: bool,
    #[arg(from_global)]
    data_dir: Option<PathBuf>,
}

pub(super) fn embedded() -> bool {
    assets::embedded()
}

#[cfg(feature = "serve")]
pub(super) fn hosted() -> Option<Router> {
    embedded().then(|| {
        Router::new().fallback(async |req: Request| {
            assets::respond(true, req.method(), req.uri().path(), req.headers())
        })
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    label: String,
    port: u16,
}

fn label() -> Result<String> {
    const SYMBOLS: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    Ok(random::array::<26>()
        .map_err(|_| Exit::Error)?
        .into_iter()
        .map(|b| SYMBOLS[(b & 31) as usize] as char)
        .collect())
}

impl Origin {
    fn get(folder: &WebFolder, port: Option<u16>) -> Result<Self> {
        let mut origin = match folder.origin()? {
            Some(bytes) => {
                let value: Origin = serde_json::from_slice(&bytes).map_err(|_| Exit::Refused)?;
                if value.label.len() != 26
                    || !value
                        .label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
                    || value.port == 0
                {
                    return Err(Exit::Refused);
                }
                value
            }
            None => Self {
                label: label()?,
                port: 0,
            },
        };
        if let Some(port) = port
            && port != origin.port
        {
            origin.label = label()?;
            origin.port = port;
        }
        Ok(origin)
    }

    fn save(&self, folder: &WebFolder) -> Result<()> {
        folder.save_origin(&serde_json::to_vec(self).map_err(|_| Exit::Error)?)
    }

    // Never publish either listener before both binds have succeeded. A port
    // conflict retires this label before the user can try again.
    async fn bind(&mut self, folder: &WebFolder) -> Result<Vec<TcpListener>> {
        let pair = async {
            let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, self.port)).await?;
            self.port = v4.local_addr()?.port();
            let mut listeners = vec![v4];
            match TcpListener::bind((Ipv6Addr::LOCALHOST, self.port)).await {
                Ok(v6) => listeners.push(v6),
                Err(e) if ipv6_off(&e) => {}
                Err(e) => return Err(e),
            }
            Ok(listeners)
        }
        .await;
        match pair {
            Ok(listeners) => {
                self.save(folder)?;
                Ok(listeners)
            }
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
                eprintln!(
                    "Another program is using port {}. Don't open your rchat-cli web address until this is fixed.",
                    self.port
                );
                self.label = label()?;
                self.save(folder)?;
                Err(Exit::Conflict)
            }
            Err(_) => {
                eprintln!(
                    "Could not reserve every loopback address. Check the port and network settings."
                );
                Err(Exit::Refused)
            }
        }
    }
}

fn ipv6_off(e: &io::Error) -> bool {
    if e.kind() == io::ErrorKind::AddrNotAvailable {
        return true;
    }
    #[cfg(unix)]
    if e.raw_os_error() == Some(rustix::io::Errno::AFNOSUPPORT.raw_os_error()) {
        return true;
    }
    #[cfg(windows)]
    if e.raw_os_error() == Some(10047) {
        return true;
    }
    false
}

#[cfg(target_os = "macos")]
fn needs_ip() -> bool {
    // On older systems Safari cannot resolve a subdomain of localhost.
    let output = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .output()
            .ok()
            .filter(|result| result.status.success())
            .and_then(|result| String::from_utf8(result.stdout).ok())
    };
    let major = output("/usr/bin/sw_vers", &["-productVersion"])
        .and_then(|v| v.split('.').next()?.parse::<u32>().ok());
    if major.is_some_and(|v| v >= 26) {
        return false;
    }
    let browser = output(
        "/usr/bin/osascript",
        &[
            "-l",
            "JavaScript",
            "-e",
            "ObjC.import('AppKit');$.NSWorkspace.sharedWorkspace.URLForApplicationToOpenURL($.NSURL.URLWithString('http://localhost/')).lastPathComponent.js",
        ],
    );
    browser.is_none_or(|name| name.trim().starts_with("Safari"))
}

#[cfg(not(target_os = "macos"))]
fn needs_ip() -> bool {
    false
}

struct Site {
    authority: String,
    origin: String,
    page: Option<Page>,
    wildcard: Option<SocketAddr>,
}

fn exact(headers: &HeaderMap, name: &str, value: &str) -> bool {
    let mut all = headers.get_all(name).iter();
    all.next().is_some_and(|v| v == value) && all.next().is_none()
}

impl Site {
    fn accepts_host(&self, headers: &HeaderMap) -> bool {
        if exact(headers, "host", &self.authority) {
            return true;
        }
        // A public wildcard listener can be reached through several IPs.
        // Keep the private origin and its storage entirely out of that case.
        let (Some(addr), None) = (self.wildcard, &self.page) else {
            return false;
        };
        let Some(value) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let Ok(asked) = value.parse::<axum::http::uri::Authority>() else {
            return false;
        };
        let Ok(ip) = asked.host().trim_matches(['[', ']']).parse::<IpAddr>() else {
            return false;
        };
        ip.is_ipv4() == addr.is_ipv4()
            && !ip.is_loopback()
            && exact(
                headers,
                "host",
                &authority(asked.host(), addr.port(), self.origin.starts_with("https:")),
            )
    }

    async fn answer(&self, req: Request) -> Response {
        let headers = req.headers();
        let path = req.uri().path();
        if !self.accepts_host(headers)
            || req
                .uri()
                .authority()
                .is_some_and(|a| !exact(headers, "host", a.as_str()))
        {
            return StatusCode::MISDIRECTED_REQUEST.into_response();
        }
        if headers.contains_key("service-worker")
            || exact(headers, "sec-fetch-dest", "serviceworker")
            || matches!(path, "/sw.js" | "/push-sw.js")
        {
            return (StatusCode::NOT_FOUND, [("clear-site-data", "\"storage\"")]).into_response();
        }
        if path == "/api" || path.starts_with("/api/") {
            return StatusCode::NOT_FOUND.into_response();
        }
        if path.starts_with("/.rchat-cli/") {
            let mut response = match &self.page {
                None => StatusCode::NOT_FOUND.into_response(),
                Some(_)
                    if !exact(headers, "sec-fetch-site", "same-origin")
                        || (headers.contains_key(header::ORIGIN)
                            && !exact(headers, "origin", &self.origin))
                        || (*req.method() != Method::GET
                            && !exact(headers, "origin", &self.origin)) =>
                {
                    StatusCode::FORBIDDEN.into_response()
                }
                Some(page) => page.answer(req).await,
            };
            let heads = response.headers_mut();
            heads.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            heads.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            heads.insert(
                "cross-origin-resource-policy",
                HeaderValue::from_static("same-origin"),
            );
            return response;
        }
        assets::respond(false, req.method(), path, headers)
    }

    fn router(self) -> Router {
        let site = Arc::new(self);
        Router::new().fallback(move |req: Request| {
            let site = Arc::clone(&site);
            async move { site.answer(req).await }
        })
    }
}

fn authority(host: &str, port: u16, tls: bool) -> String {
    if port == if tls { 443 } else { 80 } {
        host.to_owned()
    } else {
        format!("{host}:{port}")
    }
}

pub(super) async fn run(args: Args) -> Result<()> {
    let loopback = args.host.is_loopback();
    if !loopback && !args.unprotected_http && args.tls_cert.is_none() {
        eprintln!(
            "Beyond loopback, supply --tls-cert and --tls-key, or explicitly allow --unprotected-http."
        );
        return Err(Exit::Refused);
    }
    if args.ip_address && !loopback {
        eprintln!("--ip-address applies only to loopback.");
        return Err(Exit::Usage);
    }
    let tls = match (&args.tls_cert, &args.tls_key) {
        (Some(cert), Some(key)) => Some(tls::load(cert, key).inspect_err(|_| {
            eprintln!("Check that --tls-cert and --tls-key contain a matching PEM certificate and private key.");
        })?),
        (None, None) => None,
        _ => return Err(Exit::Usage),
    };
    if !embedded() {
        eprintln!(
            "This build has no embedded web app. Install rchat-cli with the bundled static export."
        );
        return Err(Exit::Disabled);
    }
    let (listeners, address, page) = if loopback {
        let root = super::directory(args.data_dir)?;
        let folder = WebFolder::open(&root).inspect_err(|_| {
            eprintln!("Cannot open the private web folder. Check ownership, permissions and other running copies.");
        })?;
        let port = match args.port {
            Some(port) => Some(port),
            None => rchat_cli_core::account::config::Preferences::load(&root)?.port("web.port")?,
        };
        let mut origin = Origin::get(&folder, port)?;
        let listeners = origin.bind(&folder).await?;
        let host = if args.ip_address || needs_ip() {
            eprintln!(
                "Using 127.0.0.1 for browsers that cannot open *.localhost. Other programs may have used this origin."
            );
            "127.0.0.1".to_owned()
        } else {
            format!("{}.localhost", origin.label)
        };
        let address = authority(&host, origin.port, tls.is_some());
        (listeners, address, Some(Page::open(folder)?))
    } else {
        if args.unprotected_http {
            eprintln!("{UNPROTECTED}");
        }
        let listener = TcpListener::bind(SocketAddr::new(args.host, args.port.unwrap_or(0)))
            .await
            .map_err(|_| {
                eprintln!("Could not bind the selected web address.");
                Exit::Conflict
            })?;
        let addr = listener.local_addr().map_err(|_| Exit::Error)?;
        let host = match addr.ip() {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
        };
        (
            vec![listener],
            authority(&host, addr.port(), tls.is_some()),
            None,
        )
    };
    let scheme = if tls.is_some() { "https" } else { "http" };
    let origin = format!("{scheme}://{address}");
    eprintln!("{CAUTION}");
    let wildcard = if args.host.is_unspecified() {
        let addr = listeners[0].local_addr().map_err(|_| Exit::Error)?;
        eprintln!(
            "Listening on {addr}. Open {scheme}://<this computer's IP>:{}/",
            addr.port()
        );
        Some(addr)
    } else {
        eprintln!("Open {origin}/");
        None
    };
    if page.is_none() {
        eprintln!("Network clients keep their sign-ins in memory until the page closes.");
    }
    let app = Site {
        authority: address,
        origin,
        page,
        wildcard,
    }
    .router();
    let mut servers = JoinSet::new();
    for listener in listeners {
        let app = app.clone();
        let tls = tls.clone();
        servers.spawn(async move {
            match tls {
                Some(acceptor) => axum::serve(tls::Https::new(listener, acceptor), app).await,
                None => axum::serve(listener, app).await,
            }
        });
    }
    let stop = crate::stop_signal()?;
    tokio::select! {
        _ = servers.join_next() => Err(Exit::Error),
        _ = stop => Ok(()),
    }
}

#[cfg(test)]
#[path = "web/tests.rs"]
mod tests;
