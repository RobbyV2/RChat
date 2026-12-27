//! IronCalc has no fuel meter. Its only entry points are in the short-lived
//! command below. No database handles, environment settings or files are needed.
use crate::api::ApiError;
use axum::http::StatusCode;
use rchat_app_sheet::{self as sheet, Cell, Limits, Tab};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::{ExitCode, Stdio};
use std::sync::OnceLock;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::time::{Duration, timeout};

const FLAG: &str = "--rchat-office-worker";
pub(super) const INPUT: usize = 16 << 20;
const OUTPUT: usize = 16 << 20;
const LIMITS: Limits = Limits {
    unpacked: 64 << 20,
    cells: 200_000,
};
const SECONDS: u64 = 5;
static WORKERS: Semaphore = Semaphore::const_new(2);
static EMBEDDED: OnceLock<bool> = OnceLock::new();

#[derive(Clone, Copy)]
pub(super) enum Job {
    Values,
    Export,
    Import,
}

impl Job {
    fn arg(self) -> &'static str {
        match self {
            Self::Values => "values",
            Self::Export => "export",
            Self::Import => "import",
        }
    }
}

pub(super) fn too_large() -> ApiError {
    ApiError::invalid_at(
        StatusCode::PAYLOAD_TOO_LARGE,
        "The workbook is too large.",
        "sheet",
    )
}

fn unavailable() -> ApiError {
    ApiError::unavailable("Sheet conversion is unavailable.", Some(1))
}

pub(super) async fn run(job: Job, input: &[u8]) -> Result<Vec<u8>, ApiError> {
    if input.len() > INPUT {
        return Err(too_large());
    }
    let _permit = WORKERS.try_acquire().map_err(|_| unavailable())?;
    let embedded = *EMBEDDED.get().ok_or_else(unavailable)?;
    #[cfg(target_os = "linux")]
    let mut command = Command::new("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let mut command = Command::new(std::env::current_exe().map_err(ApiError::internal)?);
    if embedded {
        command.arg("serve");
    }
    let mut child = command
        .args([FLAG, job.arg()])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| unavailable())?;
    // The child consumes stdin before writing. Include both pipes and process
    // exit in the deadline. Cancellation also drops and kills the child.
    let exchange = async {
        let mut stdin = child.stdin.take().ok_or_else(unavailable)?;
        let stdout = child.stdout.take().ok_or_else(unavailable)?;
        stdin.write_all(input).await.map_err(|_| unavailable())?;
        drop(stdin);
        let mut out = Vec::new();
        stdout
            .take(OUTPUT as u64 + 1)
            .read_to_end(&mut out)
            .await
            .map_err(|_| unavailable())?;
        if out.len() > OUTPUT {
            return Err(too_large());
        }
        match child.wait().await.map_err(|_| unavailable())?.code() {
            Some(0) if !out.is_empty() => Ok(out),
            Some(2) => Err(ApiError::invalid("Cannot convert this workbook.", "sheet")),
            Some(3) => Err(too_large()),
            _ => Err(unavailable()),
        }
    };
    timeout(Duration::from_secs(SECONDS), exchange)
        .await
        .map_err(|_| ApiError::unavailable("Sheet conversion timed out.", None))?
}

#[cfg(all(unix, not(target_os = "openbsd")))]
fn limit_worker() -> bool {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    // Leave room for the 256 MiB stack the sheet crate reserves. Never
    // increase an inherited limit. In particular, never dump user data.
    for (resource, cap) in [
        (Resource::Core, 0),
        (Resource::As, 768 << 20),
        (Resource::Cpu, SECONDS),
    ] {
        let current = Some(getrlimit(resource).current.unwrap_or(cap).min(cap));
        if setrlimit(
            resource,
            Rlimit {
                current,
                maximum: current,
            },
        )
        .is_err()
        {
            return false;
        }
    }
    true
}

#[cfg(not(all(unix, not(target_os = "openbsd"))))]
fn limit_worker() -> bool {
    false
}

/// Dispatch before loading the server configuration or starting its runtime.
pub(crate) fn worker_entry(args: &[OsString]) -> Option<ExitCode> {
    if args.get(1).is_none_or(|arg| arg != FLAG) {
        // Only re-exec binaries that installed this dispatcher, including
        // "rchat-cli serve", which prepends the subcommand itself.
        let _ = EMBEDDED.set(args.first().is_some_and(|arg| arg == "rchat-cli serve"));
        return None;
    }
    if args.len() != 3 || !limit_worker() {
        return Some(ExitCode::FAILURE);
    }
    let mut input = Vec::new();
    if std::io::stdin()
        .take(INPUT as u64 + 1)
        .read_to_end(&mut input)
        .is_err()
        || input.len() > INPUT
    {
        return Some(ExitCode::from(3));
    }
    let result = convert(args[2].to_str().unwrap_or_default(), &input);
    Some(match result {
        Ok(out) if out.len() > OUTPUT => ExitCode::from(3),
        Ok(out) if std::io::stdout().write_all(&out).is_ok() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(sheet::Error::TooLarge) => ExitCode::from(3),
        Err(_) => ExitCode::from(2),
    })
}

fn tabs(input: &[u8]) -> Result<Vec<Tab>, sheet::Error> {
    let book: Value = serde_json::from_slice(input).map_err(|_| sheet::Error::Tab)?;
    let tabs = book["tabs"].as_array().ok_or(sheet::Error::Tab)?;
    tabs.iter()
        .map(|tab| {
            let name = tab["name"].as_str().ok_or(sheet::Error::Tab)?.to_owned();
            let cells = tab["cells"].as_array().ok_or(sheet::Error::Cell)?;
            if cells.len() > LIMITS.cells {
                return Err(sheet::Error::TooLarge);
            }
            let cells = cells
                .iter()
                .map(|cell| {
                    Ok(Cell {
                        at: cell["at"].as_str().ok_or(sheet::Error::Cell)?.to_owned(),
                        input: cell["input"].as_str().ok_or(sheet::Error::Cell)?.to_owned(),
                    })
                })
                .collect::<Result<_, sheet::Error>>()?;
            Ok(Tab { name, cells })
        })
        .collect()
}

// Only called by worker_entry after applying the OS limits.
fn convert(job: &str, input: &[u8]) -> Result<Vec<u8>, sheet::Error> {
    let value = match job {
        "export" => return sheet::to_xlsx(&tabs(input)?),
        "values" => {
            return serde_json::to_vec(&sheet::values(&tabs(input)?)?)
                .map_err(|_| sheet::Error::Engine);
        }
        "import" => {
            let tabs: Vec<_> = sheet::from_xlsx(input, LIMITS)?
                .into_iter()
                .map(|tab| {
                    let cells: Vec<_> = tab
                        .cells
                        .into_iter()
                        .map(|cell| json!({"at": cell.at, "input": cell.input}))
                        .collect();
                    json!({"name": tab.name, "cells": cells})
                })
                .collect();
            json!({"tabs": tabs})
        }
        _ => return Err(sheet::Error::Engine),
    };
    serde_json::to_vec(&value).map_err(|_| sheet::Error::Engine)
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
#[allow(clippy::disallowed_methods)] // Only the test harness sets this child marker.
async fn xlsx_round_trip_in_a_limited_process() {
    // A library test executable starts libtest in place of the server CLI.
    // Run this test alone in a child to give it the same OS limits and
    // deadline without changing the limits of the other tests.
    const MARKER: &str = "RCHAT_TEST_OFFICE_CHILD";
    if std::env::var_os(MARKER).is_some() {
        assert!(limit_worker());
        let input = br#"{"tabs":[{"name":"Plan","cells":[{"at":"A1","input":"3"},{"at":"B1","input":"=A1+4"}]}]}"#;
        let xlsx = convert("export", input).unwrap();
        assert!(xlsx.starts_with(b"PK"));
        let loaded = convert("import", &xlsx).unwrap();
        let book: Value = serde_json::from_slice(&loaded).unwrap();
        assert_eq!(book["tabs"][0]["name"], "Plan");
        let calculated = convert("values", &loaded).unwrap();
        let values: Vec<Vec<String>> = serde_json::from_slice(&calculated).unwrap();
        for (i, cell) in book["tabs"][0]["cells"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            assert_eq!(values[0][i], if cell["at"] == "A1" { "3" } else { "7" });
        }
        assert_eq!(values[0].len(), 2);
        assert!(convert("import", b"invalid").is_err());
        return;
    }
    let name = std::thread::current().name().unwrap().to_owned();
    let mut child = Command::new("/proc/self/exe");
    child
        .args(["--exact", &name])
        .env_clear()
        .env(MARKER, "1")
        .kill_on_drop(true);
    let output = timeout(Duration::from_secs(SECONDS), child.output())
        .await
        .unwrap()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && log.contains("1 passed"), "{log}");
}
