//! Single-use native sign-in. Browser traffic only carries a random state,
//! a PKCE challenge and a code. The verifier stays in the client process.
use super::{Client, Exit, Origin, Result, Secret, requests};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_identity::pkce;
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use url::Url;
use zeroize::Zeroizing;

fn random() -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(rchat_crypto::random::array::<32>().map_err(|_| Exit::Error)?))
}

struct Login {
    verifier: Secret<String>,
    state: String,
    port: u16,
}

impl Login {
    fn start(&self, origin: &Origin, provider: &str) -> Result<Url> {
        if self.port < 1024
            || provider.is_empty()
            || !provider
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err(Exit::Usage);
        }
        let mut url = origin
            .path(["api", "v1", "auth", "oidc", provider, "start"])
            .ok_or(Exit::Usage)?;
        url.query_pairs_mut()
            .append_pair("return", "loopback")
            .append_pair("port", &self.port.to_string())
            .append_pair("challenge", &pkce::challenge_of(self.verifier.expose()))
            .append_pair("state", &self.state);
        Ok(url)
    }

    fn parse(&self, header: &str) -> Option<Result<Secret<String>>> {
        let mut lines = header.strip_suffix("\r\n\r\n")?.split("\r\n");
        let query = lines
            .next()?
            .strip_prefix("GET /sso?")?
            .strip_suffix(" HTTP/1.1")?;
        if query.contains([' ', '#']) {
            return None;
        }
        let mut host = None;
        for line in lines {
            let (key, value) = line.split_once(':')?;
            if key.eq_ignore_ascii_case("host") && host.replace(value.trim()).is_some() {
                return None;
            }
        }
        if host? != format!("127.0.0.1:{}", self.port) {
            return None;
        }
        let (mut state, mut code, mut denied) = (None, None, false);
        for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match name.as_ref() {
                "state" if state.is_none() => state = Some(value),
                "code" if code.is_none() => code = Some(value),
                "error" if !denied => denied = true,
                _ => return None,
            }
        }
        if state? != self.state {
            return None;
        }
        match code {
            None if denied => Some(Err(Exit::Cancelled)),
            Some(code)
                if !denied && code.len() == 64 && code.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                Some(Ok(Secret::new(code.into_owned())))
            }
            _ => None,
        }
    }

    async fn request(&self, mut stream: TcpStream) -> Option<Result<Secret<String>>> {
        let mut buf = Zeroizing::new([0u8; 8192]);
        let mut read = 0;
        while !buf[..read].ends_with(b"\r\n\r\n") {
            let count = stream.read(&mut buf[read..]).await.ok()?;
            if count == 0 {
                return None;
            }
            read += count;
        }
        let result = self.parse(std::str::from_utf8(&buf[..read]).ok()?);
        let (status, message) = match &result {
            Some(Ok(_)) => (
                "200 OK",
                "Return to rchat-cli to finish signing in. You can close this tab.",
            ),
            Some(Err(_)) => (
                "200 OK",
                "The sign-in was cancelled. You can close this tab.",
            ),
            None => (
                "400 Bad Request",
                "This request does not match the pending sign-in.",
            ),
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
            message.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        result
    }

    async fn wait(&self, listener: TcpListener) -> Result<Secret<String>> {
        loop {
            let (socket, remote) = listener.accept().await.map_err(|_| Exit::Error)?;
            if remote.ip().is_loopback()
                && let Ok(Some(result)) =
                    timeout(Duration::from_secs(2), self.request(socket)).await
            {
                return result;
            }
        }
    }
}

pub(super) async fn authorize(
    client: &Client,
    provider: &str,
    port: Option<u16>,
    browser: bool,
) -> Result<(Secret<String>, Secret<String>)> {
    let auth = client
        .api()
        .instance()
        .send()
        .await
        .map_err(requests::failure)?
        .value
        .auth;
    if !auth.providers.iter().any(|p| p.id == provider) {
        eprintln!("Choose one of the sign-in providers advertised by this site.");
        for item in auth.providers {
            eprintln!("  {}  {}", super::name(&item.id), super::name(&item.name));
        }
        return Err(Exit::Usage);
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.unwrap_or(0)))
        .await
        .map_err(|_| {
            eprintln!("Could not listen on the local sign-in port. Choose a different --sso-port.");
            Exit::Busy
        })?;
    let login = Login {
        port: listener.local_addr().map_err(|_| Exit::Error)?.port(),
        state: random()?,
        verifier: Secret::new(random()?),
    };
    let origin = Origin::parse(client.origin()).ok_or(Exit::Usage)?;
    let start = login.start(&origin, provider)?;
    eprintln!("Open this address in your own browser to sign in.\n{start}");
    if browser {
        // The browser needs the desktop session, never the caller's RChat
        // credentials or other environment secrets.
        use std::process::Stdio;
        for mut command in open::commands(start.as_str()) {
            command
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            for key in [
                "PATH",
                "HOME",
                "USER",
                "LANG",
                "DISPLAY",
                "XAUTHORITY",
                "WAYLAND_DISPLAY",
                "XDG_RUNTIME_DIR",
                "XDG_CURRENT_DESKTOP",
                "DBUS_SESSION_BUS_ADDRESS",
                "USERPROFILE",
                "SystemRoot",
                "APPDATA",
                "LOCALAPPDATA",
                "TEMP",
                "TMP",
            ] {
                if let Some(value) = std::env::var_os(key) {
                    command.env(key, value);
                }
            }
            if let Ok(mut child) = command.spawn() {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                break;
            }
        }
    }
    let code = tokio::select! {
        result = timeout(Duration::from_secs(600), login.wait(listener)) => result.map_err(|_| {
            eprintln!("Sign-in timed out. Run account login again.");
            Exit::Cancelled
        })??,
        _ = tokio::signal::ctrl_c() => return Err(Exit::Cancelled),
    };
    Ok((code, login.verifier))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_is_bound_to_the_address_and_state() {
        let login = Login {
            port: 8462,
            state: random().unwrap(),
            verifier: Secret::new(random().unwrap()),
        };
        let origin = Origin::parse("example.org").unwrap();
        let url = login.start(&origin, "work").unwrap();
        assert_eq!(url.path(), "/api/v1/auth/oidc/work/start");
        assert!(origin.owns(&url));
        assert!(!url.as_str().contains(login.verifier.expose()));
        assert!(url.query_pairs().any(
            |(key, val)| key == "challenge" && pkce::verifier_ok(login.verifier.expose(), &val)
        ));
        assert!(login.start(&origin, "../another").is_err());
        let code = "a".repeat(64);
        let request = format!(
            "GET /sso?state={}&code={code} HTTP/1.1\r\nHost: 127.0.0.1:8462\r\n\r\n",
            login.state
        );
        assert_eq!(login.parse(&request).unwrap().unwrap().expose(), &code);
        for other in [
            request.replace("8462", "8463"),
            request.replace("127.0.0.1", "other.test"),
            request.replace("state=", "state=wrong"),
            request.replace("&code=", "&state=a&code="),
            request.replace("&code=", "&error=failed&code="),
            request.replace("GET /sso", "POST /sso"),
            request.replace("GET /sso", "GET /other"),
            request.replace(&code, "abc"),
        ] {
            assert!(login.parse(&other).is_none());
        }
        let error = request.replace(&format!("code={code}"), "error=denied");
        assert!(matches!(login.parse(&error), Some(Err(Exit::Cancelled))));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn unrelated_request_does_not_end_the_pending_login() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let login = Login {
            port: addr.port(),
            state: random().unwrap(),
            verifier: Secret::new(random().unwrap()),
        };
        let code = "f".repeat(64);
        let browser = async {
            for (state, status) in [("other", "400"), (login.state.as_str(), "200")] {
                let mut stream = TcpStream::connect(addr).await.unwrap();
                let header =
                    format!("GET /sso?code={code}&state={state} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
                stream.write_all(header.as_bytes()).await.unwrap();
                let mut reply = String::new();
                stream.read_to_string(&mut reply).await.unwrap();
                assert!(reply.starts_with(&format!("HTTP/1.1 {status}")));
                assert!(!reply.contains(&code));
                assert!(reply.contains("Cache-Control: no-store"));
            }
        };
        let (result, _) = tokio::join!(
            timeout(Duration::from_secs(5), login.wait(listener)),
            browser
        );
        assert_eq!(result.unwrap().unwrap().expose(), &code);
        assert!(TcpStream::connect(addr).await.is_err());
    }
}
