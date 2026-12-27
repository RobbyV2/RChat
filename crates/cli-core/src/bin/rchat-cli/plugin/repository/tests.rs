use super::*;
use crate::plugin::{
    Grants, Installed, LocalBook,
    tests::{canonical, manifest, package},
};
use axum::{Router, http::HeaderMap, response::Redirect, routing::get};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jiff::Timestamp;
use rchat_cli_core::output::Secret;
use rchat_crypto::{Suite, hash::sha256, sig::SigningKey};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use url::Url;

const ID: &str = "example-plugin";
const URL: &str = "https://example.test/store/index.json";

fn key(seed: u8) -> String {
    URL_SAFE_NO_PAD.encode(
        SigningKey::from_seed(Suite::C1, &[seed; 32])
            .verifying_key()
            .raw(),
    )
}

fn signed(doc: &Value) -> (Vec<u8>, Vec<u8>) {
    let body = canonical(doc.clone());
    let message = [b"rchat-repo-sig-v1\n".as_slice(), sha256(&body).as_slice()].concat();
    let signer = SigningKey::from_seed(Suite::C1, &[7; 32]);
    let signature = canonical(json!({
        "alg":"ed25519", "key":key(7), "sig":URL_SAFE_NO_PAD.encode(signer.sign(&message).raw())
    }));
    (body, signature)
}

fn listing(p: &Package) -> Value {
    let now = Timestamp::now().as_second();
    let perms = &p.manifest.permissions;
    json!({
        "rchat_repo":1, "serial":3,
        "generated":Timestamp::from_second(now - 60).unwrap().to_string(),
        "expires":Timestamp::from_second(now + 3600).unwrap().to_string(),
        "keys":[{"alg":"ed25519","role":"repo","pub":key(7)}],
        "authors":[{"id":"alice","keys":[{"alg":"ed25519","pub":key(1)}]}],
        "plugins":[{"id":ID,"author":"alice","versions":[{
            "version":p.manifest.version, "min_app":"0.6.0", "api":1,
            "hooks":[], "yanked":false, "key":index::fingerprint(&key(1)).unwrap(),
            "permissions":{"required":perms.required,"optional":perms.optional},
            "package":{"url":"example.rchat-plugin","size":p.bytes.len(),"sha256":p.hash}
        }]}]
    })
}

fn catalog(doc: &Value) -> Result<Catalog> {
    let (bytes, signature) = signed(doc);
    index::verify(
        &Url::parse(URL).unwrap(),
        &bytes,
        &signature,
        &key(7),
        Timestamp::now(),
    )
}

#[test]
fn repository_and_author_signatures_are_independent() {
    let p = package(manifest(), Some(1));
    let doc = listing(&p);
    let (mut body, sig) = signed(&doc);
    let url = Url::parse(URL).unwrap();
    assert!(index::verify(&url, &body, &sig, &key(1), Timestamp::now()).is_err());
    body.push(b' ');
    assert!(index::verify(&url, &body, &sig, &key(7), Timestamp::now()).is_err());
    let verified = catalog(&doc).unwrap();
    let release = &verified.choices[ID];
    assert!(release.inspect(ID, p.bytes.clone()).is_ok());
    assert!(release.inspect("other", p.bytes.clone()).is_err());
    let mut bad = p.bytes;
    bad[0] ^= 1;
    assert!(release.inspect(ID, bad).is_err());
    for seed in [None, Some(2)] {
        let wrong = package(manifest(), seed);
        let catalog = catalog(&listing(&wrong)).unwrap();
        assert!(catalog.choices[ID].inspect(ID, wrong.bytes).is_err());
    }
    for (field, value) in [
        ("version", json!("1.2.3")),
        ("permissions", json!({"required":[], "optional":[]})),
    ] {
        let mut changed = doc.clone();
        changed["plugins"][0]["versions"][0][field] = value;
        let catalog = catalog(&changed).unwrap();
        assert!(
            catalog.choices[ID]
                .inspect(ID, package(manifest(), Some(1)).bytes)
                .is_err()
        );
    }
}

#[test]
fn discovery_rejects_stale_or_ambiguous_indexes_and_skips_ineligible_versions() {
    let mut doc = listing(&package(manifest(), Some(1)));
    for (field, date) in [
        ("generated", "2099-01-01T00:00:00Z"),
        ("expires", "2000-01-01T00:00:00Z"),
        ("expires", "2099-01-01T00:00:00Z"),
    ] {
        let mut bad = doc.clone();
        bad[field] = json!(date);
        assert!(catalog(&bad).is_err());
    }
    let mut duplicate = doc.clone();
    duplicate["plugins"]
        .as_array_mut()
        .unwrap()
        .push(doc["plugins"][0].clone());
    assert!(catalog(&duplicate).is_err());
    let versions = doc["plugins"][0]["versions"].as_array_mut().unwrap();
    for (i, (field, value)) in [
        ("api", json!(1)),
        ("yanked", json!(true)),
        ("min_app", json!("99.0.0")),
        ("api", json!(2)),
        ("hooks", json!(["actions@1"])),
        ("key", json!(key(2))),
        (
            "permissions",
            json!({"required":["page:code"],"optional":[]}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut release = versions[0].clone();
        release["version"] = json!(format!("1.{}.0", i + 1));
        release[field] = value;
        versions.push(release);
    }
    assert_eq!(catalog(&doc).unwrap().choices[ID].version, "1.1.0");
    doc["authors"][0]["revoked"] = json!([{"key":key(1)}]);
    assert!(catalog(&doc).unwrap().choices.is_empty());
}

#[tokio::test]
async fn repository_links_cannot_choose_another_origin_or_escape_the_directory() {
    let index = Url::parse(URL).unwrap();
    for bad in [
        "https://other.test/store/p.rchat-plugin",
        "https://example.test:8443/store/p.rchat-plugin",
        "//example.test/store/p.rchat-plugin",
        "/api/p.rchat-plugin",
        "../p.rchat-plugin",
        "%2e%2e/p.rchat-plugin",
        "a\\b.rchat-plugin",
        "p.rchat-plugin?token=x",
        "p.rchat-plugin#fragment",
        "p.js",
    ] {
        assert!(transport::package_url(&index, bad).is_none(), "{bad}");
    }
    for good in [
        "p.rchat-plugin",
        "/store/p.rchat-plugin",
        "https://example.test/store/p.rchat-plugin",
    ] {
        assert_eq!(
            transport::package_url(&index, good).unwrap().as_str(),
            "https://example.test/store/p.rchat-plugin"
        );
    }
    for bad in [
        "http://example.test/index.json",
        "https://user@example.test/index.json",
        "https://127.0.0.1/index.json?token=x",
        "https://10.0.0.1/index.json",
        "https://example.test/%2e%2e/index.json",
        "https://example.test/file.zip",
    ] {
        assert!(Repository::open(bad).await.is_err(), "{bad}");
    }
}

#[tokio::test]
async fn discovery_download_and_update_use_the_sealed_account_and_never_follow_redirects() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = LocalBook::open(dir.path()).unwrap();
    let account = book.login("example.test", "alice").unwrap();
    book.remember(&account, "site").unwrap();
    let local = book.resolve(Some("example.test"), None, true).unwrap();
    let vault = book
        .unlock(&local, false, |_| {
            Ok(Secret::new("test plugin passphrase".into()))
        })
        .unwrap();
    let store = Store {
        local: &local,
        vault: vault.as_ref(),
    };
    let mut new = manifest();
    new["version"] = json!("1.1.0");
    new["permissions"]["required"] = json!(["read:messages", "act:send"]);
    let p = package(new, Some(1));
    let (body, signature) = signed(&listing(&p));
    let bytes = p.bytes.to_vec();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/store/index.json", listener.local_addr().unwrap());
    let router = Router::new()
        .route(
            "/store/index.json",
            get(move |headers: HeaderMap| async move {
                assert!(!headers.contains_key("authorization") && !headers.contains_key("cookie"));
                body
            }),
        )
        .route(
            "/store/index.json.sig",
            get(move || async move { signature }),
        )
        .route(
            "/store/example.rchat-plugin",
            get(move || async move { bytes }),
        )
        .route(
            "/redirect/index.json",
            get(|| async { Redirect::temporary("/store/index.json") }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut source = Input {
        file_or_id: ID.into(),
        options: Options {
            repo: Some(url.clone()),
            repo_key: Some(key(7)),
        },
        signer: None,
    };
    assert!(matches!(source.load(&store, false).await, Err(Exit::Usage)));
    assert_eq!(
        source.options.list(&store).await.unwrap(),
        [format!("{ID}  1.1.0  {}", key(1))]
    );
    source.signer = Some(key(2));
    assert!(matches!(
        source.load(&store, false).await,
        Err(Exit::Refused)
    ));
    source.signer = Some(key(1));
    assert_eq!(source.load(&store, false).await.unwrap().hash, p.hash);
    assert!(store.list().unwrap().is_empty());
    let old = Installed {
        package: package(manifest(), Some(1)),
        enabled: None,
        grants: Grants::from(["read:messages".into()]),
    };
    store.save(&old, true).unwrap();
    source.signer = None;
    let update = source.load(&store, true).await.unwrap();
    update.check_update(&old.package).unwrap();
    assert_eq!(store.get(ID).unwrap().grants, old.grants);
    assert_eq!(
        store.remember_index(&url, &key(7), 2, "old".into()),
        Err(Exit::Refused)
    );
    assert_eq!(
        store.remember_index(&url, &key(7), 3, "different".into()),
        Err(Exit::Refused)
    );
    let repo = Repository::open(&url).await.unwrap();
    assert_eq!(repo.get(&repo.index, 3).await.unwrap_err(), Exit::Limit);
    let redirect = repo.index.join("/redirect/index.json").unwrap();
    assert_eq!(repo.get(&redirect, 10_000).await.unwrap_err(), Exit::Server);
    server.abort();
    store::forget(&local).unwrap();
    store
        .remember_index(&url, &key(7), 2, "reset".into())
        .unwrap();
}
