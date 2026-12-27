use super::*;
use crate::db::{self, letters};

fn core(author: &str, ts: i64) -> LetterCore {
    LetterCore {
        v: 1,
        kind: LetterKind::Message as i32,
        author: format!("{author}@a.test"),
        uid: "1".into(),
        ts,
        salt: vec![1; 16],
        kc: vec![2; 32],
        sealed: vec![3; 256 + 28],
        ..Default::default()
    }
}

fn parse(c: LetterCore, snapshot: Option<Snapshot>) -> sqlx::Result<Object> {
    let raw = c.encode_to_vec();
    Object::parse(
        LetterObject {
            id: content_id(&raw),
            core: raw,
            ..Default::default()
        },
        snapshot,
    )
}

fn forward(files: Vec<LetterFile>, included: Vec<LetterFile>) -> sqlx::Result<Object> {
    let mut c = core("alice", 2);
    c.files = files;
    c.kind = LetterKind::Forward as i32;
    let raw = SnapshotCore {
        v: 1,
        author: "bob@a.test".into(),
        source: content_id(b"source"),
        ts: 1,
        forwarder: c.author.clone(),
        sealed: vec![4; 256 + 28],
        files: included,
        ..Default::default()
    }
    .encode_to_vec();
    let id = B64.encode(Sha256::digest(
        [b"rchat-letter-snap1\0".as_slice(), &raw].concat(),
    ));
    c.share = vec![id.clone()];
    parse(
        c,
        Some(Snapshot {
            id,
            core: raw,
            ..Default::default()
        }),
    )
}

#[test]
fn snapshots_share_the_ciphertext_budget_and_position_space() {
    let file = LetterFile {
        size: 65560,
        sha256: vec![1; 32],
        ..Default::default()
    };
    let mut second = file.clone();
    second.sha256.fill(2);
    let snapshot_only = forward(vec![], vec![file.clone()]).unwrap();
    assert!(snapshot_only.has_files());
    let both = forward(vec![file.clone()], vec![second.clone()]).unwrap();
    assert_eq!(
        both.files().map(|f| f.sha256[0]).collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(forward(vec![file.clone(); 6], vec![file.clone(); 5]).is_err());
    second.size = 8 + 16 * 65552;
    assert!(forward(vec![file.clone()], vec![second]).is_err());
    let mut clear = file.clone();
    clear.name = "private.txt".into();
    assert!(forward(vec![], vec![clear]).is_err());
    let mut clear = file;
    clear.mime = "text/plain".into();
    assert!(forward(vec![], vec![clear]).is_err());
}

#[tokio::test]
async fn a_blind_request_gets_only_its_own_wrap_and_accept_restores_only_its_path() {
    for (state, handle) in crate::api::test_util::each_db("sealed_letter_path").await {
        let db = &state.db;
        for name in ["alice", "bob", "carol"] {
            db::NewUser::plain(name).add(db).await;
        }
        let root = parse(core("alice", 1), None).unwrap();
        let cid = &root.cid;
        let reply = |ts| {
            let mut c = core("bob", ts);
            c.salt.clear();
            c.cid = cid.clone();
            c.parent = cid.clone();
            c.share = vec![cid.clone()];
            c.parent_proof = Sha256::digest(
                [
                    b"rchat-letter-pp2\0".as_slice(),
                    &root.object.core,
                    b"\0bob@a.test\x001",
                ]
                .concat(),
            )
            .to_vec();
            parse(c, None).unwrap()
        };
        let private = reply(2);
        let added = reply(3);
        let wrap = |object: &Object, key: &str| KeyWrap {
            object: object.object.id.clone(),
            key: key.into(),
            wrap: vec![1],
        };
        let mut tx = db::begin_write(db).await.unwrap();
        root.store(&mut tx, Some("alice"), 1, &[]).await.unwrap();
        root.deliver(&mut tx, "bob", "bcc", &wrap(&root, "bob"), 1, false)
            .await
            .unwrap();
        sqlx::query("INSERT INTO letter_bcc(id,address) VALUES($1,'bob@a.test')")
            .bind(cid)
            .execute(&mut *tx)
            .await
            .unwrap();
        private.store(&mut tx, Some("bob"), 2, &[]).await.unwrap();
        private
            .deliver(&mut tx, "alice", "bcc", &wrap(&private, "alice"), 2, false)
            .await
            .unwrap();
        added.held(&mut tx, "bob").await.unwrap();
        added.store(&mut tx, Some("bob"), 3, &[]).await.unwrap();
        added
            .deliver(&mut tx, "carol", "bcc", &wrap(&added, "carol"), 3, true)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let pending = letters::thread(db, "carol", cid, 4).await.unwrap().unwrap();
        assert_eq!(pending.messages.len(), 1);
        assert!(pending.messages[0].request);
        assert_eq!(pending.messages[0].reasons, "bcc");
        let sealed = pending.messages[0].sealed.as_ref().unwrap();
        assert_eq!(
            sealed.wrap,
            Some(B64.encode(wrap(&added, "carol").encode_to_vec()))
        );
        assert!(letters::accept_request(db, "carol", cid).await.unwrap());
        let accepted = letters::thread(db, "carol", cid, 5).await.unwrap().unwrap();
        assert_eq!(accepted.messages.len(), 2);
        assert_eq!(&accepted.messages[0].id, cid);
        assert!(accepted.messages[0].sealed.as_ref().unwrap().wrap.is_none());
        assert!(
            accepted
                .messages
                .iter()
                .all(|m| !m.request && m.bcc.is_empty())
        );
        assert_eq!(accepted.messages[1].id, added.object.id);
        // A later direct delivery replaces the chain reason without a new row.
        let mut tx = db::begin_write(db).await.unwrap();
        root.deliver(&mut tx, "carol", "bcc", &wrap(&root, "carol"), 6, false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let updated = letters::thread(db, "carol", cid, 7).await.unwrap().unwrap();
        assert_eq!(updated.messages.len(), 2);
        assert_eq!(updated.messages[0].reasons, "bcc");
        assert!(updated.messages[0].sealed.as_ref().unwrap().wrap.is_some());
        handle.done(state).await;
    }
}
