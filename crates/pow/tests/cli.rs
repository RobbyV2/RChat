use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::process::Command;
use std::sync::{Arc, Mutex};

use rchat_pow::cli;
use rchat_pow::{decode_nonces, open, seal, seed_of, target_for, verify};
use serde_json::{Value, json};

const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
const TOKEN: &str = "t1.1.eyJ2IjoxfQ.3zNRILTD7EPHkOT1Xs2Rjw";

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    auth: Option<String>,
    client: Option<String>,
    body: Value,
}

#[derive(Clone, Copy, PartialEq)]
enum Mood {
    Fine,
    PowOff,
    RefusesSolutions,
    NotJson,
    TooMuchWork,
    Huge,
    Redirect,
    UnsafeToken,
    WrongTarget,
}

fn answer(mood: Mood, seen: &Seen) -> (u16, String) {
    match (mood, seen.path.as_str()) {
        (Mood::Redirect, _) => (307, String::new()),
        (Mood::UnsafeToken, "/api/v1/pow/token") => (200,
            json!({"token": "t1.1.e30.\\nsecret", "kind": "general", "level": 4096}).to_string()),
        (Mood::PowOff, _) => (404, json!({"error": "Not found"}).to_string()),
        (Mood::NotJson, _) => (200, "<html>Checking your browser</html>".to_string()),
        (Mood::Huge, _) => (
            200,
            json!({"challenge": "c".repeat(2 * 1024 * 1024)}).to_string(),
        ),
        (Mood::TooMuchWork, _) => (
            200,
            json!({"challenge": "c1.1.e30.AAAA", "alg": "s256", "k": 4, "target": "1", "work": 4096})
                .to_string(),
        ),
        (_, "/api/v1/pow/challenge") => {
            let cls = seen.body["class"].as_str().unwrap_or("general");
            let payload = json!({"v": 1, "alg": "s256", "cls": cls, "sub": "g:5e3c1d2a9f0b7c41a2b3",
                "k": 4, "w": 4096, "iat": 1767225600, "exp": 1767225901, "r": "AAECAwQFBgcICQoLDA0ODw"});
            let challenge = seal(KEY, "c1", "1", payload.to_string().as_bytes());
            let mut body = json!({"challenge": challenge, "alg": "s256", "k": 4,
                "target": target_for(4, 4096).to_string(), "work": 4096, "expires_at": 1767225901,
                "estimate": {"laptop_ms": 1, "phone_ms": 1, "slow_phone_ms": 2}});
            if mood == Mood::WrongTarget {
                body["target"] = json!("1");
            }
            (200, body.to_string())
        }
        (Mood::Fine, "/api/v1/pow/token") => {
            let challenge = seen.body["challenge"].as_str().unwrap_or_default();
            let payload = open(|_| Some(KEY.to_vec()), "c1", challenge);
            let cls = payload
                .and_then(|p| serde_json::from_slice::<Value>(&p).ok())
                .map(|p| p["cls"].as_str().unwrap_or_default().to_string());
            let nonces = decode_nonces(seen.body["nonces"].as_str().unwrap_or_default(), 4);
            let solved =
                nonces.is_some_and(|n| verify(&seed_of(challenge), 4, target_for(4, 4096), &n));
            match (cls, solved) {
                (Some(cls), true) => (
                    200,
                    json!({"token": TOKEN, "kind": cls, "expires_at": 1767268810,
                        "budget": 30000, "renew_at": 1767260170, "level": 4096})
                    .to_string(),
                ),
                (_, _) => (
                    400,
                    json!({"error": "s3cret\u{1b}[31m"}).to_string(),
                ),
            }
        }
        (_, "/api/v1/pow/token") => (
            400,
            json!({"error": "s3cret\u{1b}[31m"}).to_string(),
        ),
        (_, _) => (404, json!({"error": "Not found"}).to_string()),
    }
}

fn serve(mut stream: TcpStream, mood: Mood, log: &Mutex<Vec<Seen>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let path = line.split(' ').nth(1).unwrap_or_default().to_string();
    let (mut length, mut auth, mut client) = (0, None, None);
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        let Some((name, value)) = header.trim_end().split_once(':') else {
            break;
        };
        let value = value.trim().to_string();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.parse().unwrap(),
            "authorization" => auth = Some(value),
            "x-trust-client" => client = Some(value),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let seen = Seen {
        path,
        auth,
        client,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    };
    let (status, text) = answer(mood, &seen);
    log.lock().unwrap().push(seen);
    let head = format!(
        "HTTP/1.1 {status} X\r\nlocation: /leak\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        text.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    let _ = stream.write_all(text.as_bytes());
}

/// A stand-in instance on a loopback port: the two endpoints a script needs, as the API
/// answers them.
fn instance(mood: Mood) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            serve(stream, mood, &seen);
        }
    });
    (url, log)
}

fn args(list: &[&str]) -> Vec<String> {
    std::iter::once("rchat-pow")
        .chain(list.iter().copied())
        .map(String::from)
        .collect()
}

fn run(list: &[&str]) -> Result<String, String> {
    cli::run(args(list), &|_| None, &mut std::io::empty())
}

#[test]
fn a_session_argument_or_an_ambiguous_input_is_refused_without_echo() {
    for list in [
        &["token", "https://a.example", "--session", "s3cret"][..],
        &["token", "--session=s3cret", "https://a.example"],
        &[
            "token",
            "https://a.example",
            "--session",
            "--class",
            "s3cret",
        ],
        &[
            "token",
            "https://a.example",
            "--session-stdin",
            "--session-file",
            "s3cret",
        ],
        &[
            "token",
            "https://a.example",
            "--out",
            "s3cret",
            "--show-secret",
        ],
        &["token", "http://s3cret@127.0.0.1"],
        &["token", "http://localhost/s3cret"],
        &["token", "http://example.org"],
        &["token", "https://a.example", "--username", "s3cret"],
    ] {
        let error = run(list).unwrap_err();
        assert!(!error.contains("s3cret"));
    }
    let help = run(&["token", "--help"]).unwrap();
    assert!(help.contains("--session-file") && help.contains("--session-stdin"));
    assert!(!help.contains("RCHAT_SESSION"));
}

#[cfg(unix)]
mod requests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    struct Home(tempfile::TempDir);

    impl Home {
        fn new() -> Self {
            Self(
                tempfile::Builder::new()
                    .permissions(std::fs::Permissions::from_mode(0o700))
                    .tempdir()
                    .unwrap(),
            )
        }

        fn run(&self, list: &[&str], stdin: &str) -> Result<String, String> {
            let var = |name: &str| match name {
                "XDG_DATA_HOME" => Some(self.0.path().to_str().unwrap().to_owned()),
                "RCHAT_SESSION" => Some("never-read".to_owned()),
                _ => None,
            };
            cli::run(args(list), &var, &mut stdin.as_bytes())
        }
    }

    #[test]
    fn the_same_id_reaches_both_endpoints_and_only_its_origin() {
        let home = Home::new();
        let (url, log) = instance(Mood::Fine);
        let id = home.run(&["client-id", &url], "").unwrap();
        assert!(rchat_pow::client_id_ok(&id));
        assert_eq!(
            home.run(&["client-id", &format!("{url}/")], "").unwrap(),
            id
        );
        assert_ne!(
            home.run(&["client-id", "http://127.0.0.1:1"], "").unwrap(),
            id
        );
        let hidden = home.run(&["token", &url], "").unwrap();
        assert!(!hidden.contains(TOKEN));
        assert_eq!(
            home.run(&["token", &url, "--show-secret"], "").unwrap(),
            TOKEN
        );
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 4);
        assert!(
            log.iter()
                .all(|s| s.auth.is_none() && s.client.as_ref() == Some(&id))
        );
        assert_eq!(log[0].body, json!({"class": "general", "algs": ["s256"]}));
        assert_eq!(log[1].body["nonces"].as_str().unwrap().len(), 64);
        assert!(log[1].body["elapsed_ms"].is_u64());
        let dir = home.0.path().join("rchat-pow");
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
        for file in dir.read_dir().unwrap() {
            assert_eq!(file.unwrap().metadata().unwrap().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_session_stays_on_the_requested_instance_and_output_is_exclusive() {
        let home = Home::new();
        let (url, log) = instance(Mood::Fine);
        let input = home.0.path().join("session");
        let alias = home.0.path().join("alias");
        let output = home.0.path().join("token");
        let path = input.to_str().unwrap();
        let out = output.to_str().unwrap();
        std::fs::write(&input, "from-file\n").unwrap();
        std::fs::set_permissions(&input, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            home.run(&["token", &url, "--session-file", path], "")
                .is_err()
        );
        std::fs::set_permissions(&input, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&input, &alias).unwrap();
        assert!(
            home.run(
                &["token", &url, "--session-file", alias.to_str().unwrap()],
                ""
            )
            .is_err()
        );
        assert!(log.lock().unwrap().is_empty());
        let reply = home
            .run(&["token", &url, "--session-file", path, "--out", out], "")
            .unwrap();
        assert!(!reply.contains(TOKEN));
        assert_eq!(
            std::fs::read_to_string(&output).unwrap(),
            format!("{TOKEN}\n")
        );
        assert_eq!(output.metadata().unwrap().mode() & 0o777, 0o600);
        assert!(
            log.lock()
                .unwrap()
                .iter()
                .all(|s| s.auth.as_deref() == Some("Bearer from-file"))
        );
        assert!(home.run(&["token", &url, "--out", path], "").is_err());
        assert_eq!(std::fs::read_to_string(input).unwrap(), "from-file\n");
    }

    #[test]
    fn pipe_accepts_one_line_and_rejects_truncation() {
        let home = Home::new();
        let (url, log) = instance(Mood::Fine);
        let args = ["token", &url, "--session-stdin"];
        for value in [
            "",
            " \n",
            "two words",
            "nul\0",
            "caf\u{e9}",
            "a\n\n",
            "a\r",
            &"a".repeat(4097),
        ] {
            assert!(home.run(&args, value).is_err());
        }
        assert!(log.lock().unwrap().is_empty());
        home.run(&args, "from-pipe\r\n").unwrap();
        assert!(
            log.lock()
                .unwrap()
                .iter()
                .all(|s| s.auth.as_deref() == Some("Bearer from-pipe"))
        );
    }

    #[test]
    fn signin_names_the_user_without_a_bearer() {
        let home = Home::new();
        let (url, log) = instance(Mood::Fine);
        let args = [
            "token",
            &url,
            "--class",
            "signin",
            "--username",
            "Alice",
            "--show-secret",
        ];
        assert_eq!(home.run(&args, "").unwrap(), TOKEN);
        assert_eq!(
            log.lock().unwrap()[0].body,
            json!({"class": "signin", "algs": ["s256"], "username": "Alice"})
        );
    }

    #[test]
    fn the_client_ignores_redirects_and_never_echoes_server_text() {
        let home = Home::new();
        for mood in [
            Mood::Redirect,
            Mood::PowOff,
            Mood::TooMuchWork,
            Mood::NotJson,
            Mood::Huge,
            Mood::WrongTarget,
            Mood::RefusesSolutions,
            Mood::UnsafeToken,
        ] {
            let (url, log) = instance(mood);
            let error = home
                .run(
                    &["token", &url, "--session-stdin", "--show-secret"],
                    "s3cret",
                )
                .unwrap_err();
            assert!(!error.contains("s3cret") && !error.contains('\x1b'));
            let expected = if matches!(mood, Mood::RefusesSolutions | Mood::UnsafeToken) {
                2
            } else {
                1
            };
            assert_eq!(log.lock().unwrap().len(), expected);
        }
    }

    #[test]
    fn binary_ignores_environment_tokens_and_reads_a_pipe() {
        let home = Home::new();
        let (url, log) = instance(Mood::Fine);
        let command = || {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_rchat-pow"));
            cmd.args(["token", &url])
                .env("RCHAT_SESSION", "s3cret")
                .env("XDG_DATA_HOME", home.0.path());
            cmd
        };
        let output = command().output().unwrap();
        assert!(output.status.success());
        assert!(!String::from_utf8(output.stdout).unwrap().contains(TOKEN));
        assert!(log.lock().unwrap().iter().all(|s| s.auth.is_none()));
        let mut child = command()
            .args(["--session-stdin", "--show-secret"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"piped-in\n")
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{TOKEN}\n")
        );
        assert_eq!(
            log.lock().unwrap()[2].auth.as_deref(),
            Some("Bearer piped-in")
        );
        let output = command().args(["--session", "s3cret"]).output().unwrap();
        assert!(!output.status.success() && output.stdout.is_empty());
        assert!(!String::from_utf8(output.stderr).unwrap().contains("s3cret"));
    }
}

#[test]
fn solve_prints_winners_and_refuses_excess_work() {
    let v: Value = serde_json::from_str(include_str!("vectors.json")).unwrap();
    let challenge = v["challenge"].as_str().unwrap();
    let target = v["target"].as_str().unwrap();
    assert_eq!(
        run(&["solve", challenge, "4", target, "--threads", "1"]).unwrap(),
        v["nonces_wire"].as_str().unwrap()
    );
    let wire = run(&["solve", challenge, "4", target]).unwrap();
    assert!(verify(
        &seed_of(challenge),
        4,
        target.parse().unwrap(),
        &decode_nonces(&wire, 4).unwrap()
    ));
    for (k, target) in [
        ("4", "1"),
        ("16", "68719476735"),
        ("1", "0"),
        ("64", "274877906943"),
        ("0", "1"),
        ("65", "1"),
        ("4", "many"),
    ] {
        assert!(run(&["solve", "c1.1.e30.AAAA", k, target]).is_err());
    }
}

#[test]
fn generated_command_lines_never_echo_secrets() {
    let words = [
        "solve",
        "token",
        "help",
        "--help",
        "--threads",
        "--session",
        "--session=x",
        "--session-file",
        "-",
        "--class",
        "signin",
        "general",
        "page",
        "--username",
        "alice",
        "c1.1.x.y",
        "0",
        "1",
        "2",
        "64",
        "65",
        "-1",
        "18446744073709551615",
        "18446744073709551616",
        "",
        "\u{e9}",
        "--",
    ];
    let mut state = 9u64;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state.wrapping_mul(0x2545_f491_4f6c_dd1d) % n as u64) as usize
    };
    for _ in 0..3000 {
        let mut list: Vec<_> = (0..below(7)).map(|_| words[below(words.len())]).collect();
        let reply = run(&list).unwrap_or_else(|e| e);
        assert!(reply.is_ascii());
        let pos = below(list.len() + 1);
        list.insert(pos, "--session=hidden");
        let err = run(&list).unwrap_err();
        assert!(err.contains("--session-stdin") && !err.contains("hidden"));
    }
}
