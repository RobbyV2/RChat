use std::collections::BTreeMap;

use rchat_cli_core::output::Secret;
use rchat_cli_core::seal::{Credential, Error, Folder, Keychain, Record, Vault};
use serde_json::Value;
use zeroize::Zeroizing;

#[derive(Default)]
struct Store(BTreeMap<String, Zeroizing<[u8; 32]>>);

impl Keychain for Store {
    fn get(&mut self, service: &str, user: &str) -> Result<Zeroizing<[u8; 32]>, Error> {
        assert_eq!(user, "data-key");
        self.0.get(service).cloned().ok_or(Error::Keychain)
    }

    fn create(&mut self, service: &str, user: &str, key: &[u8; 32]) -> Result<(), Error> {
        assert_eq!(user, "data-key");
        assert!(service.starts_with("rchat-cli:"));
        if self.0.contains_key(service) {
            return Err(Error::Keychain);
        }
        self.0.insert(service.into(), Zeroizing::new(*key));
        Ok(())
    }
}

const RECORD: Record<'_> = Record {
    account: "user@a.test",
    store: "trust",
    key: "token",
};

#[test]
fn directory_moves_copy_no_secrets_and_never_create_a_second_key() {
    let mut os = Store::default();
    let vault = Vault::unlock(Folder::Empty, Credential::Keychain(&mut os), 1).unwrap();
    let metadata = vault.metadata().unwrap();
    let sealed = vault.seal(RECORD, b"private").unwrap();
    assert_ne!(sealed, vault.seal(RECORD, b"private").unwrap());
    let moved = Vault::unlock(Folder::Sealed(&metadata), Credential::Keychain(&mut os), 2).unwrap();
    assert_eq!(&moved.open(RECORD, &sealed).unwrap()[..], b"private");
    assert_eq!(os.0.len(), 1);
    for swapped in [
        Record {
            account: "user@b.test",
            ..RECORD
        },
        Record {
            store: "trus",
            key: "ttoken",
            ..RECORD
        },
        Record {
            key: "client",
            ..RECORD
        },
    ] {
        assert!(matches!(moved.open(swapped, &sealed), Err(Error::WrongKey)));
    }
    let other = Vault::unlock(Folder::Empty, Credential::Keychain(&mut os), 3).unwrap();
    assert!(other.open(RECORD, &sealed).is_err());
    let mut unavailable = Store::default();
    for folder in [
        Folder::Sealed(&metadata),
        Folder::RecordsWithoutSeal,
        Folder::Sealed(b"{}"),
    ] {
        assert!(Vault::unlock(folder, Credential::Keychain(&mut unavailable), 2).is_err());
    }
    assert!(unavailable.0.is_empty());
}

#[test]
fn recovery_is_bound_to_the_folder_and_is_a_separate_key_purpose() {
    let pass = Secret::new("a unique memorable phrase".into());
    let vault = Vault::unlock(Folder::Empty, Credential::Passphrase(&pass), 1).unwrap();
    let meta = vault.metadata().unwrap();
    let payload = vault.seal(RECORD, b"secret").unwrap();
    let recovery = vault.export(&pass).unwrap();
    let mut os = Store::default();
    let other = Vault::unlock(Folder::Empty, Credential::Keychain(&mut os), 1).unwrap();
    let other_meta = other.metadata().unwrap();
    assert!(matches!(
        Vault::import(
            Folder::Sealed(&other_meta),
            &recovery,
            &pass,
            Credential::Keychain(&mut os),
            2
        ),
        Err(Error::WrongFolder)
    ));
    let restored = Vault::import(
        Folder::Sealed(&meta),
        &recovery,
        &pass,
        Credential::Keychain(&mut os),
        2,
    )
    .unwrap();
    let both = restored.metadata().unwrap();
    let opened = Vault::unlock(Folder::Sealed(&both), Credential::Passphrase(&pass), 3).unwrap();
    assert_eq!(&opened.open(RECORD, &payload).unwrap()[..], b"secret");
    let mut meta: Value = serde_json::from_slice(&meta).unwrap();
    let recovery: Value = serde_json::from_slice(&recovery).unwrap();
    meta["wraps"][0]["wrapped"] = recovery["sealed"].clone();
    meta["wraps"][0]["salt"] = recovery["salt"].clone();
    assert!(matches!(
        Vault::unlock(
            Folder::Sealed(meta.to_string().as_bytes()),
            Credential::Passphrase(&pass),
            3
        ),
        Err(Error::WrongKey)
    ));
    meta["wraps"][0]["kdf"]["m"] = u32::MAX.into();
    assert!(matches!(
        Vault::unlock(
            Folder::Sealed(meta.to_string().as_bytes()),
            Credential::Passphrase(&pass),
            3
        ),
        Err(Error::Unsupported)
    ));
}
