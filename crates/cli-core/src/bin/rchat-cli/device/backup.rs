//! Backup and restore use the SDK worker. A separate inventory check never
//! opens the device or asks for secrets.
use super::{
    Client, Error, Exit, Result, Secret, Value, api, device_id, input, json, name, requests, secret,
};
use crate::recovery::phrase_seed;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::collections::BTreeSet;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Save,
    Restore,
}

fn failure(error: Error) -> Exit {
    match error {
        Error::Encrypted | Error::Credential => {
            eprintln!(
                "Could not verify this device, phrase or backup. Check the account, the twelve words and device status before retrying."
            );
            Exit::Refused
        }
        Error::Storage => {
            eprintln!(
                "Cannot open this device's private storage. Close other RChat sessions using this folder and check the local keys."
            );
            Exit::Refused
        }
        other => requests::failure(other),
    }
}

pub(super) fn confirm(
    device: &api::DeviceState,
    operation: Operation,
    ask: impl FnOnce(&str) -> Result<String>,
) -> Result<()> {
    device_id(&device.id).map_err(|_| Exit::Refused)?;
    let action = match (operation, device.state.as_str()) {
        (Operation::Save, "active") => "back up encrypted history keys and trust from",
        (Operation::Restore, "active") => "restore encrypted history keys and trust to",
        (Operation::Restore, "pending") => {
            "approve and restore encrypted history keys and trust to"
        }
        _ => return Err(Exit::Refused),
    };
    if ask(&format!(
        "Type {} to {action} this device, or press Enter to cancel.",
        device.id
    ))? != device.id
    {
        return Err(Exit::Cancelled);
    }
    Ok(())
}

pub(super) async fn run(
    client: &Client,
    username: &str,
    bound: Option<&api::DeviceState>,
    operation: Operation,
) -> Result<()> {
    let Some(bound) = bound else {
        eprintln!("Enroll this device first with rchat-cli device enroll.");
        return Err(Exit::NeedsApp);
    };
    let pending = bound.state == "pending";
    if bound.state != "active" && !(pending && operation == Operation::Restore) {
        eprintln!("An approved device is needed to back up keys. Check rchat-cli device status.");
        return Err(Exit::NeedsApp);
    }
    let exists = live(client).await?.is_some();
    if !exists && operation == Operation::Restore {
        eprintln!("No active key backup is available. Use another approved device to set one up.");
        return Err(Exit::Missing);
    }
    let reauth = !exists || pending;
    if reauth
        && !client
            .api()
            .recovery_status()
            .send()
            .await
            .map_err(requests::failure)?
            .value
            .set
    {
        eprintln!("Set an account backup phrase in RChat first.");
        return Err(Exit::NeedsApp);
    }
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
    if me.username != username {
        return Err(Exit::Refused);
    }
    if pending {
        eprintln!(
            "Only approve a device you control. This device will be able to read your encrypted messages."
        );
    }
    confirm(bound, operation, input)?;
    let who = format!("{} on {}", name(username), client.origin());
    let seed = phrase_seed(secret(&format!("Twelve-word backup phrase for {who}  "))?.expose())
        .inspect_err(|_| eprintln!("Check the twelve words and their order."))?;
    let code = if reauth && me.two_factor.unwrap_or(false) {
        // The phrase and a recovery code are both stored proofs. Only a
        // different factor can accompany the phrase.
        let code = secret(&format!("Authenticator code for {who}  "))?;
        Some(Secret::new(
            rchat_identity::totp::clean_code(code.expose()).ok_or_else(|| {
                eprintln!("Enter the current code from your authenticator app.");
                Exit::Usage
            })?,
        ))
    } else {
        None
    };
    let report = if pending {
        client.restore_pending_backup(&bound.id, seed, code).await
    } else {
        let mut device = client.approved_encryption().await.map_err(failure)?;
        let result = if device.id() != bound.id {
            Err(Error::Credential)
        } else {
            match operation {
                Operation::Save => device.backup(seed, code).await,
                Operation::Restore => device.restore_backup(seed, code).await,
            }
        };
        device.close().await;
        result
    }
    .map_err(failure)?;
    let summary = match operation {
        Operation::Save => json!({"version":report.version,"uploaded_items":report.items}),
        Operation::Restore => json!({
            "version":report.version, "processed_items":report.items, "restored_epochs":report.epochs,
            "failed_items":report.failed, "approved_during_restore":pending,
        }),
    };
    super::print(&summary)?;
    if report.failed != 0 {
        eprintln!(
            "Some backup items could not be verified or opened. Keep your other devices and backups."
        );
        return Err(Exit::Partial);
    }
    Ok(())
}

// Keep the sealed header, key and signatures out of all public output.
pub(super) async fn live(client: &Client) -> Result<Option<api::BackupState>> {
    let backup = match client.api().e2ee_get_backup().send().await {
        Ok(reply) => reply.value,
        Err(Error::Api(e)) if e.api.status == 404 => return Ok(None),
        Err(error) => return Err(requests::failure(error)),
    };
    if backup.version <= 0
        || backup.bytes < 0
        || backup.header.is_empty()
        || backup.phrase_pub.is_empty()
        || backup.pubs_sig.is_empty()
        || backup.aek_sig.is_empty()
    {
        return Err(inconsistent());
    }
    Ok(Some(api::BackupState {
        version: backup.version,
        updated_at: backup.updated_at,
        bytes: backup.bytes,
    }))
}

fn inconsistent() -> Exit {
    eprintln!("The backup changed or its inventory is inconsistent. Check again in RChat.");
    Exit::Conflict
}

pub(super) async fn check(client: &Client, state: &api::BackupState) -> Result<Value> {
    let mut query = api::E2eeBackupItemsParams::default();
    let mut cursors = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let (mut epochs, mut trust, mut bytes) = (0_u64, 0_u64, 0_i64);
    loop {
        let page = client
            .api()
            .e2ee_backup_items(&query)
            .send()
            .await
            .map_err(requests::failure)?;
        if page.value.is_empty() && page.next_cursor.is_some() {
            return Err(inconsistent());
        }
        for row in page.value {
            match row.kind.as_str() {
                "epochs" => epochs += 1,
                "trust" => trust += 1,
                _ => return Err(inconsistent()),
            }
            // Older item keys can still be included in a newer header.
            if !(1..=state.version).contains(&row.version)
                || !(1..=200).contains(&row.item.len())
                || !row.item.bytes().all(|b| b.is_ascii_graphic())
                || !seen.insert((row.kind, row.item))
            {
                return Err(inconsistent());
            }
            let sealed = Zeroizing::new(
                URL_SAFE_NO_PAD
                    .decode(row.data)
                    .map_err(|_| inconsistent())?,
            );
            if sealed.is_empty() || sealed.len() > 1024 * 1024 {
                return Err(inconsistent());
            }
            bytes = bytes
                .checked_add(sealed.len() as i64)
                .filter(|&total| total <= state.bytes)
                .ok_or_else(inconsistent)?;
        }
        let Some(cursor) = page.next_cursor else {
            break;
        };
        if cursor.is_empty() || !cursors.insert(cursor.clone()) {
            return Err(inconsistent());
        }
        query.cursor = Some(cursor);
    }
    let current = live(client).await?.ok_or_else(inconsistent)?;
    if bytes != state.bytes
        || current.bytes != bytes
        || current.version != state.version
        || current.updated_at != state.updated_at
    {
        return Err(inconsistent());
    }
    Ok(json!({
        "version": state.version,
        "bytes": bytes,
        "epoch_items": epochs,
        "trust_items": trust,
    }))
}
