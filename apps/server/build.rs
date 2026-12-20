use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let result = Command::new("git").args(args).output().ok()?;
    result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

fn revision() -> Option<String> {
    if !std::path::Path::new("../../.git").exists() {
        return None;
    }
    let reference = git(&["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "packed-refs"]
        .into_iter()
        .chain(reference.as_deref())
    {
        if let Some(path) = git(&["rev-parse", "--git-path", name])
            && std::path::Path::new(&path).is_file()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    git(&["rev-parse", "--verify", "HEAD"])
}

#[allow(clippy::disallowed_methods)]
fn main() {
    println!("cargo:rerun-if-env-changed=RCHAT_BUILD_COMMIT");
    println!("cargo:rerun-if-changed=build.rs");
    let commit = std::env::var("RCHAT_BUILD_COMMIT")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(revision)
        .filter(|value| {
            (7..=64).contains(&value.len()) && value.bytes().all(|c| c.is_ascii_hexdigit())
        })
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=RCHAT_BUILD_COMMIT={commit}");
}
