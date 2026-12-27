//! Manage the selected account's encryption devices. Directory and session
//! reads never enroll a device or fetch a one-use approval bundle.
use super::{
    Client, Device, Error, Exit, LocalBook, Result, Secret, api, directory, input, interactive,
    name, requests, restored, secret,
};
use rchat_cli_core::output::{Fields, Output, Reveal, Secret as Private, Sink};
use serde_json::{Value, json};
use std::{collections::BTreeSet, env, path::PathBuf, time::Duration};
use zeroize::Zeroize;

#[path = "device/backup.rs"]
mod backup;
#[path = "device/dm.rs"]
mod dm;
#[cfg(test)]
#[path = "device/tests.rs"]
mod tests;

#[derive(clap::Args)]
#[command(
    after_help = "Use a saved interactive account. On the new device run device enroll --show-secret. On an approved device run device approve and paste the private request at the hidden prompt. With a key backup, run device restore on the pending device instead."
)]
pub(super) struct Args {
    #[command(subcommand)]
    action: Action,
}

#[derive(clap::Subcommand)]
enum Action {
    /// List this account's encryption devices, including applications and revoked devices.
    List,
    /// Show the session's device, available key packages and backup status.
    Status,
    /// Check the server's encrypted backup inventory without opening or exporting keys.
    BackupCheck,
    /// Create or update the encrypted key backup with your existing twelve-word phrase.
    Backup,
    /// Restore encrypted history and trust. A pending device is approved by the phrase first.
    Restore,
    /// Enroll this device or resume a pending enrollment.
    Enroll {
        /// Name for a newly registered device.
        #[arg(long, default_value = "rchat-cli", value_parser = label)]
        label: String,
        /// Display the private approval request on a temporary screen and wait for approval.
        #[arg(long)]
        show_secret: bool,
    },
    /// Approve your other device using its private request. Requires an approved local device.
    Approve {
        /// Scan a private approval request from a local PNG or JPEG.
        #[arg(long)]
        qr_image: Option<PathBuf>,
    },
    /// Rotate this device's keys in one encrypted DM. The account key stays the same.
    RotateDm {
        /// Existing DM id from rchat-cli dms, such as 42 or dm:42.
        #[arg(value_parser = dm::id)]
        dm: i64,
    },
    /// Rejoin an encrypted DM after a gap. Missing history may remain unreadable.
    ResyncDm {
        /// Existing DM id from rchat-cli dms, such as 42 or dm:42.
        #[arg(value_parser = dm::id)]
        dm: i64,
    },
    /// Change the name of a personal encryption device.
    Rename {
        #[arg(value_parser = device_id)]
        id: String,
        #[arg(value_parser = label)]
        label: String,
    },
    /// Revoke another personal device. Confirm its full id and your account credentials.
    Revoke {
        #[arg(value_parser = device_id)]
        id: String,
        #[arg(long, default_value = "lost", value_parser = ["lost", "retired"])]
        reason: String,
    },
}

fn device_id(s: &str) -> std::result::Result<String, &'static str> {
    if s.len() == 32 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(s.to_owned())
    } else {
        Err("Use the full device id from device list.")
    }
}

fn label(s: &str) -> std::result::Result<String, &'static str> {
    let s = s.trim();
    if !(1..=64).contains(&s.chars().count())
        || name(s) != s
        || rchat_identity::codes::secret_kind_of(s).is_some()
    {
        return Err("Use 1 to 64 visible characters for the device name.");
    }
    Ok(s.to_owned())
}

fn print(value: &impl serde::Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| Exit::Error)?;
    Sink::new(false, None)?.write(Fields::default().render(&bytes, Reveal::Withhold)?)
}

// Project the directory before rendering or retaining a page. In particular,
// do not print certificates, public keys or the application's signed chat list.
#[derive(serde::Serialize)]
struct Entry {
    id: String,
    label: Option<String>,
    state: String,
    current: bool,
    application: bool,
    application_id: Option<String>,
    created_at: i64,
    approved_at: Option<i64>,
    revoked_at: Option<i64>,
    revoked_reason: Option<String>,
}

impl Entry {
    fn read(row: api::Device, username: &str, current: Option<&str>) -> Result<Self> {
        if row.username != username || row.kind != "device" || device_id(&row.id).is_err() {
            return Err(Exit::Refused);
        }
        let cert = row.cert.flatten();
        let version = cert.as_ref().and_then(|c| c.v.flatten());
        let app = cert.and_then(|c| c.app.flatten());
        let application =
            app.is_some() || row.chat_list.flatten().is_some() || version.is_some_and(|v| v != 1);
        Ok(Self {
            current: current == Some(row.id.as_str()),
            id: row.id,
            label: app.as_ref().map(|a| a.name.clone()).or(row.label.flatten()),
            state: row.state,
            application,
            application_id: app.map(|a| a.id),
            created_at: row.created_at,
            approved_at: row.approved_at.flatten(),
            revoked_at: row.revoked_at.flatten(),
            revoked_reason: row.revoked_reason.flatten(),
        })
    }

    fn describe(&self) {
        let shown = self.label.as_deref().and_then(|s| label(s).ok());
        let added = jiff::Timestamp::from_second(self.created_at)
            .map(|t| t.to_string())
            .unwrap_or_else(|_| "unknown".into());
        eprintln!(
            "Device {} ({}, added {added})",
            self.id,
            shown.as_deref().unwrap_or("unnamed")
        );
    }
}

async fn devices(client: &Client, username: &str, current: Option<&str>) -> Result<Vec<Entry>> {
    let mut query = api::E2eeUserDevicesParams::default();
    let mut rows = Vec::new();
    let mut cursors = BTreeSet::new();
    let mut ids = BTreeSet::new();
    loop {
        let page = client
            .api()
            .e2ee_user_devices(username, &query)
            .send()
            .await
            .map_err(requests::failure)?;
        for row in page.value.devices {
            if !ids.insert(row.id.clone()) {
                return Err(Exit::Conflict);
            }
            rows.push(Entry::read(row, username, current)?);
        }
        let Some(cursor) = page.next_cursor else {
            return Ok(rows);
        };
        if cursor.is_empty() || !cursors.insert(cursor.clone()) {
            return Err(Exit::Conflict);
        }
        query.cursor = Some(cursor);
    }
}

enum Change {
    Approve,
    Revoke,
    Rename,
}

fn target<'a>(rows: &'a [Entry], id: &str, change: Change) -> Result<&'a Entry> {
    let Some(row) = rows.iter().find(|r| r.id == id) else {
        eprintln!("No such device on this account. Check rchat-cli device list.");
        return Err(Exit::Missing);
    };
    if !matches!(row.state.as_str(), "active" | "pending") {
        eprintln!("This device is no longer available.");
        return Err(Exit::Conflict);
    }
    if row.application {
        eprintln!("Review application devices with rchat-cli apps encrypted-access <app>.");
        return Err(Exit::Refused);
    }
    if row.current && !matches!(change, Change::Rename) {
        eprintln!("Use another approved device for this change.");
        return Err(Exit::Refused);
    }
    if matches!(change, Change::Approve) && row.state != "pending" {
        eprintln!("Choose another device that is waiting for approval.");
        return Err(Exit::Conflict);
    }
    Ok(row)
}

fn status(me: api::E2eeMe) -> Value {
    let account = me.account.flatten();
    let device = me.device.flatten();
    match device.as_ref().map(|d| d.state.as_str()) {
        None => eprintln!("No device bound to this session. Run rchat-cli device enroll."),
        Some("pending") => eprintln!(
            "Approve this device from one of your other devices. Run rchat-cli device enroll --show-secret here."
        ),
        _ => {}
    }
    json!({
        "enabled": true,
        "device": device,
        "identity_seq": account.as_ref().map(|a| a.identity_seq),
        "approved_only": account.as_ref().map(|a| a.approved_only),
        "backup": me.backup.flatten(),
    })
}

pub(super) async fn run(
    args: Args,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
) -> Result<()> {
    if guest || env::var_os("RCHAT_TOKEN").is_some() || env::var_os("RCHAT_TOKEN_FILE").is_some() {
        eprintln!("Encryption devices require a saved account signed in by a person.");
        return Err(Exit::Refused);
    }
    if !interactive() {
        eprintln!("Device management requires an interactive terminal.");
        return Err(Exit::SignIn);
    }
    let book = LocalBook::open(&directory(data_dir)?)?;
    let write = !matches!(
        args.action,
        Action::List | Action::Status | Action::BackupCheck
    );
    let local =
        requests::local_account(&book, instance.as_deref(), account.as_deref(), write, None)?;
    let client = restored(&book, &local).await?;
    drop(book);
    let user = client.account().await.map_err(requests::failure)?;
    let username = user.username.as_str();
    eprintln!("Account {} on {}", name(username), client.origin());
    let settings = client
        .api()
        .get_settings()
        .send()
        .await
        .map_err(requests::failure)?;
    if !settings.value.settings.e2ee {
        eprintln!("End-to-end encryption is off on this site.");
        return if matches!(args.action, Action::Status) {
            print(&json!({"enabled": false}))
        } else {
            Err(Exit::Disabled)
        };
    }
    let mut me = client
        .api()
        .e2ee_me()
        .send()
        .await
        .map_err(requests::failure)?
        .value;
    if matches!(args.action, Action::Status | Action::BackupCheck)
        && me.backup.as_ref().is_some_and(Option::is_some)
    {
        // A deleted header leaves its version and possibly its items in e2ee/me.
        me.backup = Some(backup::live(&client).await?);
    }
    let bound = me.device.as_ref().and_then(Option::as_ref);
    let current = bound.map(|d| d.id.as_str());
    match args.action {
        Action::Status => print(&status(me)),
        Action::Backup => backup::run(&client, username, bound, backup::Operation::Save).await,
        Action::Restore => backup::run(&client, username, bound, backup::Operation::Restore).await,
        Action::BackupCheck => {
            let Some(state) = me.backup.flatten() else {
                eprintln!(
                    "No active encryption backup is available. Check backup settings in RChat."
                );
                return Err(Exit::Missing);
            };
            let inventory = backup::check(&client, &state).await?;
            eprintln!(
                "Checked the server's item counts and sizes. Run rchat-cli device restore to recover the keys with your phrase."
            );
            print(&inventory)
        }
        Action::List => print(&devices(&client, username, current).await?),
        Action::Enroll { label, show_secret } => {
            // A bound active device must never be replaced to recover from a
            // missing local store. Resume only if the client verifies its keys.
            if let Some(active) = bound.filter(|d| d.state == "active") {
                let device = client.approved_encryption().await.map_err(device_error)?;
                let same = device.id() == active.id;
                device.close().await;
                if !same {
                    return Err(Exit::Conflict);
                }
                eprintln!("This device is ready.");
                return Ok(());
            }
            let first = me.account.flatten().is_none();
            enroll(&client, first, &label, show_secret).await
        }
        Action::Rename { id, label } => {
            let rows = devices(&client, username, current).await?;
            let row = target(&rows, &id, Change::Rename)?;
            let body = api::DeviceLabel {
                label: Some(Some(label)),
                cert_versions: None,
            };
            let renamed = client
                .api()
                .e2ee_rename_device(&row.id, &body)
                .send()
                .await
                .map_err(requests::failure)?
                .value
                .device;
            if renamed.id != row.id {
                return Err(Exit::Conflict);
            }
            print(&Entry::read(renamed, username, current)?)
        }
        action @ (Action::Approve { .. }
        | Action::Revoke { .. }
        | Action::RotateDm { .. }
        | Action::ResyncDm { .. }) => {
            let Some(bound) = bound.filter(|d| d.state == "active") else {
                eprintln!("Use an approved device. Run rchat-cli device status to check this one.");
                return Err(Exit::NeedsApp);
            };
            let mut device = client.approved_encryption().await.map_err(device_error)?;
            let result = if device.id() != bound.id {
                Err(Exit::Conflict)
            } else {
                change(&client, username, &mut device, action).await
            };
            device.close().await;
            result
        }
    }
}

fn device_error(error: Error) -> Exit {
    match error {
        Error::Encrypted | Error::Credential => {
            eprintln!(
                "Could not verify this device or its approval. Check rchat-cli device status and your account credentials."
            );
            Exit::Refused
        }
        Error::Content => {
            eprintln!("Invalid approval request. Copy it directly from your other device.");
            Exit::Usage
        }
        other => requests::failure(other),
    }
}

async fn enroll(client: &Client, first: bool, label: &str, show_secret: bool) -> Result<()> {
    let screen = Sink::new(show_secret, None)?;
    if show_secret && screen.reveal() != Reveal::AlternateScreen {
        eprintln!("Use an interactive screen to reveal a device request.");
        return Err(Exit::Refused);
    }
    let proof = if first {
        eprintln!("Confirm your account to set up its first encryption device.");
        Some(reauth(client).await?)
    } else {
        None
    };
    let mut device = client
        .encryption(label, proof)
        .await
        .map_err(device_error)?;
    eprintln!("Device {}", name(device.id()));
    let result = await_approval(&mut device, screen).await;
    device.close().await;
    result?;
    eprintln!("This device is ready.");
    Ok(())
}

async fn await_approval(device: &mut Device, screen: Sink) -> Result<()> {
    let Some(approval) = device.approval() else {
        return Ok(());
    };
    if screen.reveal() != Reveal::AlternateScreen {
        eprintln!(
            "Approval pending. Run rchat-cli device enroll --show-secret here to display the private request."
        );
        return Err(Exit::NeedsApp);
    }
    eprintln!(
        "Paste this private request only into RChat on another approved device of yours. Never send it to an application or another person."
    );
    screen.write(Output::AlternateScreen(Private::new(name(
        approval.qr.expose(),
    ))))?;
    eprintln!("Waiting for approval…");
    tokio::time::timeout(Duration::from_secs(300), async {
        while !device.ready().await.map_err(device_error)? {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        eprintln!("Approval timed out. Run rchat-cli device enroll --show-secret to resume.");
        Exit::Cancelled
    })?
}

// Read only the routing fields for the confirmation. The client receives the
// original secret and checks the complete QR, pending state and device keys.
fn approval_id(request: &Secret<String>, username: &str) -> Result<String> {
    let parts: Vec<_> = request.expose().trim().splitn(7, ':').collect();
    match parts.as_slice() {
        ["rchat-approve", "2", user, id, keys, code]
            if *user == username && keys.len() == 43 && code.len() == 22 =>
        {
            device_id(id).map_err(|_| Exit::Usage)
        }
        _ => Err(Exit::Refused),
    }
}

async fn change(
    client: &Client,
    username: &str,
    device: &mut Device,
    action: Action,
) -> Result<()> {
    match action {
        Action::RotateDm { dm } => dm::run(client, device, dm, dm::Change::Rotate).await?,
        Action::ResyncDm { dm } => dm::run(client, device, dm, dm::Change::Resync).await?,
        Action::Approve { qr_image } => {
            eprintln!(
                "Only approve a device you are setting up yourself. Never paste a request sent by someone else or an application."
            );
            let qr = crate::qr::prompt(
                qr_image.as_deref(),
                &format!(
                    "Private request for {} on {}  ",
                    name(username),
                    client.origin()
                ),
            )?;
            let id = approval_id(&qr, username).inspect_err(|_| {
                eprintln!("Use a complete approval request for this account.");
            })?;
            let rows = devices(client, username, Some(device.id())).await?;
            let row = target(&rows, &id, Change::Approve)?;
            row.describe();
            eprintln!(
                "This device will receive account keys and can read your encrypted messages."
            );
            confirm("approve", row, input)?;
            device.approve(qr).await.map_err(device_error)?;
            eprintln!("Approved device {id} as {}.", name(username));
        }
        Action::Revoke { id, reason } => {
            let rows = devices(client, username, Some(device.id())).await?;
            let row = target(&rows, &id, Change::Revoke)?;
            row.describe();
            eprintln!(
                "Revoking this device as {reason} removes its encryption access. It cannot erase existing copies or end the account session."
            );
            if reason == "lost" {
                eprintln!(
                    "Use RChat to rotate your account key and update your backup after a loss."
                );
            }
            confirm("revoke", row, input)?;
            let proof = reauth(client).await?;
            let mut body = api::RevokeReq {
                reason: Some(Some(reason)),
                reauth: Some(Some(proof)),
                record: None,
            };
            // The typed call serializes immediately. Clear the temporary proof
            // before waiting on the network, including when the device changed.
            let request = client.api().e2ee_revoke(&id, &body);
            if let Some(Some(proof)) = &mut body.reauth {
                proof.password.zeroize();
                proof.words.zeroize();
                proof.code.zeroize();
                proof.recovery_code.zeroize();
            }
            if !device.ready().await.map_err(device_error)? {
                return Err(Exit::Refused);
            }
            if !request.send().await.map_err(requests::failure)?.value.ok {
                return Err(Exit::UnknownOutcome);
            }
            eprintln!("Revoked device {id} as {}.", name(username));
        }
        _ => return Err(Exit::Usage),
    }
    Ok(())
}

fn confirm(verb: &str, row: &Entry, ask: impl FnOnce(&str) -> Result<String>) -> Result<()> {
    if ask(&format!(
        "Type {} to {verb} this device, or press Enter to cancel.",
        row.id
    ))? != row.id
    {
        return Err(Exit::Cancelled);
    }
    Ok(())
}

async fn reauth(client: &Client) -> Result<api::ReAuthBody> {
    let api::AccountView::Me(me) = client
        .api()
        .me()
        .send()
        .await
        .map_err(requests::failure)?
        .value
    else {
        return Err(Exit::Refused);
    };
    if me.username != client.account().await.map_err(requests::failure)?.username {
        return Err(Exit::Refused);
    }
    if !me.has_password || me.password_temporary.flatten().is_some() {
        eprintln!(
            "Use RChat to confirm this change with your provider or change your temporary password first."
        );
        return Err(Exit::NeedsApp);
    }
    let who = format!("{} on {}", name(&me.username), client.origin());
    let words = me.password_kind == "words";
    let prompt = if words {
        "Seven account words"
    } else {
        "Account password"
    };
    let password = secret(&format!("{prompt} for {who}  "))?;
    let second = me
        .two_factor
        .unwrap_or(false)
        .then(|| secret(&format!("Authenticator or recovery code for {who}  ")))
        .transpose()?;
    proof(words, &password, second.as_ref())
}

fn proof(
    words: bool,
    password: &Secret<String>,
    second: Option<&Secret<String>>,
) -> Result<api::ReAuthBody> {
    if words && password.expose().split_whitespace().count() != 7 {
        eprintln!("Enter exactly seven account words in order.");
        return Err(Exit::Usage);
    }
    let mut code = None;
    let mut recovery_code = None;
    if let Some(second) = second {
        if let Some(value) = rchat_identity::totp::clean_code(second.expose()) {
            code = Some(Some(value));
        } else if let Some(value) = rchat_identity::codes::clean_recovery(second.expose()) {
            recovery_code = Some(Some(value));
        } else {
            eprintln!("Enter an authenticator code or an unused recovery code.");
            return Err(Exit::Usage);
        }
    }
    Ok(api::ReAuthBody {
        words: words.then(|| {
            Some(
                password
                    .expose()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect(),
            )
        }),
        password: (!words).then(|| Some(password.expose().clone())),
        code,
        recovery_code,
        fresh_session: None,
        idp: None,
        phrase: None,
    })
}
