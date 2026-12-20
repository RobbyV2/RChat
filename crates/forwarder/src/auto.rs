//! Resolve the system or PAC decision before admission. Only an explicit DIRECT
//! result is direct. Failure to read, parse, evaluate or reach a proxy holds traffic.
use super::ProxyState as Error;
use boa_engine::{Context, Script, Source, module::IdleModuleLoader};
use proxy_watch::{Effective, PacSource, ProxyConfig, ProxyScheme, ProxyStep};
use rchat_route::{
    Hop, Path, Protocol,
    guard::{Destination, Host},
};
use std::{num::NonZeroU16, rc::Rc, sync::Arc, time::Duration};
use tokio::{
    runtime::Handle,
    sync::{Mutex, Semaphore},
    task::spawn_blocking,
    time::{Instant, timeout_at},
};
use url::Url;

const PAC_MAX: usize = 1024 * 1024;
const WATCHDOG: Duration = Duration::from_secs(1);
static EVALUATORS: Semaphore = Semaphore::const_new(2);

struct Cached<T> {
    until: Instant,
    value: Result<T, Error>,
}

#[derive(Default)]
pub(super) struct Automatic {
    system: Mutex<Option<Cached<Arc<ProxyConfig>>>>,
    script: Mutex<Option<(Url, Cached<Arc<str>>)>>,
}

impl Automatic {
    pub async fn resolve(&self, path: &Path, dest: &Destination) -> Result<Path, Error> {
        let url = Url::parse(&format!(
            "https://{}:{}/",
            dest.host().as_str(),
            dest.port()
        ))
        .map_err(|_| Error::Refused)?;
        let script = match path {
            Path::Pac(source) => self.fetch(source).await?,
            Path::System => {
                let config = self.system().await?;
                match config.effective() {
                    Effective::Pac(PacSource::Url(source)) => self.fetch(source).await?,
                    Effective::Pac(PacSource::Inline(text)) => Arc::from(text.as_str()),
                    Effective::AutoDetect => {
                        #[cfg(target_os = "linux")]
                        {
                            // Resolve the conventional WPAD host via the OS search domains
                            // only if the system's own proxy store requested discovery.
                            self.fetch(&Url::parse("http://wpad/wpad.dat").unwrap())
                                .await?
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            return spawn_blocking(move || discover(&config, &url))
                                .await
                                .map_err(|_| Error::Refused)?;
                        }
                    }
                    Effective::Manual(_) | Effective::Direct => {
                        return selected(proxy_watch::resolve(&config, &url));
                    }
                    _ => return Err(Error::Refused),
                }
            }
            _ => return Err(Error::Refused),
        };
        evaluate(script, url, dest.host().as_str().to_owned()).await
    }

    async fn system(&self) -> Result<Arc<ProxyConfig>, Error> {
        let mut cache = self.system.lock().await;
        if let Some(old) = &*cache
            && old.until > Instant::now()
        {
            return old.value.clone();
        }
        let value = spawn_blocking(system_config)
            .await
            .map_err(|_| Error::Refused)?;
        *cache = Some(Cached {
            until: Instant::now() + Duration::from_secs(60),
            value: value.clone(),
        });
        value
    }

    async fn fetch(&self, url: &Url) -> Result<Arc<str>, Error> {
        let mut cache = self.script.lock().await;
        if let Some((last, old)) = &*cache
            && last == url
            && old.until > Instant::now()
        {
            return old.value.clone();
        }
        let value = download(url).await;
        *cache = Some((
            url.clone(),
            Cached {
                until: Instant::now() + Duration::from_secs(15 * 60),
                value: value.clone(),
            },
        ));
        value
    }
}

fn system_config() -> Result<Arc<ProxyConfig>, Error> {
    let config = match proxy_watch::read() {
        Ok(config) => config,
        #[cfg(target_os = "linux")]
        Err(proxy_watch::Error::Unsupported) => {
            let env = proxy_watch::ProxyEnv::from_env().map_err(|_| Error::Refused)?;
            if !env.is_configured() {
                return Err(Error::Refused);
            }
            env.to_config()
        }
        Err(_) => return Err(Error::Refused),
    };
    if !config.unreadable.is_empty() || !config.rejected().is_empty() {
        return Err(Error::Refused);
    }
    Ok(Arc::new(config))
}

#[cfg(any(windows, target_os = "macos", target_os = "ios", target_os = "android"))]
fn discover(config: &ProxyConfig, url: &Url) -> Result<Path, Error> {
    use proxy_watch::pac::NativePacResolver;
    #[cfg(windows)]
    let native = NativePacResolver::new()
        .map_err(|_| Error::Refused)?
        .with_wpad(true);
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let native = NativePacResolver::new().with_wpad(true);
    #[cfg(target_os = "android")]
    let native = NativePacResolver::new();
    selected(native.resolve_config(config, url))
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "macos",
    target_os = "ios",
    target_os = "android"
)))]
fn discover(_: &ProxyConfig, _: &Url) -> Result<Path, Error> {
    Err(Error::Refused)
}

fn checked_host(name: &str) -> Result<Host, Error> {
    let host = Host::parse(name).ok_or(Error::Refused)?;
    let name = host.as_str();
    if matches!(name, "onion" | "i2p") || name.ends_with(".onion") || name.ends_with(".i2p") {
        return Err(Error::Refused);
    }
    Ok(host)
}

fn selected(steps: Result<Vec<ProxyStep>, proxy_watch::Error>) -> Result<Path, Error> {
    let steps = steps.map_err(|_| Error::Refused)?;
    match steps.first() {
        Some(ProxyStep::Direct) => Ok(Path::Direct),
        Some(ProxyStep::Proxy(proxy)) => {
            if proxy.auth.is_some() {
                return Err(Error::Auth);
            }
            let protocol = match proxy.scheme {
                ProxyScheme::Http => Protocol::Http { tls: false },
                ProxyScheme::Https => Protocol::Http { tls: true },
                ProxyScheme::Socks4 | ProxyScheme::Socks4a => Protocol::Socks4a,
                ProxyScheme::Socks5 | ProxyScheme::Socks5h => Protocol::Socks5 { remote_dns: true },
                _ => return Err(Error::Refused),
            };
            Ok(Path::Hops(vec![Hop::External {
                host: checked_host(&proxy.host.to_string())?,
                port: NonZeroU16::new(proxy.port).ok_or(Error::Refused)?,
                id: "automatic".into(),
                user: None,
                protocol,
            }]))
        }
        _ => Err(Error::Refused),
    }
}

async fn download(url: &Url) -> Result<Arc<str>, Error> {
    if url.as_str().len() > 4096
        || !matches!(url.scheme(), "http" | "https")
        || url.password().is_some()
        || !url.username().is_empty()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(Error::Refused);
    }
    checked_host(url.host_str().ok_or(Error::Refused)?)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| Error::Unreachable)?;
    let mut response = client
        .get(url.clone())
        .send()
        .await
        .map_err(|_| Error::Unreachable)?;
    if response.status() != reqwest::StatusCode::OK
        || response
            .content_length()
            .is_some_and(|n| n > PAC_MAX as u64)
    {
        return Err(Error::Refused);
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unreachable)? {
        if chunk.len() > PAC_MAX - data.len() {
            return Err(Error::Refused);
        }
        data.extend_from_slice(&chunk);
    }
    std::str::from_utf8(&data)
        .map(Arc::from)
        .map_err(|_| Error::Refused)
}

async fn evaluate(script: Arc<str>, url: Url, host: String) -> Result<Path, Error> {
    if script.len() > PAC_MAX {
        return Err(Error::Refused);
    }
    let permit = EVALUATORS.acquire().await.map_err(|_| Error::Refused)?;
    let deadline = Instant::now() + WATCHDOG;
    let worker = spawn_blocking(move || {
        let _permit = permit;
        // A fresh realm shares no state with the next destination. IdleModuleLoader
        // explicitly disables Boa's default file loader. No job queue or host I/O.
        let mut context = Context::builder()
            .module_loader(Rc::new(IdleModuleLoader))
            .build()
            .map_err(|_| Error::Refused)?;
        let limits = context.runtime_limits_mut();
        limits.set_loop_iteration_limit(100_000);
        limits.set_recursion_limit(64);
        limits.set_stack_size_limit(4096);
        // Both arguments are generated from a parsed Destination, never a page URL.
        let source = format!(
            "{}\n;{}\n;FindProxyForURL({:?}, {:?})",
            include_str!("pac.js"),
            script,
            url.as_str(),
            host
        );
        let compiled = Script::parse(Source::from_bytes(&source), None, &mut context)
            .map_err(|_| Error::Refused)?;
        let result = Handle::current()
            .block_on(timeout_at(deadline, compiled.evaluate_async(&mut context)))
            .map_err(|_| Error::Refused)?
            .map_err(|_| Error::Refused)?;
        let result = result.as_string().ok_or(Error::Refused)?;
        if result.len() > 4096 {
            return Err(Error::Refused);
        }
        let result = result.to_std_string().map_err(|_| Error::Refused)?;
        // Never skip a malformed first choice or retry a failed proxy as DIRECT.
        let first = result.split(';').next().unwrap_or_default().trim();
        if first.is_empty() || first.contains('@') {
            return Err(Error::Refused);
        }
        selected(proxy_watch::pac::parse_find_proxy_result(first))
    });
    timeout_at(deadline, worker)
        .await
        .map_err(|_| Error::Refused)?
        .map_err(|_| Error::Refused)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use proxy_watch::ProxyEnv;

    async fn answer(body: &str) -> Result<Path, Error> {
        evaluate(
            Arc::from(format!("function FindProxyForURL(url, host) {{ {body} }}")),
            Url::parse("https://chat.invalid/").unwrap(),
            "chat.invalid".into(),
        )
        .await
    }

    #[tokio::test]
    async fn pac_helpers_do_not_resolve_or_expose_local_addresses() {
        let route = answer(r#"
            if (typeof pacNow !== 'undefined' || typeof pacBetween !== 'undefined')
                throw Error();
            alert('discarded');
            if (dnsResolve(host) !== null || isResolvable(host) || myIpAddress() !== '127.0.0.1')
                throw Error();
            if (shExpMatch(url, 'https://*.invalid/') && dnsDomainIs(host, '.invalid') &&
                dnsDomainLevels(host) == 1 && !isPlainHostName(host) && localHostOrDomainIs('chat',host) &&
                isInNet('10.2.3.4','10.0.0.0','255.0.0.0') && timeRange(0,23,'GMT') &&
                dateRange('JAN','DEC') && weekdayRange('SUN','SAT'))
                return 'SOCKS5 edge.test:8111; DIRECT';
            return 'DIRECT';
        "#).await.unwrap();
        let Path::Hops(hops) = route else {
            panic!("expected a SOCKS proxy")
        };
        assert!(
            matches!(&hops[..], [Hop::External { protocol: Protocol::Socks5 { remote_dns: true }, host, port, .. }]
            if host.as_str() == "edge.test" && port.get() == 8111)
        );
    }

    #[tokio::test]
    async fn invalid_pac_never_falls_through_to_direct() {
        for result in [
            "",
            "BOGUS; DIRECT",
            "PROXY edge:0; DIRECT",
            "PROXY hidden.onion:42",
            "PROXY user@host:1080; DIRECT",
            "PROXY [bad; DIRECT",
        ] {
            assert!(
                answer(&format!("return '{result}'")).await.is_err(),
                "{result}"
            );
        }
        assert!(answer("return 1").await.is_err());
        assert!(matches!(answer("return 'DIRECT'").await, Ok(Path::Direct)));
    }

    #[tokio::test]
    async fn pac_loop_cannot_hold_the_executor() {
        let start = Instant::now();
        assert!(answer("while(true) {}").await.is_err());
        assert!(start.elapsed() < WATCHDOG + Duration::from_millis(500));
    }

    #[tokio::test]
    async fn system_uses_cached_proxy_and_bypass_settings() {
        let config = ProxyEnv::from_vars([
            ("https_proxy", "http://proxy.example:8080"),
            ("no_proxy", "skip.test"),
        ])
        .unwrap()
        .to_config();
        let auto = Automatic::default();
        *auto.system.lock().await = Some(Cached {
            until: Instant::now() + Duration::from_secs(20),
            value: Ok(Arc::new(config)),
        });
        assert!(matches!(
            auto.resolve(&Path::System, &Destination::new("skip.test", 443).unwrap())
                .await,
            Ok(Path::Direct)
        ));
        assert!(matches!(
            auto.resolve(&Path::System, &Destination::new("echo.test", 443).unwrap())
                .await,
            Ok(Path::Hops(_))
        ));
    }
}
