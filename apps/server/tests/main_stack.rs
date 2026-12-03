//! The server's work runs off the main thread, whose stack the platform sizes: 8 MiB on Linux,
//! 1 MiB on Windows. The binary starts, answers and runs a command with a main thread that has
//! 128 KiB.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const LISTENING: &str = "Listening on http://";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Server {
    child: Child,
    _dir: Scratch,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn scratch(name: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("rchat-main-stack-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("a scratch directory");
    Scratch(dir)
}

/// The server binary with `args`, on a main thread with 128 KiB of stack.
#[cfg(unix)]
fn server(args: &[&str]) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", r#"ulimit -s 128 && exec "$0" "$@""#])
        .arg(env!("CARGO_BIN_EXE_server"))
        .args(args);
    command
}

/// The server binary with `args`. Its main thread has the 1 MiB the linker gives it.
#[cfg(windows)]
fn server(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_server"));
    command.args(args);
    command
}

/// `command` in `dir`, with a database there and a free port as its only settings.
fn in_dir<'a>(command: &'a mut Command, dir: &Scratch) -> &'a mut Command {
    command
        .current_dir(&dir.0)
        .env_clear()
        .env("DATABASE_URL", dir.0.join("main.db"))
        .env("SERVER_PORT", "0")
        .stdin(Stdio::null())
}

fn get(addr: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).expect("the server takes a connection");
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .expect("the request is sent");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("an answer");
    answer
}

#[test]
fn the_server_starts_and_answers_on_a_small_main_thread() {
    let dir = scratch("start");
    let mut child = in_dir(&mut server(&[]), &dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the server binary starts");
    let mut log = BufReader::new(child.stderr.take().expect("its log"));
    let mut server = Server { child, _dir: dir };
    let mut said = String::new();
    let mut addr = None;
    for line in log.by_ref().lines() {
        let line = line.expect("a line of the log");
        addr = line.split_once(LISTENING).map(|(_, rest)| {
            rest.chars()
                .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ':'))
                .collect::<String>()
        });
        said.push_str(&line);
        said.push('\n');
        if addr.is_some() {
            break;
        }
    }
    let Some(addr) = addr else {
        let status = server.child.wait().expect("the server's end");
        panic!("the server ended with {status}: {said}");
    };
    // The server keeps a log to write to until it is stopped.
    let rest = std::thread::spawn(move || log.lines().count());
    let answer = get(&addr, "/api/ready");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    drop(server);
    rest.join().expect("the rest of the log");
}

#[test]
fn a_command_runs_on_a_small_main_thread() {
    let dir = scratch("command");
    let out = in_dir(&mut server(&["db", "compact"]), &dir)
        .output()
        .expect("the server binary runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{}: {stderr}", out.status);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("Compacted "), "{stdout}");
}
