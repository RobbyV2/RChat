//! Uploads reach an S3-compatible store whose certificate comes from a private CA once that CA
//! is in the system's trust store (here `SSL_CERT_FILE`, as rustls-native-certs reads it).

use std::sync::Arc;

use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use s3::{Bucket, Region, creds::Credentials};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::rustls::{self, pki_types::PrivateKeyDer};

#[tokio::test]
async fn a_store_behind_a_private_ca_is_reached_once_the_ca_is_installed() {
    let mut ca = CertificateParams::new(Vec::<String>::new()).expect("ca params");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_key = KeyPair::generate().expect("ca key");
    let ca_cert = ca.self_signed(&ca_key).expect("ca");
    let issuer = Issuer::new(ca, ca_key);
    let key = KeyPair::generate().expect("key");
    let leaf = CertificateParams::new(vec!["localhost".to_string()])
        .expect("params")
        .signed_by(&key, &issuer)
        .expect("leaf");

    let dir = std::env::temp_dir().join(format!("rchat_s3_ca_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let roots = dir.join("roots.pem");
    std::fs::write(&roots, ca_cert.pem()).expect("roots");
    // SAFETY: the only test in this binary, before any thread reads the environment.
    unsafe { std::env::set_var("SSL_CERT_FILE", &roots) };

    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("versions")
    .with_no_client_auth()
    .with_single_cert(
        vec![leaf.der().clone()],
        PrivateKeyDer::try_from(key.serialize_der()).expect("key der"),
    )
    .expect("server config");
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let store = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let Ok(mut stream) = tls.accept(socket).await else {
                continue;
            };
            let mut asked = Vec::new();
            let mut buf = [0u8; 4096];
            while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => asked.extend_from_slice(&buf[..n]),
                }
            }
            let _ = stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nstash",
                )
                .await;
            let _ = stream.shutdown().await;
        }
    });

    let region = Region::Custom {
        region: "us-east-1".to_string(),
        endpoint: format!("https://localhost:{port}"),
    };
    let keys = Credentials::new(Some("key"), Some("secret"), None, None, None).expect("keys");
    let bucket = Bucket::new("rchat", region, keys)
        .expect("bucket")
        .with_path_style();
    let got = bucket
        .get_object("media/one")
        .await
        .expect("object over TLS");
    assert_eq!(got.bytes().as_ref(), b"stash");
    store.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
