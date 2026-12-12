//! Script interface to the challenge and token endpoints.

mod files;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use clap::error::ErrorKind;
use clap::{Parser, Subcommand, ValueEnum};
use rchat_netguard::client::Origin;
use reqwest::blocking::Client;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::{
    K_MAX, SEALED_MAX, TRIES_MAX, client_id_ok, encode_nonces, kid_of, seed_of, solve_parallel,
    target_for,
};

const ANSWER_MAX: u64 = 64 * 1024;
const SESSION_MAX: usize = 4096;
const SESSION_ARG: &str = "error: the session token is never taken on the command line. Use --session-stdin or --session-file.";
const BAD_SESSION: &str = "error: provide a single session token of at most 4096 bytes";
const INVALID: &str = "error: invalid challenge";
const INVALID_URL: &str = "error: choose an HTTPS instance or a loopback address";

#[derive(Parser)]
#[command(name = "rchat-pow", about = "Solve an instance's proof of work")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Get an X-Trust-Token. Guests and sign-ins must also send X-Trust-Client.
    Token {
        /// The instance, for example https://chat.example.com
        url: String,
        /// Read the account session from an owner-only regular file.
        #[arg(long, conflicts_with = "session_stdin")]
        session_file: Option<PathBuf>,
        /// Read the account session from a pipe.
        #[arg(long)]
        session_stdin: bool,
        /// Print the token to standard output.
        #[arg(long, conflicts_with = "out")]
        show_secret: bool,
        /// Write the token to a new owner-only file.
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = Class::General)]
        class: Class,
        /// The username a sign-in token is for.
        #[arg(long)]
        username: Option<String>,
        /// Threads to solve on. All cores but one when absent.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=256))]
        threads: Option<u32>,
        /// Permit work estimated over 30 seconds on one slow core.
        #[arg(long)]
        allow_long: bool,
    },
    /// Print this installation's X-Trust-Client for one instance, without contacting it.
    ClientId { url: String },
    /// Solve a challenge and print the nonces as POST /pow/token takes them.
    Solve {
        challenge: String,
        #[arg(value_parser = clap::value_parser!(u32).range(1..=i64::from(K_MAX)))]
        k: u32,
        target: u64,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=256))]
        threads: Option<u32>,
    },
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Class {
    General,
    Signin,
}

impl Class {
    fn name(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Signin => "signin",
        }
    }
}

fn session(
    file: Option<&Path>,
    from_pipe: bool,
    stdin: &mut dyn Read,
) -> Result<Option<Zeroizing<String>>, String> {
    let mut handle;
    let input: &mut dyn Read = match (file, from_pipe) {
        (None, false) => return Ok(None),
        (None, true) => stdin,
        (Some(path), false) => {
            handle = files::read_session(path)
                .map_err(|_| "error: cannot open an owner-only session file")?;
            &mut handle
        }
        (Some(_), true) => return Err(SESSION_ARG.to_owned()),
    };
    let mut raw = Zeroizing::new(Vec::with_capacity(SESSION_MAX + 3));
    input
        .take((SESSION_MAX + 3) as u64)
        .read_to_end(&mut raw)
        .map_err(|_| BAD_SESSION)?;
    let value = std::str::from_utf8(&raw).map_err(|_| BAD_SESSION)?;
    let token = value
        .strip_suffix("\r\n")
        .or_else(|| value.strip_suffix('\n'))
        .unwrap_or(value);
    if token.is_empty() || token.len() > SESSION_MAX || !token.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(BAD_SESSION.to_owned());
    }
    Ok(Some(Zeroizing::new(token.to_owned())))
}

fn solved(challenge: &str, k: u32, target: u64, asked: Option<u32>) -> Result<String, String> {
    if !(1..=K_MAX).contains(&k) || challenge.is_empty() || challenge.len() > SEALED_MAX {
        return Err(INVALID.to_owned());
    }
    if target < u64::from(k) << 32 {
        return Err("error: too much work: more than 2^32 tries".to_owned());
    }
    let spare = std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1));
    let threads = asked.map_or(spare.max(1), |n| n as usize);
    solve_parallel(
        &seed_of(challenge),
        k,
        target,
        threads,
        |_| {},
        &AtomicBool::new(false),
    )
    .map(|nonces| encode_nonces(&nonces))
    .ok_or_else(|| "error: the solve stopped before it found all winners".to_owned())
}

struct Instance<'a> {
    client: Client,
    origin: &'a Origin,
    session: Option<&'a str>,
    id: &'a str,
}

impl<'a> Instance<'a> {
    fn connect(origin: &'a Origin, session: Option<&'a str>, id: &'a str) -> Result<Self, String> {
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30));
        if let Some(addrs) = origin.local_only() {
            builder = builder.resolve_to_addrs(origin.destination().host().as_str(), &addrs);
        }
        let client = builder
            .build()
            .map_err(|_| "error: cannot start the HTTP client")?;
        Ok(Self {
            client,
            origin,
            session,
            id,
        })
    }

    fn post<T: DeserializeOwned>(&self, action: &str, body: Value) -> Result<T, String> {
        let path = self
            .origin
            .path(["api", "v1", "pow", action])
            .ok_or(INVALID_URL)?;
        let mut request = self
            .client
            .post(path)
            .header("content-type", "application/json")
            .header("x-trust-client", self.id)
            .body(body.to_string());
        if let Some(token) = self.session {
            request = request.bearer_auth(token);
        }
        let answer = request
            .send()
            .map_err(|_| format!("error: {action} request failed"))?;
        let status = answer.status().as_u16();
        if status != 200 {
            return Err(format!("error: {action} request returned HTTP {status}"));
        }
        let mut bytes = Zeroizing::new(Vec::new());
        answer
            .take(ANSWER_MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| format!("error: cannot read the {action} response"))?;
        if bytes.len() as u64 > ANSWER_MAX {
            return Err(format!("error: {action} response exceeded 64 KiB"));
        }
        serde_json::from_slice(&bytes).map_err(|_| format!("error: invalid {action} response"))
    }
}

#[derive(Deserialize)]
struct Challenge {
    challenge: String,
    alg: String,
    k: u32,
    target: String,
    work: u64,
}

#[derive(Deserialize)]
struct Issued {
    token: String,
    kind: String,
    level: u64,
}

fn envelope(kind: &str, text: &str) -> bool {
    if kid_of(kind, text).is_none() {
        return false;
    }
    let mut parts = text.split('.').skip(2);
    matches!((parts.next(), parts.next(), parts.next()),
        (Some(body), Some(tag), None) if !body.is_empty() && client_id_ok(tag)
            && body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
}

fn token(
    instance: &Instance<'_>,
    class: Class,
    username: Option<String>,
    asked: Option<u32>,
    allow_long: bool,
) -> Result<Zeroizing<String>, String> {
    let mut ask = json!({"class": class.name(), "algs": ["s256"]});
    if let Some(name) = &username {
        ask["username"] = json!(name);
    }
    let Challenge {
        challenge,
        alg,
        k,
        target,
        work,
    } = instance.post("challenge", ask)?;
    if alg != "s256"
        || !envelope("c1", &challenge)
        || !(1..=K_MAX).contains(&k)
        || !(1024..=TRIES_MAX).contains(&work)
        || target_for(k, work).to_string() != target
    {
        return Err(INVALID.to_owned());
    }
    if work > 30 * 500_000 && !allow_long {
        return Err(
            "error: this may take over 30 seconds. Use --allow-long to continue.".to_owned(),
        );
    }
    let started = Instant::now();
    let nonces = solved(&challenge, k, target_for(k, work), asked)?;
    let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut redeem = json!({"challenge": challenge, "nonces": nonces, "elapsed_ms": elapsed});
    if let Some(name) = username {
        redeem["username"] = Value::String(name);
    }
    let Issued { token, kind, level } = instance.post("token", redeem)?;
    let token = Zeroizing::new(token);
    if kind != class.name() || level != work || !envelope("t1", &token) {
        return Err("error: invalid token response".to_owned());
    }
    Ok(token)
}

fn client_id(origin: &Origin, env: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    files::client(origin, env)
        .map_err(|_| "error: cannot open private client ID storage".to_owned())
}

/// Return only the output selected by the caller. Untrusted arguments, response bodies
/// and transport errors may contain credentials or terminal escape sequences.
pub fn run(
    args: Vec<String>,
    env: &dyn Fn(&str) -> Option<String>,
    stdin: &mut dyn Read,
) -> Result<String, String> {
    if args
        .iter()
        .any(|arg| arg == "--session" || arg.starts_with("--session="))
    {
        return Err(SESSION_ARG.to_owned());
    }
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) => {
            return Ok(e.to_string().trim_end().to_owned());
        }
        Err(_) => return Err("error: invalid arguments. See rchat-pow --help.".to_owned()),
    };
    match cli.command {
        Command::Token {
            url,
            session_file,
            session_stdin,
            show_secret,
            out,
            class,
            username,
            threads,
            allow_long,
        } => {
            if username.is_some() && class != Class::Signin {
                return Err("error: --username needs --class signin".to_owned());
            }
            if class == Class::Signin && (session_file.is_some() || session_stdin) {
                return Err("error: sign-in challenges do not use a session".to_owned());
            }
            let origin = Origin::parse(&url).ok_or(INVALID_URL)?;
            let bearer = session(session_file.as_deref(), session_stdin, stdin)?;
            let id = client_id(&origin, env)?;
            let instance = Instance::connect(&origin, bearer.as_ref().map(|s| s.as_str()), &id)?;
            let issued = token(&instance, class, username, threads, allow_long)?;
            match (out, show_secret) {
                (Some(path), _) => {
                    files::save(&path, &issued)
                        .map_err(|_| "error: cannot save a new private token file")?;
                    Ok("Trust token saved.".to_owned())
                }
                (None, true) => Ok(issued.as_str().to_owned()),
                (None, false) => Ok("Token hidden. Use --out <file> or --show-secret.".to_owned()),
            }
        }
        Command::ClientId { url } => client_id(&Origin::parse(&url).ok_or(INVALID_URL)?, env),
        Command::Solve {
            challenge,
            k,
            target,
            threads,
        } => solved(&challenge, k, target, threads),
    }
}
