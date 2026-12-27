use super::*;
use axum::body::{Body, to_bytes};
use clap::{CommandFactory, Parser};
use rchat_crypto::aead::{self, Aead};

const HOST: &str = "abcdefghijklmnopqrstuvwxyz.localhost:40123";
const PRIVATE: &str = "http://abcdefghijklmnopqrstuvwxyz.localhost:40123";

fn site() -> Site {
    Site {
        authority: HOST.into(),
        origin: PRIVATE.into(),
        page: Some(Page::temporary().unwrap()),
        wildcard: None,
    }
}

fn get(path: &str) -> axum::http::request::Builder {
    Request::builder().uri(path).header(header::HOST, HOST)
}

#[test]
fn web_help_and_global_folder() {
    let args = super::super::Options::try_parse_from([
        "rchat-cli",
        "--data-dir",
        "test-dir",
        "web",
        "--ip-address",
    ])
    .unwrap();
    let super::super::Command::Web(args) = args.command else {
        panic!()
    };
    assert_eq!(args.data_dir, Some(PathBuf::from("test-dir")));
    assert!(args.ip_address);
    let mut command = super::super::Options::command();
    assert!(
        command
            .find_subcommand_mut("web")
            .unwrap()
            .render_long_help()
            .to_string()
            .contains("Extensions allowed")
    );
    assert!(
        super::super::Options::try_parse_from(["rchat-cli", "web", "--tls-key", "path"]).is_err()
    );
}

#[tokio::test]
async fn the_saved_origin_listens_on_both_addresses_or_retires_its_label() {
    let dir = tempfile::tempdir().unwrap();
    let folder = WebFolder::open(dir.path()).unwrap();
    let mut origin = Origin::get(&folder, None).unwrap();
    let listeners = origin.bind(&folder).await.unwrap();
    assert_ne!(origin.port, 0);
    let later = Origin::get(&folder, None).unwrap();
    assert_eq!(later.label.len(), 26);
    assert_eq!(later.label, origin.label);
    assert_eq!(later.port, origin.port);
    assert!(
        TcpListener::bind((Ipv4Addr::LOCALHOST, origin.port))
            .await
            .is_err()
    );
    if listeners.len() == 2 {
        assert!(
            TcpListener::bind((Ipv6Addr::LOCALHOST, origin.port))
                .await
                .is_err()
        );
        // Keep just ::1 occupied, so an implementation that only binds
        // 127.0.0.1 would appear to succeed.
        let mut listeners = listeners;
        drop(listeners.remove(0));
        assert_eq!(origin.bind(&folder).await.unwrap_err(), Exit::Conflict);
        let _released_v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, origin.port))
            .await
            .unwrap();
    } else {
        assert_eq!(origin.bind(&folder).await.unwrap_err(), Exit::Conflict);
    }
    let rotated = Origin::get(&folder, None).unwrap();
    assert_ne!(rotated.label, later.label);
    assert_eq!(rotated.port, later.port);
}

#[tokio::test]
async fn only_the_exact_host_can_load_and_only_its_page_can_get_the_key() {
    let site = site();
    for builder in [
        Request::builder().uri("/"),
        Request::builder()
            .uri("/")
            .header(header::HOST, "other.example"),
        get("/").header(header::HOST, HOST),
        get("http://other.example/page"),
        get("http://other.example/users/alice/posts/7/"),
        Request::builder()
            .uri("/user/alice/")
            .header(header::HOST, "other.example"),
    ] {
        let res = site.answer(builder.body(Body::empty()).unwrap()).await;
        assert_eq!(res.status(), StatusCode::MISDIRECTED_REQUEST);
    }
    let key = "/.rchat-cli/page-key";
    for builder in [
        get(key),
        get(key).header("sec-fetch-site", "cross-site"),
        get(key)
            .header("sec-fetch-site", "same-origin")
            .header(header::ORIGIN, "http://other.example"),
    ] {
        let res = site.answer(builder.body(Body::empty()).unwrap()).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
    let fetch = || {
        get(key)
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .unwrap()
    };
    let res = site.answer(fetch()).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(to_bytes(res.into_body(), 32).await.unwrap().len(), 32);
    let public = Site { page: None, ..site };
    assert_eq!(public.answer(fetch()).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn no_api_and_no_service_worker() {
    let site = site();
    let res = site
        .answer(get("/api/v1/me").body(Body::empty()).unwrap())
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    for request in [
        get("/sw.js"),
        get("/a.js").header("Service-Worker", "script"),
    ] {
        let res = site.answer(request.body(Body::empty()).unwrap()).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(res.headers()["clear-site-data"], "\"storage\"");
    }
}

#[tokio::test]
async fn unprotected_network_access_is_never_implicit() {
    let opts =
        super::super::Options::try_parse_from(["rchat-cli", "web", "--host", "0.0.0.0"]).unwrap();
    let super::super::Command::Web(args) = opts.command else {
        panic!()
    };
    assert_eq!(run(args).await, Err(Exit::Refused));
}

#[tokio::test]
async fn credentials_must_be_sealed_and_current_before_the_cli_accepts_them() {
    let site = site();
    let fetch = |path| {
        get(path)
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .unwrap()
    };
    let res = site.answer(fetch("/.rchat-cli/page-key")).await;
    let key: [u8; 32] = to_bytes(res.into_body(), 32)
        .await
        .unwrap()
        .as_ref()
        .try_into()
        .unwrap();
    let path = "/.rchat-cli/secrets";
    let res = site.answer(fetch(path)).await;
    let update = |bytes: Vec<u8>| {
        get(path)
            .method(Method::PUT)
            .header("sec-fetch-site", "same-origin")
            .header(header::ORIGIN, PRIVATE)
            .header(header::IF_MATCH, &res.headers()[header::ETAG])
            .body(Body::from(bytes))
            .unwrap()
    };
    let bytes = b"private sign-in";
    assert_eq!(
        site.answer(update(bytes.to_vec())).await.status(),
        StatusCode::BAD_REQUEST
    );
    let nonce = random::array::<24>().unwrap();
    let sealed = aead::seal(
        Aead::XChaCha20Poly1305,
        &key,
        &nonce,
        b"rchat-cli-web:local:v1",
        bytes,
    )
    .unwrap();
    let record = [&nonce[..], &sealed].concat();
    assert_eq!(
        site.answer(update(record.clone())).await.status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        site.answer(update(record)).await.status(),
        StatusCode::PRECONDITION_FAILED
    );
}
