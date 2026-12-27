//! Web v1 backups are unencrypted. Only textCopy fields cross this boundary.
//! The manifest binds a backup to an account but is not proof of authorship.
use super::{
    Client, Exit, LocalAccount, Result, Scope, Store, Target, api,
    bulk::{self, Saved},
    connect, display, input, name, requests, store,
};
#[cfg(not(windows))]
use rchat_cli_core::output::Sink;
use rchat_client::StorageVault;
use rchat_crypto::hash::{Sha256Stream, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::time::{Duration, Instant, sleep_until};
use zeroize::Zeroizing;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const KIND: &str = "rchat-offline-backup";
const INDEX: &str = "manifest.json";
const MAX_SCOPES: usize = 1000;
const MAX_ROWS: usize = 250_000;
const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_MANIFEST: usize = 4 * 1024 * 1024;
const MAX_INTEGER: i64 = (1 << 53) - 1;
// The longest scope filename is scopes/c-9007199254740991.jsonl.
const MAX_NAME: usize = 32;
const MAX_ARCHIVE: usize = MAX_BYTES + MAX_MANIFEST + (MAX_SCOPES + 1) * (92 + 2 * MAX_NAME) + 22;

#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Save permanent hosted text to a new, unencrypted web backup ZIP.
    Export {
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        /// Confirm writing plaintext without a prompt.
        #[arg(long)]
        yes: bool,
    },
    /// Restore a web text backup to new local copies after checking current online access.
    Import {
        file: PathBuf,
        /// Check the archive and count local conflicts without connecting or importing.
        #[arg(long, conflicts_with = "yes")]
        check: bool,
        /// Confirm the import without a prompt. Existing copies are never replaced.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    v: u8,
    kind: String,
    origin: String,
    instance: String,
    username: String,
    exported_at: u64,
    scopes: Vec<Spec>,
}

#[derive(Serialize, Deserialize)]
struct Spec {
    scope: String,
    // The key must exist, even for a DM whose server is JSON null.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sensitive: Option<bool>,
    count: usize,
    sha256: String,
}

impl Spec {
    fn destination(&self) -> Result<Scope> {
        let (kind, raw) = self.scope.split_once(':').ok_or(Exit::Refused)?;
        let id = raw.parse::<i64>().map_err(|_| Exit::Refused)?;
        if !(1..=MAX_INTEGER).contains(&id) || raw != id.to_string() {
            return Err(Exit::Refused);
        }
        match (kind, self.server.as_deref()) {
            ("c", Some(server)) if !server.is_empty() => Ok(Scope::Channel(id)),
            ("d", None) => Ok(Scope::Dm(id)),
            _ => Err(Exit::Refused),
        }
    }

    fn path(&self) -> String {
        format!("scopes/{}.jsonl", self.scope.replace(':', "-"))
    }
}

fn valid_row(scope: Scope, m: &api::Message) -> bool {
    bulk::destination(m) == Some(scope)
        && (1..=MAX_INTEGER).contains(&m.id)
        && m.thread_root_id
            .is_none_or(|root| (1..m.id).contains(&root))
        && [
            Some(m.created_at),
            m.edited_at,
            m.pinned_at,
            Some(m.reply_count),
        ]
        .into_iter()
        .flatten()
        .all(|n| (-MAX_INTEGER..=MAX_INTEGER).contains(&n))
}

fn eligible(m: &api::Message) -> bool {
    m.kind == "user" && !m.content.is_empty() && bulk::permanent(m)
}

// Keep the allowlist in sync with apps/web/app/lib/offline/copy_layout.ts.
// In particular, serializing Saved or even Message directly leaks extra fields.
fn text_copy(m: &api::Message) -> Value {
    json!({
        "id": m.id, "created_at": m.created_at, "edited_at": m.edited_at,
        "expires_at": null, "channel_id": m.channel_id, "dm_id": m.dm_id,
        "thread_root_id": m.thread_root_id, "content": m.content, "kind": "user",
        "author": {
            "username": m.author.username, "display_name": m.author.display_name,
            "avatar_kind": "identicon", "avatar_color": null, "avatar_image": null
        },
        "call": null, "media": null, "reply_to": null, "forward": null,
        "reply_count": m.reply_count, "embeds": [], "pin_message_id": null,
        "pinned_at": m.pinned_at, "poll": null, "webhook": null
    })
}

fn hex(digest: [u8; 32]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn options() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
}

// zip's streaming writer supplies signed data descriptors. It leaves bit 11
// clear for ASCII names and supplies Unix file attributes. The web reader
// requires UTF-8 even for ASCII, and zero attributes. Only patch header
// locations from our own freshly written archive, never from an input file.
fn web_headers(bytes: &mut [u8]) -> Result<()> {
    let directory = ZipArchive::new(Cursor::new(&*bytes))
        .map_err(|_| Exit::Error)?
        .metadata();
    for i in 0..directory.len() {
        let entry = directory.entry(i).map_err(|_| Exit::Error)?;
        if !entry.flags().is_using_data_descriptor() {
            return Err(Exit::Error);
        }
        let local = entry.header_start() as usize;
        let central = entry.central_header_start() as usize;
        bytes[local + 6..local + 8].copy_from_slice(&0x0808u16.to_le_bytes());
        bytes[central + 8..central + 10].copy_from_slice(&0x0808u16.to_le_bytes());
        bytes[central + 38..central + 42].fill(0);
    }
    Ok(())
}

fn pack(local: &LocalAccount, store: &Store<'_>) -> Result<(Zeroizing<Vec<u8>>, usize, usize)> {
    let mut manifest = Manifest {
        v: 1,
        kind: KIND.into(),
        origin: local.origin.clone(),
        instance: local.instance_id.clone().ok_or(Exit::SignIn)?,
        username: local.username.clone().ok_or(Exit::SignIn)?,
        exported_at: store::now()?,
        scopes: vec![],
    };
    let mut bytes = Zeroizing::new(Vec::new());
    let mut zip = ZipWriter::new_stream(&mut *bytes);
    let mut total = 0;
    let mut remaining = MAX_BYTES;
    for copy in &store.copies {
        let target = copy.target();
        if copy.denied {
            continue;
        }
        let (server, label) = match target.scope {
            Scope::Channel(_) => {
                let (server, label) = target.label.split_once('#').ok_or(Exit::Refused)?;
                (Some(server.to_owned()), label)
            }
            Scope::Dm(_) => (None, target.label.strip_prefix('@').ok_or(Exit::Refused)?),
            Scope::Peer(_) => continue,
        };
        let mut spec = Spec {
            scope: target.scope.wire(),
            sensitive: copy.sensitive.unwrap_or(server.is_some()).then_some(true),
            server,
            label: (!label.is_empty()).then(|| label.to_owned()),
            count: 0,
            sha256: String::new(),
        };
        spec.destination()?;
        let mut hash = Sha256Stream::new();
        let mut before = i64::MAX;
        for page in store.pages::<Saved>(copy)? {
            for row in page? {
                let m = &row.message;
                if copy.hidden(m.id, m.thread_root_id) || !eligible(m) {
                    continue;
                }
                if !valid_row(target.scope, m) || m.id >= before {
                    return Err(Exit::Refused);
                }
                before = m.id;
                if spec.count == 0 {
                    if manifest.scopes.len() == MAX_SCOPES {
                        return Err(Exit::Limit);
                    }
                    zip.start_file(spec.path(), options())
                        .map_err(|_| Exit::Error)?;
                }
                total += 1;
                if total > MAX_ROWS {
                    return Err(Exit::Limit);
                }
                let mut line =
                    Zeroizing::new(serde_json::to_vec(&text_copy(m)).map_err(|_| Exit::Error)?);
                line.push(b'\n');
                remaining = remaining.checked_sub(line.len()).ok_or(Exit::Limit)?;
                hash.update(&line);
                zip.write_all(&line).map_err(|_| Exit::Error)?;
                spec.count += 1;
            }
        }
        if spec.count != 0 {
            spec.sha256 = hex(hash.finish());
            manifest.scopes.push(spec);
        }
    }
    if total == 0 {
        eprintln!("There is no permanent hosted text to export.");
        return Err(Exit::Missing);
    }
    let mut index = Zeroizing::new(serde_json::to_vec(&manifest).map_err(|_| Exit::Error)?);
    index.push(b'\n');
    if index.len() > MAX_MANIFEST {
        return Err(Exit::Limit);
    }
    zip.start_file(INDEX, options()).map_err(|_| Exit::Error)?;
    zip.write_all(&index).map_err(|_| Exit::Error)?;
    zip.finish().map_err(|_| Exit::Error)?;
    web_headers(&mut bytes)?;
    Ok((bytes, total, manifest.scopes.len()))
}

// writeBackup always fits in single-disk ZIP32, with no extras or comments.
// Bound the directory before zip allocates its index. Verify the exact stored
// layout (including descriptors) so every accepted byte has one interpretation.
// No archive paths are ever passed to the filesystem.
fn entries(bytes: &[u8]) -> Result<BTreeMap<String, &[u8]>> {
    let (body, end) = bytes.split_last_chunk::<22>().ok_or(Exit::Refused)?;
    let count = usize::from(u16::from_le_bytes([end[10], end[11]]));
    let size = u32::from_le_bytes([end[12], end[13], end[14], end[15]]) as usize;
    let start = u32::from_le_bytes([end[16], end[17], end[18], end[19]]) as usize;
    if &end[..8] != b"PK\x05\x06\0\0\0\0"
        || end[8..10] != end[10..12]
        || end[20..] != [0; 2]
        || !(1..=MAX_SCOPES + 1).contains(&count)
        || !(count * 46..=count * (46 + MAX_NAME)).contains(&size)
        || start.checked_add(size) != Some(body.len())
        || !body[start..].starts_with(b"PK\x01\x02")
        || body
            .get(body.len().saturating_sub(20)..)
            .is_some_and(|s| s.starts_with(b"PK\x06\x07"))
    {
        return Err(Exit::Refused);
    }
    let archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| Exit::Refused)?;
    if archive.len() != count
        || archive.offset() != 0
        || archive.has_duplicate_names()
        || archive.central_directory_start() != start as u64
    {
        return Err(Exit::Refused);
    }
    let mut data = &body[..start];
    let mut directory = &body[start..];
    let mut remaining = MAX_BYTES;
    let mut files = BTreeMap::new();
    for i in 0..count {
        let entry = archive.by_index_data(i).map_err(|_| Exit::Refused)?;
        let name = std::str::from_utf8(entry.name_raw()).map_err(|_| Exit::Refused)?;
        let len = name.len();
        let (central, names) = directory.split_first_chunk::<46>().ok_or(Exit::Refused)?;
        let (local, payload) = data.split_first_chunk::<30>().ok_or(Exit::Refused)?;
        if !(1..=MAX_NAME).contains(&len)
            || entry.header_start() != (start - data.len()) as u64
            || entry.central_header_start() != (body.len() - directory.len()) as u64
            || entry.flags().as_u16() != 0x0808
            || entry.compression() != CompressionMethod::Stored
            || entry.compressed_size() != entry.size()
            || entry.size() > MAX_BYTES as u64
            || central[30..36] != [0; 6]
            || entry.external_attributes() != 0
            || &local[..4] != b"PK\x03\x04"
            || local[6..10] != central[8..12]
            || local[14..26] != [0; 12]
            || local[26..30] != central[28..32]
        {
            return Err(Exit::Refused);
        }
        directory = names.strip_prefix(name.as_bytes()).ok_or(Exit::Refused)?;
        let payload = payload.strip_prefix(name.as_bytes()).ok_or(Exit::Refused)?;
        let (file, tail) = payload
            .split_at_checked(entry.size() as usize)
            .ok_or(Exit::Refused)?;
        let (descriptor, next) = tail.split_first_chunk::<16>().ok_or(Exit::Refused)?;
        if &descriptor[..4] != b"PK\x07\x08" || descriptor[4..] != central[16..28] {
            return Err(Exit::Refused);
        }
        if name == INDEX {
            if file.len() > MAX_MANIFEST {
                return Err(Exit::Limit);
            }
        } else {
            remaining = remaining.checked_sub(file.len()).ok_or(Exit::Limit)?;
        }
        let mut crc = flate2::Crc::new();
        crc.update(file);
        if crc.sum() != entry.crc32() {
            return Err(Exit::Refused);
        }
        files.insert(name.to_owned(), file);
        data = next;
    }
    if !data.is_empty() || !directory.is_empty() {
        return Err(Exit::Refused);
    }
    Ok(files)
}

// Only the identity of the saved text is needed while the host is consulted.
// Mutable display names, reply counts and pin state come from the live read.
type Messages = BTreeMap<i64, [u8; 32]>;
struct Conversation {
    scope: Scope,
    server: Option<String>,
    sensitive: bool,
    messages: Messages,
}

fn fingerprint(m: &api::Message) -> Result<[u8; 32]> {
    let raw = Zeroizing::new(
        serde_json::to_vec(&(
            &m.author.username,
            m.thread_root_id,
            m.created_at,
            m.edited_at,
            &m.content,
        ))
        .map_err(|_| Exit::Error)?,
    );
    Ok(sha256(&raw))
}

fn unpack(local: &LocalAccount, bytes: &[u8]) -> Result<Vec<Conversation>> {
    let mut files = entries(bytes)?;
    let index = files.remove(INDEX).ok_or(Exit::Refused)?;
    let manifest: Manifest = serde_json::from_slice(index).map_err(|_| Exit::Refused)?;
    if manifest.v != 1
        || manifest.kind != KIND
        || manifest.exported_at > MAX_INTEGER as u64
        || manifest.scopes.len() > MAX_SCOPES
        || files.len() != manifest.scopes.len()
    {
        return Err(Exit::Refused);
    }
    if manifest.origin.is_empty()
        || manifest.instance.is_empty()
        || manifest.username.is_empty()
        || manifest.origin != local.origin
        || Some(manifest.instance.as_str()) != local.instance_id.as_deref()
        || Some(manifest.username.as_str()) != local.username.as_deref()
    {
        eprintln!("The backup belongs to a different origin, instance or account.");
        return Err(Exit::Refused);
    }
    let mut copies = Vec::new();
    let mut remaining = MAX_ROWS;
    for spec in manifest.scopes {
        let scope = spec.destination()?;
        remaining = remaining.checked_sub(spec.count).ok_or(Exit::Limit)?;
        // Consuming each exact path also rejects duplicate destinations.
        let data = files.remove(&spec.path()).ok_or(Exit::Refused)?;
        if spec.sha256 != hex(sha256(data)) {
            return Err(Exit::Refused);
        }
        let mut messages = Messages::new();
        for line in data.split(|&b| b == b'\n').filter(|line| !line.is_empty()) {
            if messages.len() >= spec.count {
                return Err(Exit::Refused);
            }
            // A single native message must fit in the store's 8 MiB block.
            if line.len() > 8 * 1024 * 1024 {
                return Err(Exit::Limit);
            }
            let m: api::Message = serde_json::from_slice(line).map_err(|_| Exit::Refused)?;
            if !valid_row(scope, &m)
                || !eligible(&m)
                || m.media.is_some()
                || messages.insert(m.id, fingerprint(&m)?).is_some()
            {
                return Err(Exit::Refused);
            }
        }
        if messages.len() != spec.count {
            return Err(Exit::Refused);
        }
        if !messages.is_empty() {
            copies.push(Conversation {
                scope,
                server: spec.server,
                sensitive: spec.sensitive.unwrap_or(false),
                messages,
            });
        }
    }
    if copies.is_empty() {
        return Err(Exit::Missing);
    }
    Ok(copies)
}

fn read_file(local: &LocalAccount, path: &Path) -> Result<Vec<Conversation>> {
    let bytes = rchat_cli_core::files::read_regular(path, MAX_ARCHIVE as u64)?;
    unpack(local, &bytes)
}

// Recheck exactly the IDs in the archive. A matching checksum only detects
// corruption. Never attach untrusted backup content to an authenticated copy.
fn checked_page(
    scope: Scope,
    before: i64,
    page: api::BulkPage,
    blocked: &HashSet<String>,
    wanted: &mut Messages,
) -> Result<Vec<Saved>> {
    bulk::validate(scope, Some(before), &page)?;
    let next = page.next;
    let mut rows = Vec::new();
    for saved in bulk::eligible(scope, page, blocked)? {
        let m = &saved.message;
        let Some(expected) = wanted.remove(&m.id) else {
            continue;
        };
        if !eligible(m) || !valid_row(scope, m) || fingerprint(m)? != expected {
            return Err(Exit::Refused);
        }
        let text = serde_json::from_value(text_copy(m)).map_err(|_| Exit::Error)?;
        rows.push(Saved::text(text));
    }
    if wanted
        .last_key_value()
        .is_some_and(|(&id, _)| next.is_none_or(|cursor| id >= cursor))
    {
        return Err(Exit::Refused);
    }
    Ok(rows)
}

async fn restore(
    client: &Client,
    store: &mut Store<'_>,
    limits: Option<api::BulkLimits>,
    copies: Vec<Conversation>,
) -> Result<()> {
    let (gap, limit) = match limits {
        Some(l) if (100..=60_000).contains(&l.gap_ms) && (1..=5000).contains(&l.page_messages) => {
            (l.gap_ms as u64, l.page_messages.min(2000))
        }
        Some(_) => return Err(Exit::Conflict),
        None => (2000, 2000),
    };
    let blocked = bulk::blocked(client).await?;
    let mut next = Instant::now();
    let mut pending = Vec::new();
    for copy in copies {
        let scope = copy.scope;
        let (label, sensitive) = bulk::label(client, scope, &blocked).await?;
        let target = Target { scope, label };
        if target.server() != copy.server.as_deref() {
            return Err(Exit::Refused);
        }
        let mut staged = store.start(target)?;
        staged.info.sensitive = Some(sensitive || copy.sensitive);
        let mut wanted = copy.messages;
        // Anchor each read at the newest outstanding id, even across gaps
        // spanning years. Only the scope, numeric cursor and limit leave here.
        while let Some((&id, _)) = wanted.last_key_value() {
            let before = id + 1;
            let limit = limit.min(wanted.len() as i64);
            let query = api::BulkMessagesParams {
                before: Some(before),
                limit: Some(limit),
            };
            sleep_until(next).await;
            next = Instant::now() + Duration::from_millis(gap);
            let page = client
                .api()
                .bulk_messages(&scope.wire(), &query)
                .send()
                .await
                .map_err(requests::failure)?
                .value;
            if page.messages.len() > limit as usize {
                return Err(Exit::Conflict);
            }
            let rows = checked_page(scope, before, page, &blocked, &mut wanted)?;
            store.append(&mut staged, &rows, 0)?;
        }
        pending.push(staged);
    }
    // An import can span many paced requests. Don't commit through a new block.
    if !bulk::blocked(client).await?.is_subset(&blocked) {
        return Err(Exit::Refused);
    }
    store.insert_all(pending)
}

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    #[cfg(unix)]
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    #[cfg(unix)]
    let _dir = crate::download::folder(parent)?;
    #[cfg(windows)]
    {
        let marked =
            rchat_cli_core::files::save_export(path, bytes).map_err(|err| match err.kind() {
                std::io::ErrorKind::PermissionDenied => Exit::Refused,
                std::io::ErrorKind::StorageFull => Exit::Limit,
                _ => Exit::Usage,
            })?;
        if !marked {
            eprintln!("The file system could not mark this backup. Check it before opening.");
        }
        Ok(())
    }
    #[cfg(not(windows))]
    Sink::new(false, Some(path))?.write_bytes(bytes)
}

fn export(local: &LocalAccount, store: &Store<'_>, path: &Path, yes: bool) -> Result<()> {
    let (bytes, rows, scopes) = pack(local, store)?;
    let account = name(local.id.as_deref().ok_or(Exit::SignIn)?);
    eprintln!(
        "Anyone with this ZIP can read the saved channel and DM text. Keep it private. Files, encrypted messages and peer history are excluded."
    );
    if !yes
        && input(&format!(
            "Write {rows} messages from {scopes} conversations for {account} to an unencrypted ZIP? Type export to confirm."
        ))? != "export"
    {
        return Err(Exit::Cancelled);
    }
    save(path, &bytes).inspect_err(|_| {
        eprintln!("Choose a new ZIP file in a private directory you own. Existing files cannot be replaced.");
    })?;
    display(&json!({
        "account":local.id, "exported": scopes, "messages": rows,
        "bytes": bytes.len(), "encrypted": false
    }))
}

pub(super) async fn run(
    command: Command,
    local: &LocalAccount,
    store: &mut Store<'_>,
    vault: Arc<dyn StorageVault>,
) -> Result<()> {
    match command {
        Command::Export { out, yes } => export(local, store, &out, yes),
        Command::Import { file, check, yes } => {
            let account = name(local.id.as_deref().ok_or(Exit::SignIn)?);
            let copies = read_file(local, &file).inspect_err(|_| {
                eprintln!("Choose a readable, intact RChat text backup for the selected account.");
            })?;
            let scopes = copies.len();
            let rows: usize = copies.iter().map(|c| c.messages.len()).sum();
            let conflicts = copies
                .iter()
                .filter(|copy| store.copies.iter().any(|c| c.target().scope == copy.scope))
                .count();
            let over_limit = store.copies.len() + scopes > store::MAX_COPIES;
            if check {
                eprintln!(
                    "Checked the archive locally. Import verifies access and messages online."
                );
                return display(&json!({
                    "account":local.id, "conversations":scopes, "messages":rows,
                    "existing_copies":conflicts, "over_copy_limit":over_limit,
                    "verified_online":false, "imported":0
                }));
            }
            if conflicts != 0 {
                eprintln!(
                    "This backup overlaps {conflicts} saved conversations. Run rchat-cli offline list to review them. No copies were replaced."
                );
                return Err(Exit::Conflict);
            }
            if over_limit {
                eprintln!("Import would exceed the account's saved conversation limit.");
                return Err(Exit::Limit);
            }
            if !yes
                && input(&format!(
                    "Verify {rows} messages online and save {scopes} conversations for {account}? Type import to confirm."
                ))? != "import"
            {
                return Err(Exit::Cancelled);
            }
            // Let releases and withdrawals proceed while the host is paged.
            // insert_all rechecks the sealed index before publishing the batch.
            #[cfg(any(unix, windows))]
            store.background();
            let check = async {
                let (client, hosted, limits) = connect(local, vault).await?;
                if !hosted {
                    eprintln!(
                        "This instance does not offer the hosted downloads needed to check a backup."
                    );
                    return Err(Exit::Disabled);
                }
                restore(&client, store, limits, copies).await
            };
            tokio::select! {
                result = check => result.inspect_err(|exit| match exit {
                    Exit::Unreachable | Exit::Server => eprintln!("Import needs a live connection to check current access. Reconnect and retry."),
                    Exit::Busy => eprintln!("The account is busy or its saved copies changed. Retry the import."),
                    Exit::Missing | Exit::Refused | Exit::Conflict => eprintln!("Could not verify every conversation and message. Check account access, edits, deletions and blocks."),
                    _ => {}
                })?,
                _ = crate::stop_signal()? => return Err(Exit::Cancelled),
            }
            display(&json!({"account":local.id, "imported": scopes, "messages": rows}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::Query, routing::get};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use clap::Parser;
    use rchat_cli_core::{account::LocalBook, output::Secret};
    use std::fs;

    // From web's writeBackup(textCopy(...)), TZ=UTC, 2026-02-02. A
    // sensitive channel with one UTF-8 thread reply. No JS runtime required.
    fn fixture() -> Vec<u8> {
        STANDARD.decode(concat!(
            "UEsDBC0ACAgAAAAAQlwAAAAAAAAAAAAAAAAQAAAAc2NvcGVzL2MtMi5qc29ubHsiaWQiOjIsImNyZWF0ZWRfYXQi",
            "OjM3LCJlZGl0ZWRfYXQiOm51bGwsImV4cGlyZXNfYXQiOm51bGwsImNoYW5uZWxfaWQiOjIsImRtX2lkIjpudWxs",
            "LCJ0aHJlYWRfcm9vdF9pZCI6MSwiY29udGVudCI6ImNhZsOpIPCfjLEiLCJraW5kIjoidXNlciIsImF1dGhvciI6",
            "eyJ1c2VybmFtZSI6ImJlYSIsImRpc3BsYXlfbmFtZSI6IkJlYSIsImF2YXRhcl9raW5kIjoiaWRlbnRpY29uIiwi",
            "YXZhdGFyX2NvbG9yIjpudWxsLCJhdmF0YXJfaW1hZ2UiOm51bGx9LCJjYWxsIjpudWxsLCJtZWRpYSI6bnVsbCwi",
            "cmVwbHlfdG8iOm51bGwsImZvcndhcmQiOm51bGwsInJlcGx5X2NvdW50IjowLCJlbWJlZHMiOltdLCJwaW5fbWVz",
            "c2FnZV9pZCI6bnVsbCwicGlubmVkX2F0IjpudWxsLCJwb2xsIjpudWxsLCJ3ZWJob29rIjpudWxsfQpQSwcIlSIO",
            "EJkBAACZAQAAUEsDBC0ACAgAAAAAQlwAAAAAAAAAAAAAAAANAAAAbWFuaWZlc3QuanNvbnsidiI6MSwia2luZCI6",
            "InJjaGF0LW9mZmxpbmUtYmFja3VwIiwib3JpZ2luIjoiaHR0cHM6Ly9leGFtcGxlLnRlc3QiLCJpbnN0YW5jZSI6",
            "Im9uZSIsInVzZXJuYW1lIjoiYWxpY2UiLCJleHBvcnRlZF9hdCI6MTc2OTk5MDQwMCwic2NvcGVzIjpbeyJzY29w",
            "ZSI6ImM6MiIsInNlcnZlciI6ImNsdWIiLCJsYWJlbCI6ImdlbmVyYWwiLCJzZW5zaXRpdmUiOnRydWUsImNvdW50",
            "IjoxLCJzaGEyNTYiOiI4NGM1NTg3ZjhmZmMyOGYxNjlkZWU4ZGMxMzhlMDkzMDE4OWY5MzJiZWFhZDg5NGVmODMy",
            "NTNjNzI2MDJlMjFhIn1dfQpQSwcI+EhowCcBAAAnAQAAUEsBAi0ALQAICAAAAABCXJUiDhCZAQAAmQEAABAAAAAA",
            "AAAAAAAAAAAAAAAAAHNjb3Blcy9jLTIuanNvbmxQSwECLQAtAAgIAAAAAEJc+EhowCcBAAAnAQAADQAAAAAAAAAA",
            "AAAAAADXAQAAbWFuaWZlc3QuanNvblBLBQYAAAAAAgACAHkAAAA5AwAAAAA=",
        )).unwrap()
    }

    fn owner() -> LocalAccount {
        LocalAccount {
            origin: "https://example.test".into(),
            id: Some("alice@example.test".into()),
            instance_id: Some("one".into()),
            username: Some("alice".into()),
            data_dir: PathBuf::new(),
        }
    }

    fn row() -> Value {
        serde_json::from_slice(entries(&fixture()).unwrap()["scopes/c-2.jsonl"]).unwrap()
    }

    fn make_zip(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut data = vec![];
        let mut zip = ZipWriter::new_stream(&mut data);
        for &(path, body) in parts {
            zip.start_file(path, options()).unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap();
        web_headers(&mut data).unwrap();
        data
    }

    #[test]
    fn require_a_file_for_both_backup_commands() {
        let parse = |s: &str| crate::Options::try_parse_from(s.split_whitespace());
        assert!(parse("rchat-cli offline export --out saved.zip --yes").is_ok());
        assert!(parse("rchat-cli offline import saved.zip").is_ok());
        assert!(parse("rchat-cli export --out saved.zip --yes").is_ok());
        assert!(parse("rchat-cli import saved.zip").is_ok());
        assert!(parse("rchat-cli import saved.zip --check").is_ok());
        assert!(parse("rchat-cli offline import saved.zip --check --yes").is_err());
        assert!(parse("rchat-cli export --seal --out saved.zip").is_err());
        assert!(parse("rchat-cli import --yes").is_err());
        assert!(parse("rchat-cli offline export").is_err());
        assert!(parse("rchat-cli offline import --yes").is_err());
    }

    #[test]
    fn web_fixture_and_native_writer_use_the_same_headers_and_descriptors() {
        let original = fixture();
        let copies = unpack(&owner(), &original).unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].scope, Scope::Channel(2));
        assert_eq!(copies[0].server.as_deref(), Some("club"));
        assert!(copies[0].sensitive);
        assert_eq!(copies[0].messages.keys().copied().collect::<Vec<_>>(), [2]);
        let m: api::Message = serde_json::from_value(row()).unwrap();
        assert_eq!(m.content, "café 🌱");
        assert_eq!(text_copy(&m), row());

        let files = entries(&original).unwrap();
        let path = "scopes/c-2.jsonl";
        let mut native = make_zip(&[(path, files[path]), (INDEX, files[INDEX])]);
        // The web reader ignores extraction versions and DOS timestamps.
        // Everything else, including both descriptors, must match byte-for-byte.
        let directory = ZipArchive::new(Cursor::new(&original)).unwrap().metadata();
        for i in 0..directory.len() {
            let e = directory.entry(i).unwrap();
            let l = e.header_start() as usize;
            let c = e.central_header_start() as usize;
            for range in [l + 4..l + 6, l + 10..l + 14, c + 4..c + 8, c + 12..c + 16] {
                native[range.clone()].copy_from_slice(&original[range]);
            }
        }
        assert_eq!(native, original);
    }

    #[test]
    fn owner_archive_and_payload_checks_precede_import() {
        let bytes = fixture();
        let mut other = owner();
        other.origin.push_str(".elsewhere");
        assert!(unpack(&other, &bytes).is_err());
        let mut other = owner();
        other.instance_id = Some("replaced".into());
        assert!(unpack(&other, &bytes).is_err());
        let mut other = owner();
        other.username = Some("eve".into());
        assert!(unpack(&other, &bytes).is_err());

        let files = entries(&bytes).unwrap();
        let path = "scopes/c-2.jsonl";
        let body = files[path];
        let index = files[INDEX];
        let desc = 30 + path.len() + body.len();
        for i in [
            6,
            8,
            14,
            30,
            30 + path.len(),
            desc,
            desc + 4,
            bytes.len() - 12,
        ] {
            let mut corrupt = bytes.clone();
            corrupt[i] ^= 1;
            assert!(unpack(&owner(), &corrupt).is_err(), "offset {i}");
        }
        for parts in [
            vec![(path, &b"changed\n"[..]), (INDEX, index)],
            vec![("../other", body), (INDEX, index)],
            vec![(path, body), ("extra", body), (INDEX, index)],
        ] {
            assert!(unpack(&owner(), &make_zip(&parts)).is_err());
        }
        for (field, value) in [
            ("scope", json!("c:02")),
            ("server", Value::Null),
            ("scope", json!("c:9007199254740992")),
            ("count", json!(MAX_ROWS + 1)),
            ("count", json!(2)),
            ("sha256", json!("0".repeat(64))),
        ] {
            let mut manifest: Value = serde_json::from_slice(index).unwrap();
            manifest["scopes"][0][field] = value;
            let changed = serde_json::to_vec(&manifest).unwrap();
            assert!(unpack(&owner(), &make_zip(&[(path, body), (INDEX, &changed)])).is_err());
        }
    }

    fn with_rows(rows: &[Value]) -> Vec<u8> {
        let mut data = Vec::new();
        for row in rows {
            serde_json::to_writer(&mut data, row).unwrap();
            data.push(b'\n');
        }
        let mut manifest: Manifest =
            serde_json::from_slice(entries(&fixture()).unwrap()[INDEX]).unwrap();
        manifest.scopes[0].count = rows.len();
        manifest.scopes[0].sha256 = hex(sha256(&data));
        make_zip(&[
            ("scopes/c-2.jsonl", &data),
            (INDEX, &serde_json::to_vec(&manifest).unwrap()),
        ])
    }

    #[test]
    fn reject_invalid_messages_even_with_valid_checksums() {
        for (field, value) in [
            ("expires_at", json!(123)),
            ("unreadable", json!(true)),
            ("kind", json!("poll")),
            ("content", json!("")),
            ("dm_id", json!(2)),
            ("channel_id", json!(3)),
            ("id", json!(MAX_INTEGER + 1)),
            ("thread_root_id", json!(2)),
            ("thread_root_id", json!(0)),
            (
                "media",
                json!(api::MediaRef::server(
                    "c".repeat(32),
                    "private".into(),
                    100,
                    false,
                    None
                )),
            ),
            (
                "e2ee",
                json!({"group":"group","device":"device","epoch":1,"sender_leaf":1,
                            "timer":0,"env":"ciphertext","frank":"commitment"}),
            ),
        ] {
            let mut message = row();
            message[field] = value;
            assert!(unpack(&owner(), &with_rows(&[message])).is_err(), "{field}");
        }
        assert!(unpack(&owner(), &with_rows(&[row(), row()])).is_err());
        assert!(unpack(&owner(), &with_rows(&[])).is_err());
    }

    #[test]
    fn live_check_rejects_deletions_blocks_expiry_and_edits() {
        let verify = |rows: Vec<Value>, blocked: HashSet<String>| {
            let mut copy = unpack(&owner(), &fixture()).unwrap().remove(0);
            let page =
                serde_json::from_value(json!({"scope":"c:2","messages":rows,"next":null})).unwrap();
            checked_page(copy.scope, 3, page, &blocked, &mut copy.messages)
        };
        assert!(verify(vec![], HashSet::new()).is_err());
        assert!(verify(vec![row()], HashSet::from(["bea".to_owned()])).is_err());
        for (field, value) in [
            ("expires_at", json!(123)),
            ("content", json!("edited")),
            ("thread_root_id", Value::Null),
            ("unreadable", json!(true)),
        ] {
            let mut changed = row();
            changed[field] = value;
            assert!(verify(vec![changed], HashSet::new()).is_err());
        }
    }

    #[tokio::test]
    async fn import_seals_only_verified_text_and_export_never_overwrites() {
        let app = Router::new()
            .route("/api/v1/blocks", get(|| async { Json(json!([])) }))
            .route("/api/v1/channels/2/location", get(|| async {
                Json(json!({"kind":"channel","channel_id":2,"channel_name":"general",
                    "sensitive":false,"server":{"name":"club","display_name":"Club","icon_kind":"letter"}}))
            }))
            .route("/api/v1/bulk/{scope}/messages", get(|Query(q):Query<BTreeMap<String,i64>>| async move {
                assert_eq!(q, BTreeMap::from([("before".into(),3),("limit".into(),1)]));
                let mut live = row();
                live["author"]["avatar_image"] = json!("private-avatar");
                live["media"] = json!(api::MediaRef::server("c".repeat(32), "private-file".into(), 100, false, None));
                Json(json!({"scope":"c:2","messages":[live],"next":null}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::builder(format!("http://{}", listener.local_addr().unwrap()))
            .build()
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let root = tempfile::tempdir().unwrap();
        let book = LocalBook::open(root.path()).unwrap();
        let mut local = book.login("example.test", "alice").unwrap();
        local.instance_id = Some("one".into());
        let vault = book
            .unlock(&local, false, |_| {
                Ok(Secret::new("backup vault fixture".into()))
            })
            .unwrap();
        let mut store = Store::open(&local, vault.as_ref()).unwrap();
        let mut forged = row();
        forged["offline_file"] = json!({"offset":0,"bytes":999,"sha256":"forged"});
        forged["author"]["display_name"] = json!("forged name");
        // Stage one valid scope, then fail access on another. No partially
        // imported history should be reachable through the index.
        let mut batch = unpack(&local, &fixture()).unwrap();
        batch.push(Conversation {
            scope: Scope::Dm(8),
            server: None,
            sensitive: false,
            messages: BTreeMap::from([(4, [0; 32])]),
        });
        assert!(restore(&client, &mut store, None, batch).await.is_err());
        assert!(store.copies.is_empty());
        let copies = unpack(&local, &with_rows(&[forged])).unwrap();
        restore(&client, &mut store, None, copies).await.unwrap();
        server.abort();
        drop(store);
        let mut store = Store::open(&local, vault.as_ref()).unwrap();
        let copy = &store.copies[0];
        assert_eq!(copy.target().label, "club#general");
        assert_eq!(copy.sensitive, Some(true));
        let saved = store.read(copy, None, Some(1), 5).unwrap().pop().unwrap();
        assert!(saved.offline_file.is_none());
        assert!(saved.message.media.is_none());
        assert_eq!(saved.message.author.display_name, "Bea");
        assert!(saved.message.author.avatar_image.is_none());

        let output = root.path().canonicalize().unwrap().join("text.zip");
        export(&local, &store, &output, true).unwrap();
        let original = fs::read(&output).unwrap();
        let files = entries(&original).unwrap();
        let text: Value = serde_json::from_slice(files["scopes/c-2.jsonl"]).unwrap();
        assert_eq!(text, row());
        assert_eq!(read_file(&local, &output).unwrap().len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(output.metadata().unwrap().permissions().mode() & 0o077, 0);
            let link = root.path().join("link.zip");
            std::os::unix::fs::symlink(&output, &link).unwrap();
            assert!(export(&local, &store, &link, true).is_err());
            assert!(read_file(&local, &link).is_err());
        }
        assert!(export(&local, &store, &output, true).is_err());
        assert_eq!(fs::read(&output).unwrap(), original);
        let check = Command::Import {
            file: output.clone(),
            check: true,
            yes: false,
        };
        run(check, &local, &mut store, vault.clone()).await.unwrap();
        assert_eq!(store.copies.len(), 1);
        let import = Command::Import {
            file: output,
            check: false,
            yes: true,
        };
        assert_eq!(
            run(import, &local, &mut store, vault.clone()).await,
            Err(Exit::Conflict)
        );
        store.copies[0].withdrawn.insert(1);
        assert!(matches!(pack(&local, &store), Err(Exit::Missing)));

        let mut dm = store
            .start(Target {
                scope: Scope::Dm(8),
                label: "@bea".into(),
            })
            .unwrap();
        let mut message = saved.message;
        message.id = 4;
        message.channel_id = None;
        message.dm_id = Some(8);
        message.thread_root_id = None;
        message.media = Some(api::MediaRef::server(
            "c".repeat(32),
            "hidden-file".into(),
            1,
            false,
            None,
        ));
        store.append(&mut dm, &[Saved::text(message)], 0).unwrap();
        store.commit(dm).unwrap();
        let (bytes, rows, scopes) = pack(&local, &store).unwrap();
        assert_eq!((rows, scopes), (1, 1));
        let files = entries(&bytes).unwrap();
        let spec: Value = serde_json::from_slice(files[INDEX]).unwrap();
        assert_eq!(spec["scopes"][0]["label"], "bea");
        assert_eq!(spec["scopes"][0]["server"], Value::Null);
        assert!(!String::from_utf8_lossy(&bytes).contains("hidden-file"));
        assert_eq!(unpack(&local, &bytes).unwrap()[0].scope, Scope::Dm(8));
        store.deny(Scope::Dm(8)).unwrap();
        assert!(matches!(pack(&local, &store), Err(Exit::Missing)));
    }
}
