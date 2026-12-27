use super::control::{self, RPC, STEP, Status, WAIT, respond, wait_for};
use super::sessions::{Handle, Target, View};
use super::{Action, Exit, Result, Settings, local, notifications, platform, unlock};
use crate::{LocalBook, interactive, name};
use rchat_cli_core::instance::Origin;
use rchat_client::Client;
use std::{
    env,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};

const CAP: usize = 64;

fn memory() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    }
    #[cfg(windows)]
    {
        rchat_cli_windows::resident_kib()
    }
    #[cfg(target_os = "macos")]
    {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, get_current_pid};
        let pid = get_current_pid().ok()?;
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            false,
            ProcessRefreshKind::nothing().with_memory(),
        );
        Some(system.process(pid)?.memory() / 1024)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    None
}

// Do not lock the account book for status or shutdown. Interactive commands
// may hold that separate lock while awaiting user input.
pub(super) async fn command(
    mut action: Action,
    instance: Option<String>,
    account: Option<String>,
    root: PathBuf,
) -> Result<()> {
    #[cfg(windows)]
    let root = platform::local_path(&root)?;
    if let Action::Start(settings) | Action::Run(settings) = &action
        && settings.all
        && (instance.is_some() || account.is_some())
    {
        return Err(Exit::Usage);
    }
    if matches!(action, Action::Session { .. })
        && !account.as_deref().is_some_and(|id| id.contains('@'))
    {
        return Err(Exit::Usage);
    }
    if !root.try_exists().map_err(|_| Exit::Refused)? {
        return match action {
            Action::Start(_) | Action::Run(_) => Err(Exit::SignIn),
            Action::Accounts { .. } | Action::Discover | Action::Session { .. } => {
                Err(Exit::Missing)
            }
            _ => stopped(&action, None),
        };
    }
    let root = platform::folder(&root)?;
    if let Action::Start(settings) | Action::Run(settings) = &mut action
        && !settings.no_desktop
    {
        settings.no_desktop = rchat_cli_core::account::config::Preferences::load(&root)?
            .get("notify.desktop")?
            == "false";
    }
    match action {
        Action::Start(settings) => {
            drop(local::lock(&root)?);
            let mut cmd = start(&root, settings, instance, account)?;
            // The first child tries the keychain or configured credential file.
            // Only retry when it exited before becoming an owner and explicitly
            // requested a passphrase. Never place that passphrase in argv or env.
            let status = match launch(&root, &mut cmd, None).await {
                Err(Exit::Disabled) if interactive() => {
                    launch(&root, &mut cmd, Some(unlock::prompt()?)).await?
                }
                other => other?,
            };
            println!("Daemon started (pid {}).", status.pid);
            Ok(())
        }
        Action::Run(settings) => serve(root, settings, instance, account).await,
        Action::Discover => {
            for method in control::discover(&root).await? {
                println!("{}", name(&method));
            }
            Ok(())
        }
        Action::Accounts { json } => {
            let accounts = control::accounts(&root).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&accounts).map_err(|_| Exit::Error)?
                );
            } else {
                for account in accounts {
                    show_account(&account);
                }
            }
            Ok(())
        }
        Action::Session { operation, json } => {
            let target = Target {
                account: account.ok_or(Exit::Usage)?,
                instance: instance
                    .as_deref()
                    .map(|site| {
                        Origin::parse(site)
                            .map(|o| o.as_str().to_owned())
                            .ok_or(Exit::Usage)
                    })
                    .transpose()?,
            };
            let account = control::session(&root, target, operation).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&account).map_err(|_| Exit::Error)?
                );
            } else {
                show_account(&account);
            }
            Ok(())
        }
        Action::Stop | Action::Status { .. } => {
            let stop = matches!(action, Action::Stop);
            let Some(status) = wait_for(&root, None, stop).await? else {
                return stopped(&action, crate::voice::status(&root));
            };
            match action {
                Action::Stop => {
                    let begin = Instant::now();
                    loop {
                        match local::lock(&root) {
                            Ok(_) => break,
                            Err(Exit::Busy) if begin.elapsed() < WAIT => sleep(STEP).await,
                            _ => return Err(Exit::UnknownOutcome),
                        }
                    }
                    println!("Daemon stopped.");
                }
                Action::Status { json: true } => println!(
                    "{}",
                    serde_json::to_string(&status).map_err(|_| Exit::Error)?
                ),
                _ => {
                    println!(
                        "Daemon running (pid {}, {}s uptime, {} other control clients, desktop notifications {}).",
                        status.pid,
                        status.uptime_seconds,
                        status.attached_clients,
                        if status.desktop { "on" } else { "off" }
                    );
                    if let Some(kib) = status.memory_kib {
                        println!("Resident memory {kib} KiB");
                    }
                    for (account, state) in status.accounts {
                        println!("{}  {}", name(&account), name(&state));
                    }
                    for identity in status.identities {
                        println!("Saved identity  {}", name(&identity));
                    }
                    show_call(status.call.as_ref());
                }
            }
            Ok(())
        }
    }
}

fn show_account(account: &View) {
    println!("{}  {}", name(&account.account), name(&account.connection));
}

fn show_call(call: Option<&serde_json::Value>) {
    if let Some(call) = call {
        println!(
            "Foreground call as {} (client {}, mic {}).",
            name(call["account"].as_str().unwrap_or_default()),
            call["client"].as_u64().unwrap_or_default(),
            if call["mic"].as_bool() == Some(true) {
                "on"
            } else {
                "off"
            }
        );
    }
}

fn stopped(action: &Action, call: Option<serde_json::Value>) -> Result<()> {
    if matches!(action, Action::Status { json: true }) {
        println!(
            "{}",
            serde_json::json!({"pid":null,"accounts":[],"identities":[],"call":call})
        );
    } else {
        println!("Daemon is stopped.");
        if matches!(action, Action::Status { .. }) {
            show_call(call.as_ref());
        }
    }
    Ok(())
}

fn start(
    root: &Path,
    settings: Settings,
    instance: Option<String>,
    account: Option<String>,
) -> Result<Command> {
    let mut cmd = Command::new(env::current_exe().map_err(|_| Exit::Error)?);
    // The child needs the desktop session and key store. Do not inherit
    // script credentials, shell overrides or account-selection variables.
    cmd.env_clear();
    for var in [
        "HOME",
        "PATH",
        "USER",
        "LANG",
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "RCHAT_CLI_KEYSTORE",
        "RCHAT_CLI_SECRETS",
        "RCHAT_CLI_NOTIFY_DESKTOP",
        "RCHAT_CLI_PASSPHRASE_FILE",
        "CREDENTIALS_DIRECTORY",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "SYSTEMROOT",
        "WINDIR",
        "TMP",
        "TEMP",
    ] {
        if let Some(value) = env::var_os(var) {
            cmd.env(var, value);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x8;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.arg("--data-dir").arg(root);
    if let Some(host) = instance {
        cmd.arg("--instance").arg(host);
    }
    if let Some(id) = account {
        cmd.arg("--account").arg(id);
    }
    cmd.args(["daemon", "run", "--detached"]);
    if settings.all {
        cmd.arg("--all");
    }
    if settings.no_desktop {
        cmd.arg("--no-desktop");
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    Ok(cmd)
}

async fn launch(
    root: &Path,
    cmd: &mut Command,
    pass: Option<rchat_cli_core::output::Secret>,
) -> Result<Status> {
    let stdin = if pass.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let mut child = cmd.stdin(stdin).spawn().map_err(|_| Exit::Error)?;
    let written = match pass {
        None => Ok(()),
        Some(secret) => child.stdin.take().ok_or(Exit::Error).and_then(|mut pipe| {
            pipe.write_all(secret.expose().as_bytes())
                .map_err(|_| Exit::Error)
        }),
    };
    let result = match written {
        Ok(()) => wait_for(root, Some(&mut child), false).await,
        Err(e) => Err(e),
    };
    if result.is_err() {
        // Only reap the process we spawned, never a PID from engine.addr.
        let _ = child.kill();
        let _ = child.wait();
    }
    result?.ok_or(Exit::Unreachable)
}

fn clients(
    root: &Path,
    settings: &Settings,
    instance: Option<String>,
    account: Option<String>,
) -> Result<Vec<notifications::Session>> {
    let book = LocalBook::open(root)?;
    let saved = book.list();
    if saved.is_empty() || !root.join("seal.json").is_file() {
        return Err(Exit::SignIn);
    }
    let accounts = if settings.all {
        if saved.len() > 8 {
            return Err(Exit::Limit);
        }
        saved
            .iter()
            .map(|(id, _)| book.resolve(None, Some(id), false))
            .collect::<Result<Vec<_>>>()?
    } else {
        vec![book.resolve(instance.as_deref(), account.as_deref(), false)?]
    };
    let keychain = crate::keychain(&book)?;
    let mut pass = None;
    accounts
        .into_iter()
        .map(|account| {
            if account.id.is_none() || account.username.is_none() || account.instance_id.is_none() {
                return Err(Exit::SignIn);
            }
            let vault = book.unlock(&account, keychain, |new| {
                if new {
                    return Err(Exit::SignIn);
                }
                if pass.is_none() {
                    pass = Some(unlock::passphrase(root, settings.detached)?);
                }
                Ok(rchat_cli_core::output::Secret::new(
                    pass.as_ref().ok_or(Exit::Disabled)?.expose().to_owned(),
                ))
            })?;
            let retention = crate::offline::Retention::new(account.clone(), vault.clone());
            let client = Client::builder(&account.origin)
                .data_dir(&account.data_dir)
                .storage_vault(vault)
                .build()
                .map_err(|_| Exit::Refused)?;
            Ok(notifications::Session {
                account,
                base: client,
                retention,
            })
        })
        .collect()
}

async fn serve(
    root: PathBuf,
    settings: Settings,
    instance: Option<String>,
    account: Option<String>,
) -> Result<()> {
    platform::prepare(settings.detached)?;
    std::panic::set_hook(Box::new(|_| {
        eprintln!("An internal daemon error occurred.")
    }));
    let lock = local::lock(&root)?;
    let clients = clients(&root, &settings, instance, account)?;
    run_owner(
        root,
        lock,
        clients,
        !settings.no_desktop,
        crate::stop_signal()?,
    )
    .await
}

async fn run_owner(
    root: PathBuf,
    lock: std::fs::File,
    clients: Vec<notifications::Session>,
    desktop: bool,
    signal: impl Future<Output = ()>,
) -> Result<()> {
    tokio::pin!(signal);
    let mut endpoint = local::Endpoint::open(root.clone(), lock)?;
    let begin = Instant::now();
    local::log(&root, "Daemon started")?;
    let mut workers = JoinSet::new();
    let mut states = Vec::new();
    for session in clients {
        let (handle, worker) = Handle::new(
            session.account.id.clone().ok_or(Exit::SignIn)?,
            session.account.origin.clone(),
        );
        states.push(handle);
        workers.spawn(notifications::watch(session, desktop, worker));
    }
    let states: Arc<[Handle]> = states.into();
    let mut calls = JoinSet::new();
    let mut check = tokio::time::interval(Duration::from_secs(300));
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    check.reset();
    loop {
        tokio::select! {
            _ = &mut signal => break,
            _ = check.tick() => endpoint.refresh()?,
            Some(reply) = calls.join_next() => {
                if matches!(reply, Ok(Ok(Ok(true)))) { break; }
            }
            Some(result) = workers.join_next() => {
                if result.is_err() {
                    let _ = local::log(&root, "An account worker stopped unexpectedly");
                }
            }
            accepted = endpoint.listener.accept(), if calls.len() < CAP => {
                let Some(stream) = accepted? else { continue; };
                let info = Status {
                    pid: std::process::id(),
                    uptime_seconds: begin.elapsed().as_secs(),
                    memory_kib: memory(),
                    attached_clients: calls.len(),
                    desktop,
                    accounts: Vec::new(),
                    identities: Vec::new(),
                    call: crate::voice::status(&root),
                };
                calls.spawn(timeout(RPC, respond(stream, endpoint.key.clone(), info, states.clone())));
            }
        }
    }
    endpoint.leaving()?;
    timeout(Duration::from_secs(10), async {
        workers.shutdown().await;
        while calls.join_next().await.is_some() {}
    })
    .await
    .map_err(|_| Exit::Unreachable)?;
    local::log(&root, "Daemon stopped")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut seal = platform::file(&dir.path().join("seal.json"), true).unwrap();
        seal.write_all(br#"{"folder":"test"}"#).unwrap();
        dir
    }

    #[tokio::test]
    async fn status_then_shutdown_over_a_real_endpoint_releases_ownership() {
        let dir = data_dir();
        let root = dir.path();
        let owner = run_owner(
            root.to_owned(),
            local::lock(root).unwrap(),
            vec![],
            false,
            std::future::pending(),
        );
        let controls = async {
            let status = wait_for(root, None, false).await.unwrap().unwrap();
            assert_eq!(status.pid, std::process::id());
            assert!(!status.desktop);
            assert!(matches!(local::lock(root), Err(Exit::Busy)));
            let methods = control::discover(root).await.unwrap();
            assert!(methods.iter().any(|s| s == "session.park"));
            assert!(!methods.iter().any(|s| s == "run"));
            assert!(control::accounts(root).await.unwrap().is_empty());
            assert_eq!(
                control::session(
                    root,
                    Target {
                        account: "nobody@example".into(),
                        instance: None,
                    },
                    super::super::SessionAction::Reconnect
                )
                .await,
                Err(Exit::Missing)
            );
            assert!(wait_for(root, None, true).await.unwrap().is_some());
        };
        timeout(Duration::from_secs(5), async {
            let (result, ()) = tokio::join!(owner, controls);
            result.unwrap();
        })
        .await
        .unwrap();
        assert!(!root.join("engine.addr").exists());
        assert!(!root.join("engine.key").exists());
        assert!(local::lock(root).is_ok());
    }

    #[tokio::test]
    async fn signal_uses_the_same_cleanup_path() {
        let dir = data_dir();
        let root = dir.path();
        run_owner(
            root.to_owned(),
            local::lock(root).unwrap(),
            vec![],
            false,
            std::future::ready(()),
        )
        .await
        .unwrap();
        assert!(!root.join("engine.addr").exists());
        assert!(!root.join("engine.key").exists());
        assert!(local::lock(root).is_ok());
    }
}
