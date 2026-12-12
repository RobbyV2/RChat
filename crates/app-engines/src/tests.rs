use super::*;
use serde_json::json;

fn manifest(version: &str) -> Value {
    json!({
        "format":1, "id":"paper", "name":"Paper", "version":version,
        "licence":"MIT AND (Apache-2.0 OR OFL-1.1)", "homepage":"https://example.org",
        "source":{"npm":{"paper":version}},
        "provides":[
            {"kind":"paper.doc","shape":"paper.doc@2","label":"Documents","role":"format",
                "files":["docx"],"text_roots":["stories/body"]},
            {"kind":"sheet","shape":"sheet@1","label":"Sheets","role":"editor"},
            {"role":"newer"}
        ]
    })
}

fn index(version: &str) -> Value {
    json!({
        "format":1, "id":"paper", "version":version, "entry":"entry.js",
        "workers":["worker.js"],"polyfills":["secure-context"],"manifest":manifest(version),
        "files":{
            "entry.js":{"bytes":1,"sha256":hash(b"a"),"type":"text/javascript"},
            "worker.js":{"bytes":1,"sha256":hash(b"b"),"type":"text/javascript"}
        }
    })
}

fn encoded(mut value: Value) -> Arc<[u8]> {
    value.sort_all_objects();
    serde_json::to_vec(&value).unwrap().into()
}

fn package(version: &str) -> Package {
    let bytes = encoded(index(version));
    Package::verify(
        "paper",
        &hash(&bytes),
        Origin::Upstream,
        bytes,
        |path, size| {
            assert_eq!(size, 1);
            let file: &[u8] = if path == "entry.js" { b"a" } else { b"b" };
            Some(Arc::from(file))
        },
    )
    .unwrap()
}

#[test]
fn compiled_manifest_must_match_the_entire_package() {
    let mut changed = manifest("1.0.0");
    changed["future_field"] = json!(true);
    let m = Manifest::read("paper", &encoded(changed), Origin::Upstream).unwrap();
    let missing = Catalog::with_plugins(vec![], vec![], [&m]).unwrap();
    assert_eq!(
        missing.list(&[], |_| true).admin["paper"],
        Problem::MissingPackage
    );
    let mismatch = Catalog::with_plugins(vec![package("1.0.0")], vec![], [&m]).unwrap();
    assert!(mismatch.announce().is_empty());
    assert_eq!(
        mismatch.list(&[], |_| true).admin["paper"],
        Problem::DifferentManifest
    );
    let m = Manifest::read("paper", &encoded(manifest("1.0.0")), Origin::Upstream).unwrap();
    let ok = Catalog::with_plugins(vec![package("1.0.0")], vec![], [&m]).unwrap();
    let listing = ok.list(&[], |_| false);
    assert!(!listing.engines[0].on);
    let row = serde_json::to_value(&listing.engines[0]).unwrap();
    assert_eq!(row["provides"].as_array().unwrap().len(), 2);
    assert_eq!(row["needs"]["workers"], false);
    assert_eq!(row["package"]["bytes"], 2);
    for private in ["source", "homepage", "admin", "manifest"] {
        assert!(row.get(private).is_none());
    }
}

#[test]
fn policies_do_not_come_from_a_manifest() {
    let read = |v| Manifest::read("paper", &encoded(v), Origin::Upstream);
    let mut raw = manifest("1.0.0");
    raw["source"] = json!({"npm":{"@univerjs-pro/other":"1.0.0"}});
    raw["local"] = json!(true);
    assert!(read(raw.clone()).is_err());
    assert!(Manifest::read("paper", &encoded(raw), Origin::Operator).is_ok());
    for (key, value) in [
        ("outbound", json!(["example.org"])),
        ("assets", json!(["../secret"])),
        ("provides", json!([{"role":"unknown"}])),
        ("needs", json!({"workers":1})),
        ("source", json!({"npm":{"paper":"^1.0.0"}})),
        ("licence", json!("MIT OR GPL-3.0")),
    ] {
        let mut raw = manifest("1.0.0");
        raw[key] = value;
        assert!(read(raw).is_err(), "{key}");
    }
    for (i, key, value) in [
        (0, "kind", json!("other.doc")),
        (0, "shape", json!("paper.doc@0")),
        (0, "files", json!(["images/pdf"])),
        (1, "text_roots", json!(["data"])),
        (1, "role", json!("viewer")),
        (1, "shape", json!("sheet@2")),
    ] {
        let mut raw = manifest("1.0.0");
        raw["provides"][i][key] = value;
        assert!(read(raw).is_err(), "{key}");
    }
    let raw = serde_json::to_string(&manifest("1.0.0")).unwrap();
    let raw = raw.replacen('{', r#"{"\u0069d":"other","#, 1);
    assert_eq!(
        Manifest::read("paper", raw.as_bytes(), Origin::Upstream),
        Err(Error::Manifest)
    );
}

#[test]
fn bad_indices_do_not_reach_the_file_reader() {
    let reject = |v: Value| {
        let bytes = encoded(v);
        assert!(
            Package::verify(
                "paper",
                &hash(&bytes),
                Origin::Upstream,
                bytes,
                |_, _| panic!("read a file before checking the index")
            )
            .is_err()
        );
    };
    for path in [
        "package.json",
        "/a",
        "some/../a",
        "a//b",
        "a%2fb",
        "a\\b",
        "constructor",
    ] {
        let mut v = index("1.2.3");
        v["files"][path] = v["files"]["entry.js"].clone();
        reject(v);
    }
    let mut v = index("1.2.3");
    v["files"]["worker.js"]["bytes"] = json!(FILE_LIMIT + 1);
    reject(v);
    let mut v = index("1.2.3");
    v["workers"] = json!(["entry.js"]);
    reject(v);
    let mut v = index("1.2.3");
    v["files"]["worker.js"]["type"] = json!("text/html");
    reject(v);
    let bytes = encoded(index("1.2.3"));
    let error = Package::verify("paper", &hash(&bytes), Origin::Upstream, bytes, |_, _| {
        Some(Arc::from(&b"z"[..]))
    })
    .unwrap_err();
    assert_eq!(error, Error::File);
}

#[test]
fn upgrades_and_rollbacks_announce_only_common_verified_packages() {
    let a = Catalog::new(vec![package("1.0.0")], vec![]).unwrap();
    let b = Catalog::new(vec![package("2.0.0")], vec![package("1.0.0")]).unwrap();
    let old_rows = a.announce();
    let new_rows = b.announce();
    let old = &old_rows[0].hash;
    let new = &new_rows[0].hash;
    let forward = a.list(&[b.announce()], |_| true);
    let rollback = b.list(&[a.announce()], |_| true);
    assert_eq!(&forward.engines[0].package.hash, old);
    assert_eq!(&rollback.engines[0].package.hash, old);
    assert_eq!(rollback.engines[0].description.version, "1.0.0");
    assert_eq!(rollback.admin["paper"], Problem::DifferentCopies);
    assert_eq!(&b.list(&[], |_| true).engines[0].package.hash, new);
    assert!(a.file("paper", new, "entry.js").is_none());
    assert!(a.file("wrong", old, "entry.js").is_none());
    assert!(a.file("paper", old, "../entry.js").is_none());
    assert!(a.file("paper", old, "not-listed").is_none());
    let asset = b.file("paper", old, "entry.js").unwrap();
    assert_eq!(asset.bytes().as_ref(), b"a");
    assert!(
        asset
            .headers()
            .contains(&("access-control-allow-origin", "*"))
    );
    let header = b.file("paper", new, "package.json").unwrap();
    assert_eq!(&hash(&header.bytes()), new);
}
