use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::Parser;
use flate2::{Compression, Crc, write::DeflateEncoder};
use rchat_cli_core::output::Secret;
use rchat_crypto::{Suite, hash::sha256, sig::SigningKey};
use serde_json::{Value, json};
use std::{fs, io::Write};
use zeroize::Zeroizing;

#[path = "tests/execution.rs"]
mod execution;
#[path = "tests/resolution.rs"]
mod resolution;

pub(super) fn canonical(mut value: Value) -> Vec<u8> {
    value.sort_all_objects();
    serde_json::to_vec(&value).unwrap()
}

pub(super) fn manifest() -> Value {
    json!({
        "id": "example-plugin", "name": "Example", "version": "1.0.0",
        "min_app": "0.6.0", "api": 1, "license": "MIT",
        "permissions": {"required": ["read:messages"], "optional": ["read:encrypted"]},
        "parts": {"worker": "worker.js"},
        "files": {"worker.js": package::digest(b"opaque worker")}
    })
}

fn entries(metadata: Value, key: Option<u8>) -> Vec<(&'static str, Vec<u8>)> {
    let body = canonical(metadata);
    let mut files = vec![
        ("manifest.json", body.clone()),
        ("worker.js", b"opaque worker".to_vec()),
    ];
    if let Some(seed) = key {
        let signer = SigningKey::from_seed(Suite::C1, &[seed; 32]);
        let message = [
            b"rchat-plugin-sig-v1\n".as_slice(),
            sha256(&body).as_slice(),
        ]
        .concat();
        files.push((
            "SIGNATURE",
            canonical(json!({
                "alg": "ed25519",
                "key": URL_SAFE_NO_PAD.encode(signer.verifying_key().raw()),
                "sig": URL_SAFE_NO_PAD.encode(signer.sign(&message).raw())
            })),
        ));
    }
    files
}

// Same layout as packages/plugin/src/package_writer.ts, with optional raw DEFLATE.
fn zip(files: &[(&str, Vec<u8>)], compress: bool) -> Zeroizing<Vec<u8>> {
    let mut bytes = Zeroizing::new(Vec::new());
    let mut directory = Vec::new();
    for (name, body) in files {
        let data = if compress {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
            encoder.write_all(body).unwrap();
            encoder.finish().unwrap()
        } else {
            body.clone()
        };
        let mut crc = Crc::new();
        crc.update(body);
        let mut header = [0u8; 30];
        header[..4].copy_from_slice(b"PK\x03\x04");
        header[4] = 20;
        header[8] = if compress { 8 } else { 0 };
        header[14..18].copy_from_slice(&crc.sum().to_le_bytes());
        header[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());
        header[22..26].copy_from_slice(&(body.len() as u32).to_le_bytes());
        header[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
        let mut central = [0u8; 46];
        central[..4].copy_from_slice(b"PK\x01\x02");
        central[6..32].copy_from_slice(&header[4..]);
        central[42..46].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&data);
        directory.extend_from_slice(&central);
        directory.extend_from_slice(name.as_bytes());
    }
    let mut end = [0u8; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    end[8..10].copy_from_slice(&(files.len() as u16).to_le_bytes());
    end[10..12].copy_from_slice(&(files.len() as u16).to_le_bytes());
    end[12..16].copy_from_slice(&(directory.len() as u32).to_le_bytes());
    end[16..20].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&directory);
    bytes.extend_from_slice(&end);
    bytes
}

pub(super) fn package(value: Value, key: Option<u8>) -> Package {
    Package::inspect(zip(&entries(value, key), false)).unwrap()
}

#[test]
fn signature_and_file_set_must_match_the_reviewed_bytes() {
    let mut files = entries(manifest(), Some(13));
    files.push(("BUILD.json", b"{}".to_vec()));
    for deflate in [false, true] {
        let checked = Package::inspect(zip(&files, deflate)).unwrap();
        assert!(checked.signer.is_some());
        checked.verify(checked.signer.as_deref()).unwrap();
        assert_eq!(checked.verify(Some("another-key")), Err(Exit::Refused));
    }
    let unsigned = package(manifest(), None);
    assert_eq!(unsigned.verify(None), Err(Exit::Refused));
    let mut changed = manifest();
    changed["version"] = json!("1.1.0");
    let mut wrong_signature = entries(changed, None);
    wrong_signature.push(files[2].clone());
    assert!(Package::inspect(zip(&wrong_signature, false)).is_err());
    for name in [
        "assets/extra",
        "page.js",
        "../escape",
        "WORKER.js",
        "assets//x",
        "a\\b",
    ] {
        files.push((name, vec![]));
        if name == "assets/extra" {
            assert!(Package::inspect(zip(&files, false)).is_err());
        } else {
            assert!(archive::read(&zip(&files, false)).is_none());
        }
        files.pop();
    }
    files[1].1.push(1);
    assert!(Package::inspect(zip(&files, false)).is_err());
    files.remove(1);
    assert!(Package::inspect(zip(&files, false)).is_err());
}

#[test]
fn inspection_rejects_opaque_wasm_even_with_a_valid_signature() {
    let mut value = manifest();
    value["parts"]["wasm"] = json!("plugin.wasm");
    value["abi"] = json!("rchat-1");
    value["files"]["plugin.wasm"] = json!(package::digest(b"opaque"));
    let mut files = entries(value, Some(1));
    files.push(("plugin.wasm", b"opaque".to_vec()));
    assert!(matches!(
        Package::inspect(zip(&files, false)),
        Err(Exit::Refused)
    ));
}

#[test]
fn package_inputs_are_bounded_regular_files() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("example.rchat-plugin");
    assert!(matches!(store::file(&path), Err(Exit::Missing)));
    assert!(matches!(store::file(folder.path()), Err(Exit::Refused)));
    fs::write(&path, zip(&entries(manifest(), None), false).as_slice()).unwrap();
    assert!(store::file(&path).is_ok());
    #[cfg(unix)]
    {
        let link = folder.path().join("alias");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(matches!(store::file(&link), Err(Exit::Refused)));
    }
    fs::File::create(&path)
        .unwrap()
        .set_len(archive::PACKED as u64 + 1)
        .unwrap();
    assert!(matches!(store::file(&path), Err(Exit::Limit)));
}

#[test]
fn reject_mismatched_directories_hidden_entries_and_size_lies() {
    let files = entries(manifest(), None);
    let original = zip(&files, true);
    let end = original.len() - 22;
    let central = u32::from_le_bytes(original[end + 16..end + 20].try_into().unwrap()) as usize;
    for pos in [
        0,
        8,
        14,
        18,
        22,
        26,
        30,
        central + 38,
        central + 42,
        end + 20,
    ] {
        let mut bad = original.clone();
        bad[pos] ^= if pos == central + 38 { 16 } else { 1 };
        assert!(archive::read(&bad).is_none());
    }
    for size in [2u32, 65_537, u32::MAX] {
        let mut bad = original.clone();
        bad[22..26].copy_from_slice(&size.to_le_bytes());
        bad[central + 24..central + 28].copy_from_slice(&size.to_le_bytes());
        assert!(archive::read(&bad).is_none());
    }
    for n in 0..original.len() {
        assert!(archive::read(&original[..n]).is_none());
    }
}

#[test]
fn reject_noncanonical_and_ambiguous_manifests_and_unsupported_authority() {
    let mut files = entries(manifest(), None);
    files[0].1.splice(1..1, br#""api":1,"#.iter().copied());
    assert!(Package::inspect(zip(&files, false)).is_err());
    for field in ["name", "license"] {
        let mut value = manifest();
        value[field] = json!("plugin\u{202e}fake");
        assert!(Package::inspect(zip(&entries(value, None), false)).is_err());
    }
    for permission in [
        "read:encrypted",
        "page:code",
        "app:frame",
        "scope:x",
        "net:*.com",
        "net:127.1",
        "net:x.test\n",
        "act:calls",
    ] {
        let mut value = manifest();
        value["permissions"] = json!({"required": [permission], "optional": []});
        assert_eq!(package(value, None).supported(), Err(Exit::Refused));
    }
    let mut value = manifest();
    value["min_app"] = json!("99.0.0");
    assert_eq!(package(value, None).supported(), Err(Exit::Disabled));
}

#[test]
fn update_cannot_change_author_or_downgrade_even_with_a_valid_signature() {
    let old = package(manifest(), Some(1));
    let mut newer = manifest();
    newer["version"] = json!("1.1.0");
    let next = package(newer.clone(), Some(1));
    next.check_update(&old).unwrap();
    assert_eq!(old.check_update(&next), Err(Exit::Conflict));
    for key in [None, Some(2)] {
        assert_eq!(
            package(newer.clone(), key).check_update(&old),
            Err(Exit::Conflict)
        );
    }
}

#[test]
fn permissions_are_exact_and_revoking_message_access_cascades() {
    let perms = package(manifest(), None).manifest.permissions;
    let none = Grants::new();
    for permission in ["read:encrypted", "net:*", "read:profile"] {
        assert_eq!(
            permissions::change(&perms, &none, permission, true),
            Err(Exit::Refused)
        );
    }
    let messages = permissions::change(&perms, &none, "read:messages", true).unwrap();
    let both = permissions::change(&perms, &messages, "read:encrypted", true).unwrap();
    assert_eq!(
        permissions::change(&perms, &both, "read:messages", false).unwrap(),
        none
    );
}

#[test]
fn installs_are_sealed_rechecked_and_removed_only_for_the_selected_account() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(dir.path()).unwrap();
    for (host, site) in [("a.test", "first"), ("b.test", "second")] {
        let account = book.login(host, "alice").unwrap();
        book.remember(&account, site).unwrap();
    }
    let a = book.resolve(Some("a.test"), None, true).unwrap();
    let b = book.resolve(Some("b.test"), None, true).unwrap();
    assert_eq!(a.data_dir, b.data_dir);
    let unlock = |local| {
        book.unlock(local, false, |_| {
            Ok(Secret::new("test plugin passphrase".into()))
        })
        .unwrap()
    };
    let (a_vault, b_vault) = (unlock(&a), unlock(&b));
    let first = Store {
        local: &a,
        vault: a_vault.as_ref(),
    };
    let second = Store {
        local: &b,
        vault: b_vault.as_ref(),
    };
    let mut installed = Installed {
        package: package(manifest(), Some(13)),
        grants: Grants::from(["read:messages".into()]),
        enabled: None,
    };
    let id = "example-plugin";
    first.save(&installed, true).unwrap();
    assert_eq!(first.save(&installed, true), Err(Exit::Conflict));
    assert_eq!(first.get(id).unwrap().grants, installed.grants);
    assert!(first.get(id).unwrap().enabled.is_none());
    let plan = first.resolve(&installed, true).unwrap();
    // Resolving metadata never executes a plugin. This fixture is invalid JS,
    // and must fail when activation actually starts the worker.
    assert!(runtime::execute(&first, &installed, &plan, None).is_err());
    assert!(second.list().unwrap().is_empty());
    let path = fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("plugin-"))
        .unwrap()
        .path();
    let mut raw = fs::read(&path).unwrap();
    for field in ["opaque worker", "read:messages", id] {
        assert!(!raw.windows(field.len()).any(|w| w == field.as_bytes()));
    }
    installed.grants.clear();
    second.save(&installed, true).unwrap();
    *raw.last_mut().unwrap() ^= 1;
    fs::write(&path, raw).unwrap();
    assert!(matches!(first.get(id), Err(Exit::Refused)));
    purge(&a).unwrap();
    assert!(first.list().unwrap().is_empty());
    assert!(second.get(id).unwrap().grants.is_empty());
    second.remove(id).unwrap();
    assert!(second.list().unwrap().is_empty());
}

#[test]
fn run_only_accepts_an_id_and_no_blanket_confirmation() {
    let parse = |args: &[&str]| {
        super::super::Options::try_parse_from(
            ["rchat-cli", "plugin"]
                .into_iter()
                .chain(args.iter().copied()),
        )
    };
    assert!(parse(&["verify", "local.rchat-plugin"]).is_ok());
    assert!(parse(&["install", "local.rchat-plugin", "--signer", "key"]).is_ok());
    assert!(parse(&["list", "--repo", "https://example.test/index.json"]).is_err());
    assert!(parse(&["install", "example", "--repo-key", "key"]).is_err());
    for verb in ["install", "update"] {
        assert!(
            parse(&[
                verb,
                "example",
                "--repo",
                "https://example.test/index.json",
                "--repo-key",
                "repo",
                "--signer",
                "author"
            ])
            .is_ok()
        );
    }
    assert!(parse(&["grant", "translate", "read:messages"]).is_ok());
    assert!(parse(&["install", "local.rchat-plugin", "--yes"]).is_err());
    for verb in ["enable", "disable", "run"] {
        assert!(parse(&[verb, "translate"]).is_ok());
        assert!(parse(&[verb, "translate", "--yes"]).is_err());
    }
    assert!(parse(&["run", "translate", "secret input"]).is_err());
    assert!(parse(&["run", "translate", "--token=secret"]).is_err());
    assert!(parse(&["dev", "http://localhost", "--token=secret"]).is_err());
}
