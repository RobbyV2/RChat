//! Account-scoped packages with isolated JS and WebAssembly execution.
#[path = "plugin/archive.rs"]
mod archive;
#[path = "plugin/dependencies.rs"]
mod dependencies;
#[path = "plugin/js.rs"]
mod js;
#[path = "plugin/package.rs"]
mod package;
#[path = "plugin/permissions.rs"]
mod permissions;
#[path = "plugin/repository.rs"]
mod repository;
#[path = "plugin/runtime.rs"]
mod runtime;
#[path = "plugin/store.rs"]
mod store;
#[path = "plugin/wasm.rs"]
mod wasm;

use super::{Exit, LocalAccount, LocalBook, Result, input, interactive, name};
use package::Package;
use permissions::Grants;
use rchat_cli_core::clean::Source;
pub(super) use runtime::wasm_available;
use std::{
    env,
    io::{self, BufRead},
    path::PathBuf,
};
use store::{Installed, Store};
use zeroize::Zeroizing;

const LOCAL: &str = "Inspection and verification never run code. Install dependencies on the same account first. Enable and run use a metered interpreter for the rchat-1 WebAssembly module or, if absent, the JavaScript worker. No file, network or account access. Each run reads one echoed line in a terminal.";

#[derive(clap::Args)]
#[command(after_help = LOCAL)]
pub(super) struct Args {
    #[command(subcommand)]
    action: Action,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Check package contents and show metadata, including unsigned packages.
    Inspect { file: PathBuf },
    /// Verify file hashes, compatibility and an Ed25519 manifest signature.
    Verify {
        file: PathBuf,
        /// Require this exact public key in unpadded base64url.
        #[arg(long)]
        signer: Option<String>,
    },
    /// Review a file or install a repository ID with --repo, --repo-key and --signer.
    Install(repository::Input),
    /// Review a newer file or repository release with the installed signing key.
    Update(repository::Input),
    /// List installed packages, or discover signed releases with --repo and --repo-key.
    List(repository::Options),
    /// Review and activate this package’s isolated worker.
    Enable { id: String },
    /// Block further execution without removing the package or its grants.
    Disable { id: String },
    /// Send one line of text to an enabled plugin.
    Run { id: String },
    /// Show requested and granted permissions.
    Grants { id: String },
    /// Review a declared permission for this package.
    Grant { id: String, permission: String },
    /// Withdraw a permission and any access that depends on it.
    Revoke { id: String, permission: String },
    /// Delete a package and all its grants for the selected account.
    Remove { id: String },
}

fn problem(code: Exit, message: &str) -> Exit {
    eprintln!("{message}");
    code
}

fn confirm(target: &str) -> Result<()> {
    if !interactive()
        || input(&format!(
            "Type {target} to confirm, or press Enter to cancel."
        ))? != target
    {
        return Err(Exit::Cancelled);
    }
    Ok(())
}

fn summary(package: &Package) -> String {
    let manifest = &package.manifest;
    let signature = match &package.signer {
        Some(key) => format!("Valid Ed25519 manifest signature. Public key {key}"),
        None => "Unsigned package. The author's identity cannot be verified.".into(),
    };
    format!(
        "{}  {}  {}\nPackage SHA-256  {}\n{signature}",
        manifest.id,
        manifest.version,
        name(&manifest.name),
        package.hash
    )
}

fn show(package: &Package, grants: Option<&Grants>) {
    let manifest = &package.manifest;
    println!("{}", summary(package));
    println!(
        "License  {}  Minimum RChat  {}  API  {}",
        name(&manifest.license),
        manifest.min_app,
        manifest.api
    );
    println!("{} files matched the SHA-256 list.", manifest.files.len());
    if let Some((dispatch, _)) = &package.wasm {
        println!("Validated WebAssembly  rchat-1  {dispatch:?}");
    } else {
        println!(
            "JavaScript worker. Startup and messages run in an isolated, metered interpreter."
        );
    }
    if !manifest.hooks.use_.is_empty() {
        println!("This plugin uses hooks unavailable in the CLI.");
    }
    for (id, range) in &manifest.depends {
        println!("Dependency  {id}  {}", name(range));
    }
    for (group, list) in [
        ("Required", &manifest.permissions.required),
        ("Optional", &manifest.permissions.optional),
    ] {
        for permission in list {
            let state = match grants {
                Some(active) if active.contains(permission) => "  granted",
                Some(_) => "  denied",
                None => "",
            };
            println!("{group}  {}{state}", name(permission));
        }
    }
    if manifest.permissions.required.is_empty() && manifest.permissions.optional.is_empty() {
        println!("No permissions requested.");
    }
}

fn install(store: &Store<'_>, package: Package, update: bool) -> Result<()> {
    package.supported()?;
    let manifest = &package.manifest;
    let id = &manifest.id;
    let mut grants: Grants = manifest.permissions.required.iter().cloned().collect();
    match store.get(id) {
        Ok(old) if update => {
            package.check_update(&old.package)?;
            eprintln!(
                "Replacing {id} {}. Review all permissions again.",
                old.package.manifest.version
            );
            grants.extend(
                manifest
                    .permissions
                    .optional
                    .iter()
                    .filter(|p| old.grants.contains(*p))
                    .cloned(),
            );
            for dropped in old.grants.difference(&grants) {
                eprintln!("Dropping {dropped}.");
            }
        }
        Ok(_) => {
            return Err(problem(
                Exit::Conflict,
                "Already installed. Use plugin update to review a replacement.",
            ));
        }
        Err(Exit::Missing) if !update => {}
        Err(error) => return Err(error),
    }
    permissions::check(&manifest.permissions, &grants)?;
    if update {
        store.check_dependents(id, Some(&manifest.version))?;
    }
    let item = Installed {
        package,
        grants,
        enabled: None,
    };
    let plan = store.resolve(&item, false)?;
    let id = &item.package.manifest.id;
    eprintln!("{}", summary(&item.package));
    eprintln!(
        "Only proceed if you trust this package. The CLI will store these grants without running the plugin."
    );
    for p in &item.package.manifest.permissions.optional {
        if !item.grants.contains(p) {
            eprintln!("Optional access withheld  {p}");
        }
    }
    permissions::review(&item.grants, &item.grants, &plan)?;
    let action = if update { "update" } else { "install" };
    let unsigned = if item.package.signer.is_some() {
        ""
    } else {
        "unsigned "
    };
    confirm(&format!("{action} {unsigned}{id}"))?;
    store.save(&item, !update)?;
    eprintln!("Package saved. It is disabled.");
    Ok(())
}

fn change(store: &Store<'_>, id: &str, permission: &str, grant: bool) -> Result<()> {
    let mut installed = store.get(id)?;
    let package = &installed.package;
    package.supported()?;
    let next = permissions::change(
        &package.manifest.permissions,
        &installed.grants,
        permission,
        grant,
    )?;
    eprintln!("{}", summary(package));
    if grant {
        let plan = store.resolve(&installed, false)?;
        eprintln!("Review the complete set of permissions after adding {permission}.");
        permissions::review(&next, &Grants::from([permission.to_owned()]), &plan)?;
        confirm(&format!("grant {id}"))?;
    } else {
        for removed in installed.grants.difference(&next) {
            eprintln!("Withdrawing {removed}.");
        }
        confirm(&format!("revoke {id}"))?;
    }
    installed.grants = next;
    installed.enabled = None;
    store.save(&installed, false)?;
    eprintln!("Grants saved. The plugin is disabled.");
    Ok(())
}

fn enable(store: &Store<'_>, id: &str) -> Result<()> {
    let mut item = store.get(id)?;
    let plan = store.resolve(&item, true)?;
    eprintln!("{}", summary(&item.package));
    permissions::review(&item.grants, &Grants::new(), &plan)?;
    eprintln!(
        "This will activate the listed isolated plugins. They have no file, network or account access."
    );
    confirm(&format!("enable {id}"))?;
    runtime::execute(store, &item, &plan, None)?;
    item.enabled = Some(plan.pin);
    store.save(&item, false)?;
    eprintln!("Plugin enabled. Use plugin run {id} to send it one line of text.");
    Ok(())
}

fn disable(store: &Store<'_>, id: &str) -> Result<()> {
    let mut item = store.get(id)?;
    item.enabled = None;
    store.save(&item, false)?;
    eprintln!("Plugin disabled.");
    Ok(())
}

fn message(reader: impl BufRead) -> Result<Zeroizing<String>> {
    let mut line = Zeroizing::new(String::new());
    reader
        .take(runtime::MESSAGE as u64 + 2)
        .read_line(&mut line)
        .map_err(|_| Exit::Cancelled)?;
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    if line.len() > runtime::MESSAGE {
        return Err(problem(Exit::Limit, "Plugin input exceeds 128 KiB."));
    }
    if line.is_empty() {
        return Err(Exit::Cancelled);
    }
    Ok(line)
}

fn dispatch(store: &Store<'_>, id: &str) -> Result<()> {
    let item = store.get(id)?;
    let plan = store.resolve(&item, true)?;
    plan.check(&item, true)?;
    let source = Source::Plugin(&item.package.manifest.name);
    eprintln!("Sending one line to {id}. Input is visible. Never enter credentials.");
    for line in source.prompt("Enter text or press Enter to cancel.") {
        eprintln!("{line}");
    }
    let input = message(io::stdin().lock())?;
    if let Some(reply) = runtime::execute(store, &item, &plan, Some(&input))? {
        println!("{}", source.feedback(&reply));
    }
    Ok(())
}

pub(super) fn purge(local: &LocalAccount) -> super::Result<()> {
    store::forget(local)
        .inspect_err(|_| eprintln!("Could not remove this account's local plugins."))
}

pub(super) async fn run(
    args: Args,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
) -> super::Result<()> {
    let action = match args.action {
        Action::Inspect { file } => {
            show(&store::file(&file)?, None);
            return Ok(());
        }
        Action::Verify { file, signer } => {
            let package = store::file(&file)?;
            package.verify(signer.as_deref())?;
            show(&package, None);
            return Ok(());
        }
        action => action,
    };
    if guest || env::var_os("RCHAT_TOKEN").is_some() || env::var_os("RCHAT_TOKEN_FILE").is_some() {
        return Err(problem(
            Exit::Refused,
            "Use a saved account to manage local plugins.",
        ));
    }
    if !interactive() {
        return Err(problem(
            Exit::Cancelled,
            "Open a terminal to manage a saved account's plugins.",
        ));
    }
    let book = LocalBook::open(&super::directory(data_dir)?)?;
    let local = book
        .resolve(instance.as_deref(), account.as_deref(), true)
        .inspect_err(|_| eprintln!("Select a saved account with --account."))?;
    let id = local
        .id
        .as_deref()
        .ok_or_else(|| problem(Exit::SignIn, "Sign in before managing plugins."))?;
    let vault = super::unlock(&book, &local)?;
    let store = Store {
        local: &local,
        vault: vault.as_ref(),
    };
    eprintln!("Account {}.", name(id));
    let result = match action {
        Action::Install(source) => install(&store, source.load(&store, false).await?, false),
        Action::Update(source) => install(&store, source.load(&store, true).await?, true),
        Action::Enable { id } => enable(&store, &id),
        Action::Disable { id } => disable(&store, &id),
        Action::Run { id } => dispatch(&store, &id),
        Action::List(options) => options.list(&store).await.map(|lines| {
            for line in lines {
                println!("{line}");
            }
        }),
        Action::Grants { id } => store
            .get(&id)
            .map(|item| show(&item.package, Some(&item.grants))),
        Action::Grant { id, permission } => change(&store, &id, &permission, true),
        Action::Revoke { id, permission } => change(&store, &id, &permission, false),
        Action::Remove { id } => store.get(&id).and_then(|item| {
            store.check_dependents(&id, None)?;
            eprintln!(
                "Remove this package and all its grants?\n{}",
                summary(&item.package)
            );
            confirm(&format!("remove {id}"))?;
            store.remove(&id)?;
            eprintln!("Plugin removed.");
            Ok(())
        }),
        Action::Inspect { .. } | Action::Verify { .. } => unreachable!(),
    };
    result.inspect_err(|exit| match exit {
        Exit::Missing => eprintln!("No such installed plugin for this account."),
        Exit::Error => eprintln!("Could not read or write the local plugin store."),
        Exit::Cancelled => eprintln!("Cancelled."),
        _ => {}
    })
}

#[cfg(test)]
#[path = "plugin/tests.rs"]
mod tests;
