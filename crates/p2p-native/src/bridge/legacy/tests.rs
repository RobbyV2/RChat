use super::*;
use crate::bridge::member::Member;
use rchat_p2p::proto::keys::{self, KeyPair};
use sqlx::sqlite::SqliteJournalMode;

fn typed(bytes: &[u8]) -> Value {
    let mut encoded = b64u(bytes).replace('-', "+").replace('_', "/");
    while !encoded.len().is_multiple_of(4) {
        encoded.push('=');
    }
    json!({"encoded":encoded,"byteOffset":0,"length":bytes.len(),"maxByteLength":bytes.len(),"resizable":false})
}

fn previous() -> (String, String, String) {
    let ik = KeyPair::from_seed([2; 32]);
    let dk = KeyPair::from_seed([8; 32]);
    let profile = keys::sign_profile(&ik, "Widget bridge", 1, None).unwrap();
    let cert = keys::sign_cert(&ik, &dk.pk, 1, "Bridge").unwrap();
    let pair = |key: &KeyPair| json!({"sk":typed(&key.sk),"pk":typed(&key.pk)});
    let stored = json!({"id":"me","ik":pair(&ik),"dk":pair(&dk),"cert":cert,"certs":["#cert"],
        "profile":profile,"revocations":[],"suffix":1,"created":1,"moved":null,
        "$types":{"ik.sk":"uint8array","ik.pk":"uint8array","dk.sk":"uint8array","dk.pk":"uint8array",
        "certs":"arrayNonindexKeys","certs.0":"#","revocations":"arrayNonindexKeys"}});
    (
        stored.to_string(),
        ik.id(),
        keys::with_suffix(&keys::peer_id(&dk.pk), 1),
    )
}

async fn fixture(dir: &Path) -> SqliteConnection {
    fs::create_dir(dir.join("db")).unwrap();
    let db = dir.join("db").join(FILENAME);
    let mut db = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&db)
            .journal_mode(SqliteJournalMode::Wal)
            .create_if_missing(true),
    )
    .await
    .unwrap();
    let (previous, _, _) = previous();
    sqlx::raw_sql(
        "CREATE TABLE S_self(key BLOB PRIMARY KEY,value BLOB);
        CREATE TABLE S_meta(key BLOB PRIMARY KEY,value BLOB);
        CREATE TABLE S_contacts(key BLOB PRIMARY KEY,value BLOB);
        CREATE TABLE S_rooms(key BLOB PRIMARY KEY,value BLOB);
        CREATE TABLE S_idents(key BLOB PRIMARY KEY,value BLOB);
        CREATE TABLE S_codes(key BLOB PRIMARY KEY,value BLOB);",
    )
    .execute(&mut db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO S_self VALUES('Ɛ-me',?)")
        .bind(previous)
        .execute(&mut db)
        .await
        .unwrap();
    sqlx::raw_sql(r#"INSERT INTO S_contacts VALUES('Ɛ-alice','{"ik":"alice","state":"mutual"}');
        INSERT INTO S_idents VALUES('Ɛ-bob','{"ik":"bob","profile":{"name":"Bob"}}');
        INSERT INTO S_rooms VALUES('Ɛ-room','{"id":"room","name":"Room ^^ name"}');
        INSERT INTO S_codes VALUES('Ɛ-code','{"hash":"code","secret":"sample invitation"}');
        INSERT INTO S_meta VALUES('Ɛ-bridge_rooms','{"$":[{"room":"room","since":1,"listed":true}],"$types":{"$":{"":"arrayNonindexKeys"}}}');
        INSERT INTO S_meta VALUES('Ɛ-chain2
room
dev','{"seq":42}');
        INSERT INTO S_meta VALUES('Ɛ-device_keys','{"not":"imported"}');"#).execute(&mut db).await.unwrap();
    db
}

#[tokio::test]
async fn imports_wal_without_mutating_the_old_files_or_reusing_them_after_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let old = fixture(path).await;
    let input = path.join("db").join(FILENAME);
    let wal = input.with_file_name(format!("{FILENAME}-wal"));
    let original = fs::read(&input).unwrap();
    let changes = fs::read(&wal).unwrap();
    assert!(!changes.is_empty());
    let (_, identity, peer) = previous();
    let first = Member::open(path).await.unwrap();
    assert_eq!(first.ik.id(), identity);
    assert_eq!(first.peer, peer);
    assert_eq!(first.hello["certs"][0], first.hello["cert"]);
    assert_eq!(
        first.all(Table::Contacts).await.unwrap()[0]["state"],
        "mutual"
    );
    assert_eq!(first.all(Table::Idents).await.unwrap()[0]["ik"], "bob");
    assert_eq!(
        first.all(Table::Rooms).await.unwrap()[0]["name"],
        "Room ^ name"
    );
    assert_eq!(
        first.all(Table::Codes).await.unwrap()[0]["secret"],
        "sample invitation"
    );
    assert_eq!(
        first
            .get(Table::Meta, "bridge_rooms")
            .await
            .unwrap()
            .unwrap()[0]["listed"],
        true
    );
    assert_eq!(
        first
            .get(Table::Meta, "chain2\nroom\ndev")
            .await
            .unwrap()
            .unwrap()["seq"],
        42
    );
    assert!(
        first
            .get(Table::Meta, "device_keys")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(fs::read(input).unwrap(), original);
    assert_eq!(fs::read(wal).unwrap(), changes);
    drop(first);
    old.close().await.unwrap();
    fs::remove_dir_all(path.join("db")).unwrap();
    let next = Member::open(path).await.unwrap();
    assert_eq!(next.ik.id(), identity);
    assert_eq!(next.peer, peer);
    let native = fs::read(path.join("member/p2p.redb")).unwrap();
    let secret = b"sample invitation";
    assert!(!native.windows(secret.len()).any(|s| s == secret));
}

#[tokio::test]
async fn damaged_identity_stops_the_migration_and_can_be_retried() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut db = fixture(path).await;
    sqlx::query("UPDATE S_self SET value='{}'")
        .execute(&mut db)
        .await
        .unwrap();
    assert!(Member::open(path).await.is_err());
    assert!(!path.join("member").exists());
    let (data, ik, _) = previous();
    sqlx::query("UPDATE S_self SET value=?")
        .bind(data)
        .execute(&mut db)
        .await
        .unwrap();
    db.close().await.unwrap();
    let restored = Member::open(path).await.unwrap();
    assert_eq!(restored.ik.id(), ik);
}

#[tokio::test]
async fn a_new_bridge_keeps_the_same_keys_across_starts() {
    let dir = tempfile::tempdir().unwrap();
    let first = Member::open(dir.path()).await.unwrap();
    let (ik, peer) = (first.ik.id(), first.peer.clone());
    drop(first);
    let next = Member::open(dir.path()).await.unwrap();
    assert_eq!(ik, next.ik.id());
    assert_eq!(peer, next.peer);
    drop(next);
    fs::remove_file(dir.path().join("member/device.keys")).unwrap();
    assert!(Member::open(dir.path()).await.is_err());
}
