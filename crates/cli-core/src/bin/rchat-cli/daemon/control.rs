//! One authenticated JSON-RPC exchange per connection. Never retry a write
//! after sending it, even when the peer disappears before acknowledging it.
use super::{
    Exit, Result, SessionAction, local, platform,
    sessions::{self, Handle, Target, View},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    io::IsTerminal,
    path::Path,
    process::Child,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{sleep, timeout},
};

pub(super) const WAIT: Duration = Duration::from_secs(12);
pub(super) const STEP: Duration = Duration::from_millis(100);
pub(super) const RPC: Duration = Duration::from_secs(3);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    jsonrpc: String,
    id: u64,
    method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    params: Option<Target>,
}

#[derive(Deserialize)]
struct Reply<T> {
    jsonrpc: String,
    id: u64,
    result: Option<T>,
    error: Option<Failure>,
}

#[derive(Serialize, Deserialize)]
struct Failure {
    code: i32,
    message: String,
}

const SESSION_METHODS: &[(&str, SessionAction)] = &[
    ("session.show", SessionAction::Show),
    ("session.park", SessionAction::Park),
    ("session.start", SessionAction::Start),
    ("session.reconnect", SessionAction::Reconnect),
];

fn methods() -> Vec<&'static str> {
    ["rpc.discover", "accounts", "daemon.status", "daemon.stop"]
        .into_iter()
        .chain(SESSION_METHODS.iter().map(|&(method, _)| method))
        .collect()
}

fn rejection(exit: Exit) -> Failure {
    let (code, message) = match exit {
        Exit::Missing => (-32001, "Account not found"),
        Exit::Busy => (-32002, "Account busy"),
        Exit::SignIn => (-32003, "Sign in required"),
        Exit::Disabled => (-32601, "Method not found"),
        Exit::Usage => (-32602, "Invalid parameters"),
        _ => (-32603, "Operation failed"),
    };
    Failure {
        code,
        message: message.into(),
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Status {
    pub pid: u32,
    pub uptime_seconds: u64,
    pub memory_kib: Option<u64>,
    pub attached_clients: usize,
    pub desktop: bool,
    pub accounts: Vec<(String, String)>,
    #[serde(default)]
    pub identities: Vec<String>,
    pub call: Option<serde_json::Value>,
}

async fn dispatch(req: Request, mut status: Status, sessions: &[Handle]) -> Result<Value> {
    if let Some((_, action)) = SESSION_METHODS.iter().find(|(name, _)| *name == req.method) {
        return Ok(json!(
            sessions::apply(sessions, req.params.ok_or(Exit::Usage)?, *action).await?
        ));
    }
    match (req.method.as_str(), req.params) {
        ("daemon.status" | "daemon.stop", None) => {
            for handle in sessions {
                let view = handle.view();
                status.accounts.push((view.account, view.connection));
                status.identities.extend(handle.identities());
            }
            Ok(json!(status))
        }
        ("rpc.discover", None) => Ok(json!(methods())),
        ("accounts", None) => Ok(json!(sessions.iter().map(Handle::view).collect::<Vec<_>>())),
        ("daemon.status" | "daemon.stop" | "accounts" | "rpc.discover", _) => Err(Exit::Usage),
        _ => Err(Exit::Disabled),
    }
}

pub(super) async fn respond(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    key: Arc<zeroize::Zeroizing<[u8; 32]>>,
    status: Status,
    sessions: Arc<[Handle]>,
) -> Result<bool> {
    local::authenticate(&mut socket, &key, true).await?;
    let req: Request = local::read(&mut socket).await?;
    if req.jsonrpc != "2.0" {
        return Err(Exit::Usage);
    }
    let id = req.id;
    let stop = req.method == "daemon.stop";
    let (reply, shutdown) = match dispatch(req, status, &sessions).await {
        Ok(result) => (json!({"jsonrpc":"2.0","id":id,"result":result}), stop),
        Err(e) => (json!({"jsonrpc":"2.0","id":id,"error":rejection(e)}), false),
    };
    local::send(&mut socket, &reply).await?;
    Ok(shutdown)
}

async fn exchange<T: DeserializeOwned>(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    method: &str,
    params: Option<Target>,
    write: bool,
) -> Result<T> {
    let rpc = async {
        local::send(
            &mut stream,
            &Request {
                jsonrpc: "2.0".into(),
                id: 1,
                method: method.into(),
                params,
            },
        )
        .await?;
        let reply: Reply<T> = local::read(&mut stream).await?;
        if reply.jsonrpc != "2.0" || reply.id != 1 {
            return Err(Exit::Refused);
        }
        Ok(reply)
    };
    let result = timeout(RPC, rpc).await.unwrap_or(Err(Exit::Unreachable));
    let reply = result.map_err(|e| if write { Exit::UnknownOutcome } else { e })?;
    match (reply.result, reply.error) {
        (Some(value), None) => Ok(value),
        (None, Some(error)) => Err(match error.code {
            -32001 => Exit::Missing,
            -32002 => Exit::Busy,
            -32003 => Exit::SignIn,
            -32601 => Exit::Disabled,
            -32602 => Exit::Usage,
            _ if write => Exit::UnknownOutcome,
            _ => Exit::Error,
        }),
        _ if write => Err(Exit::UnknownOutcome),
        _ => Err(Exit::Refused),
    }
}

async fn request(stream: impl AsyncRead + AsyncWrite + Unpin, stop: bool) -> Result<Status> {
    let method = if stop { "daemon.stop" } else { "daemon.status" };
    let status: Status = exchange(stream, method, None, stop).await?;
    if status.pid == 0 {
        return Err(if stop {
            Exit::UnknownOutcome
        } else {
            Exit::Refused
        });
    }
    Ok(status)
}

pub(super) async fn accounts(root: &Path) -> Result<Vec<View>> {
    let stream = connect(root, None).await?.ok_or(Exit::Missing)?;
    exchange(stream, "accounts", None, false).await
}

pub(super) async fn discover(root: &Path) -> Result<Vec<String>> {
    let stream = connect(root, None).await?.ok_or(Exit::Missing)?;
    exchange(stream, "rpc.discover", None, false).await
}

pub(super) async fn session(root: &Path, target: Target, operation: SessionAction) -> Result<View> {
    let stream = connect(root, None).await?.ok_or(Exit::Missing)?;
    let method = SESSION_METHODS
        .iter()
        .find(|(_, action)| *action == operation)
        .ok_or(Exit::Usage)?
        .0;
    exchange(
        stream,
        method,
        Some(target),
        operation != SessionAction::Show,
    )
    .await
}

pub(super) async fn wait_for(
    root: &Path,
    mut child: Option<&mut Child>,
    stop: bool,
) -> Result<Option<Status>> {
    let Some(stream) = connect(root, child.as_deref_mut()).await? else {
        return Ok(None);
    };
    let status = request(stream, stop).await?;
    if child.as_ref().is_some_and(|c| c.id() != status.pid) {
        return Err(Exit::Busy);
    }
    Ok(Some(status))
}

async fn connect(root: &Path, mut child: Option<&mut Child>) -> Result<Option<platform::Client>> {
    let begin = Instant::now();
    let mut warned = false;
    loop {
        if let Some(child) = child.as_deref_mut()
            && let Some(status) = child.try_wait().map_err(|_| Exit::Error)?
        {
            return Err(match status.code() {
                Some(2) => Exit::Usage,
                Some(4) => Exit::SignIn,
                Some(5) => Exit::Refused,
                Some(6) => Exit::Busy,
                Some(11) => Exit::Disabled,
                Some(15) => Exit::Limit,
                _ => Exit::Error,
            });
        }
        // While our own child is starting it must be able to acquire the lock.
        // A status/stop client checks it first to disregard crash leftovers.
        if child.is_none() {
            match local::lock(root) {
                Ok(_) => return Ok(None),
                Err(Exit::Busy) => (),
                Err(e) => return Err(e),
            }
        }
        let remaining = WAIT.saturating_sub(begin.elapsed());
        if remaining.is_zero() {
            return Err(Exit::Unreachable);
        }
        match timeout(RPC.min(remaining), local::connect(root)).await {
            Ok(Ok(socket)) => return Ok(Some(socket)),
            Ok(Err(Exit::Busy | Exit::Missing)) => (),
            Ok(Err(Exit::Refused | Exit::Unreachable)) if child.is_some() => (),
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(Exit::Unreachable),
        }
        if begin.elapsed() >= WAIT {
            return Err(Exit::Unreachable);
        }
        if !warned && begin.elapsed() > Duration::from_secs(1) && std::io::stderr().is_terminal() {
            warned = true;
            eprintln!("Waiting for the daemon to start or finish shutting down …");
        }
        sleep(STEP).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn status() -> Status {
        Status {
            pid: std::process::id(),
            uptime_seconds: 2,
            memory_kib: None,
            attached_clients: 0,
            desktop: true,
            accounts: vec![("ann@example".to_owned(), "connected".to_owned())],
            identities: vec!["ann@example/main".to_owned()],
            call: Some(serde_json::json!({"client":17, "mic":false})),
        }
    }

    #[tokio::test]
    async fn authenticated_status_and_stop_are_distinct() {
        for stop in [false, true] {
            let (mut client, server) = tokio::io::duplex(1024);
            let key = std::sync::Arc::new(zeroize::Zeroizing::new([8; 32]));
            let (response, shutdown) = tokio::join!(
                async {
                    local::authenticate(&mut client, &key, false).await.unwrap();
                    request(client, stop).await
                },
                respond(server, key.clone(), status(), Arc::from([]))
            );
            let result = response.unwrap();
            assert_eq!(result.pid, std::process::id());
            assert_eq!(result.identities, status().identities);
            assert_eq!(result.call, status().call);
            assert_eq!(shutdown, Ok(stop));
        }
    }

    #[tokio::test]
    async fn authenticated_controls_target_only_the_exact_session() {
        let (ann, mut worker) = Handle::new("ann@example".into(), "https://example".into());
        let (other, mut untouched) = Handle::new("ann@other".into(), "https://other".into());
        let handles: Arc<[Handle]> = vec![ann, other].into();
        let key = Arc::new(zeroize::Zeroizing::new([11; 32]));
        for (method, site, expected) in [
            ("session.show", "https://example", Ok("connecting")),
            ("session.park", "https://other", Err(Exit::Missing)),
            ("session.park", "https://example", Ok("parked")),
        ] {
            let (mut client, server) = tokio::io::duplex(1024);
            let client_request = async {
                local::authenticate(&mut client, &key, false).await.unwrap();
                let target = Target {
                    account: "ann@example".into(),
                    instance: Some(site.into()),
                };
                exchange::<View>(client, method, Some(target), method == "session.park").await
            };
            let apply = async {
                if expected == Ok("parked") {
                    let command = worker.commands.recv().await.unwrap();
                    assert_eq!(command.action, SessionAction::Park);
                    command.reply.send("parked").unwrap();
                }
            };
            let (reply, shutdown, ()) = timeout(RPC, async {
                tokio::join!(
                    client_request,
                    respond(server, key.clone(), status(), handles.clone()),
                    apply
                )
            })
            .await
            .unwrap();
            assert_eq!(reply.map(|r| r.connection), expected.map(str::to_owned));
            assert_eq!(shutdown, Ok(false));
            assert!(worker.commands.try_recv().is_err());
            assert!(untouched.commands.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn session_write_never_retries_when_the_owner_disappears() {
        let (client, mut server) = tokio::io::duplex(1024);
        let target = Target {
            account: "ann@example".into(),
            instance: None,
        };
        let (reply, ()) = tokio::join!(
            exchange::<View>(client, "session.reconnect", Some(target), true),
            async move {
                let request: Request = local::read(&mut server).await.unwrap();
                assert_eq!(request.method, "session.reconnect");
            }
        );
        assert_eq!(reply, Err(Exit::UnknownOutcome));
    }

    #[tokio::test]
    async fn control_does_not_execute_forwarded_commands_or_echo_arguments() {
        let (mut client, server) = tokio::io::duplex(1024);
        let key = std::sync::Arc::new(zeroize::Zeroizing::new([9; 32]));
        let (reply, result) = tokio::join!(
            async {
                local::authenticate(&mut client, &key, false).await.unwrap();
                local::send(
                    &mut client,
                    &serde_json::json!({
                        "jsonrpc":"2.0","id":7,"method":"voice.join"
                    }),
                )
                .await
                .unwrap();
                local::read::<serde_json::Value>(&mut client).await.unwrap()
            },
            respond(server, key.clone(), status(), Arc::from([]))
        );
        assert_eq!(result, Ok(false));
        assert_eq!(reply["error"]["code"], -32601);
        assert!(!reply.to_string().contains("voice.join"));
        assert!(
            serde_json::from_value::<Request>(serde_json::json!({
                "jsonrpc":"2.0","id":1,"method":"daemon.stop","params":{"file":"ignored"}
            }))
            .is_err()
        );
    }

    #[tokio::test]
    async fn missing_shutdown_acknowledgment_is_an_unknown_outcome() {
        let (client, mut server) = tokio::io::duplex(1024);
        let (result, ()) = tokio::join!(request(client, true), async move {
            let req: Request = local::read(&mut server).await.unwrap();
            assert_eq!(req.method, "daemon.stop");
        });
        assert!(matches!(result, Err(Exit::UnknownOutcome)));
    }

    #[tokio::test]
    async fn stale_address_does_not_target_a_process() {
        let dir = tempfile::tempdir().unwrap();
        let addr = dir.path().join("engine.addr");
        fs::write(&addr, b"stale").unwrap();
        assert!(wait_for(dir.path(), None, true).await.unwrap().is_none());
        assert_eq!(fs::read(addr).unwrap(), b"stale");
    }
}
