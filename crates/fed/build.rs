use std::path::PathBuf;

const SECRETS: [&str; 6] = [
    "PreviewRequest",
    "SealedKey",
    "ShareKey",
    "SealedFile",
    "DeliverResponse",
    "PutObjectsRequest",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("../../proto");
    let package = root.join("rchat/fed/v1");
    println!("cargo:rerun-if-changed={}", package.display());
    let mut files = std::fs::read_dir(&package)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    files.retain(|path| path.extension().is_some_and(|ext| ext == "proto"));
    files.sort();
    let schema = protox::compile(&files, [&root])?;
    // The relay carries private messages and user credentials. Keep even newly
    // added request, response and nested payload types out of debug output.
    let relay = schema
        .file
        .iter()
        .filter(|f| {
            matches!(
                f.name(),
                "rchat/fed/v1/servers.proto"
                    | "rchat/fed/v1/rooms.proto"
                    | "rchat/fed/v1/apps.proto"
            )
        })
        .flat_map(|f| f.message_type.iter().map(|m| m.name()));
    let private = SECRETS
        .into_iter()
        .chain(relay)
        .map(|name| format!(".rchat.fed.v1.{name}"));
    prost_build::Config::new()
        .skip_debug(private)
        .compile_fds(schema)?;
    Ok(())
}
