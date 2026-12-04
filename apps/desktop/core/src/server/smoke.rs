// A hidden start for CI, `rchat --server-smoke`: the app's own server, run by the supervisor as
// the app runs it, from an empty folder on a free port. Prints `SERVER SMOKE PASS ...` once the
// server answered `/api/ready` and stopped again, or `SERVER SMOKE FAIL ...`.
use crate::server::logs::Logs;
use crate::server::supervisor::{State, Supervisor};
use crate::settings::ServerSettings;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

pub const FLAG: &str = "--server-smoke";

const WAIT: Duration = Duration::from_secs(10);

// The status line of a plain GET of `path` on this computer's `port`.
fn status_line(port: u16, path: &str) -> Result<String, String> {
    let mut stream =
        TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("connect: {e}"))?;
    stream
        .set_read_timeout(Some(WAIT))
        .map_err(|e| format!("read timeout: {e}"))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
    .map_err(|e| format!("send: {e}"))?;
    let mut answer = Vec::new();
    stream
        .read_to_end(&mut answer)
        .map_err(|e| format!("read: {e}"))?;
    let answer = String::from_utf8_lossy(&answer);
    Ok(answer.lines().next().unwrap_or_default().to_string())
}

// Starts the server with its data in `dir`, asks it `/api/ready` and stops it.
pub fn check(dir: &Path) -> Result<String, String> {
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map_err(|e| format!("no free port: {e}"))?
        .port();
    let settings = ServerSettings {
        set_up: true,
        port,
        data_dir: dir.join("data").display().to_string(),
        ..ServerSettings::default()
    };
    let supervisor = Supervisor::new(dir.join("unused"), None, Logs::new());
    let started = supervisor.start(&settings);
    let asked = match (started.state, &started.error) {
        (State::Running, None) => status_line(port, "/api/ready"),
        (state, error) => Err(format!(
            "the server is {state:?}: {}",
            error.as_deref().unwrap_or("no error given")
        )),
    };
    let stopped = supervisor.stop(&settings);
    let line = asked?;
    if !line.contains(" 200 ") {
        return Err(format!("/api/ready answered {line:?}"));
    }
    match stopped.state {
        State::Off => Ok(format!(
            "listened on 127.0.0.1:{port}, schema {}, /api/ready 200, stopped",
            started.schema.unwrap_or_default()
        )),
        state => Err(format!("the server stopped as {state:?}")),
    }
}

// Runs the check from a folder of its own and prints the verdict. The exit code.
pub fn run() -> i32 {
    let dir = std::env::temp_dir().join(format!("rchat-server-smoke-{}", std::process::id()));
    let verdict = check(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    match verdict {
        Ok(line) => {
            println!("SERVER SMOKE PASS {line}");
            0
        }
        Err(e) => {
            println!("SERVER SMOKE FAIL {e}");
            1
        }
    }
}
