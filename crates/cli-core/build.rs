//! The release build explicitly names the static client export. Never infer a
//! directory from cwd or serve a filesystem path supplied by an HTTP request.
#[path = "../../apps/desktop/core/src/server/assets/hosted.rs"]
mod hosted;

use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

const CLIENT: &str = concat!(
    r#"<meta name="rchat-cli-web" content="1">"#,
    r#"<script type="module">"#,
    include_str!("src/bin/rchat-cli/web/storage.js"),
    "</script>",
);

fn collect(root: &Path, dir: &Path, files: &mut BTreeMap<String, PathBuf>) {
    for entry in fs::read_dir(dir).expect("read static export") {
        let entry = entry.expect("static file");
        let path = entry.path();
        let kind = entry.file_type().expect("file type");
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            collect(root, &path, files);
        } else {
            assert!(kind.is_file(), "only regular files in the static export");
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            assert!(!name.contains(['\r', '\n']), "invalid asset path");
            // Compressed copies from the exporter predate the HTML markers.
            if !name.ends_with(".gz") && !name.ends_with(".br") && !name.ends_with(".map") {
                files.insert(format!("/{name}"), path);
            }
        }
    }
}

fn digest(bytes: &[u8]) -> String {
    STANDARD.encode(Sha256::digest(bytes))
}

// Next's static HTML uses inline scripts. Grant precisely their hashes instead
// of relaxing script-src on every page.
fn hashes(mut html: &str) -> String {
    let mut hashes = String::new();
    while let Some((_, rest)) = html.split_once("<script") {
        let (_, rest) = rest.split_once('>').expect("script tag");
        let (script, rest) = rest.split_once("</script>").expect("script end");
        if !script.is_empty() {
            hashes.push_str(&format!(
                " 'sha256-{}'",
                digest(script.replace("\r\n", "\n").as_bytes())
            ));
        }
        html = rest;
    }
    hashes
}

fn asset(out: &Path, name: &str, bytes: &[u8], scripts: &str) -> String {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
    gzip.write_all(bytes).unwrap();
    let compressed = gzip.finish().unwrap();
    fs::write(out.join(name), &compressed).unwrap();
    let etag = format!("\"{}\"", digest(bytes));
    let gzip_tag = format!("\"{}\"", digest(&compressed));
    let size = bytes.len();
    format!(
        r#"Asset {{ gzip: include_bytes!({name:?}), size: {size}, etag: {etag:?}, gzip_tag: {gzip_tag:?}, scripts: {scripts:?} }}"#
    )
}

fn main() {
    println!("cargo:rerun-if-env-changed=RCHAT_CLI_WEB_DIR");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../apps/desktop/core/src/server/assets/hosted.rs");
    println!("cargo:rerun-if-changed=src/bin/rchat-cli/web/storage.js");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output"));
    let mut files = BTreeMap::new();
    if let Some(path) = env::var_os("RCHAT_CLI_WEB_DIR") {
        let root = PathBuf::from(path)
            .canonicalize()
            .expect("RCHAT_CLI_WEB_DIR");
        println!("cargo:rerun-if-changed={}", root.display());
        assert!(root.join("index.html").is_file(), "missing web index.html");
        collect(&root, &root, &mut files);
    }
    let mut index = String::from("&[\n");
    for (i, (path, file)) in files.into_iter().enumerate() {
        let bytes = fs::read(&file).expect("read web file");
        let (client, hosted) = if path.ends_with(".html") {
            let html = std::str::from_utf8(&bytes).expect("HTML in UTF-8");
            assert!(
                !html.contains(hosted::HOSTED) && !html.contains("name=\"rchat-cli-web\""),
                "expected an unmarked static export"
            );
            let page = |html: &str, suffix, marker| {
                let marked = hosted::mark(html, marker).expect("static page with a head");
                asset(
                    &out,
                    &format!("{i}-{suffix}.gz"),
                    marked.as_bytes(),
                    &hashes(&marked),
                )
            };
            // Keep scripts inert until private storage is ready. The browser
            // discards duplicate type attributes, so preserve the whole tag
            // inside a template, including the docs site's module scripts.
            let paused = html
                .replace("<script", "<template data-rchat-script><script")
                .replace("</script>", "</script></template>");
            (
                page(&paused, "client", CLIENT),
                format!("Some({})", page(html, "hosted", hosted::HOSTED)),
            )
        } else {
            (
                asset(&out, &format!("{i}.gz"), &bytes, ""),
                "None".to_owned(),
            )
        };
        index.push_str(&format!(
            "Entry {{ path: {path:?}, client: {client}, hosted: {hosted} }},\n"
        ));
    }
    index.push(']');
    fs::write(out.join("web.rs"), index).unwrap();
}
