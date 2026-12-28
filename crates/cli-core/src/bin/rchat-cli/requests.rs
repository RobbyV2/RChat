//! The outer CLI parses only the operation name. Build a single operation's
//! flags on demand so general help never opens storage or contacts an instance.
use super::{
    Client, Error, Exit, LocalAccount, LocalBook, Result, directory, discover, input, interactive,
    restored,
};
use clap::{Args, Subcommand};
use rchat_cli_core::{
    account::personal_token,
    api::{self, Entry},
    command::{Consent, Request, Stop, Tier},
    output::{Fields, Format, Reveal, Sink, api_error},
};
use rchat_client::Method;
use std::{
    io::{self, Write},
    path::PathBuf,
};

#[derive(Args)]
pub(super) struct ApiArgs {
    /// Filter the operation list by documentation tag.
    #[arg(long)]
    tag: Option<String>,
    /// List reserved or unsupported operations and the reason for each.
    #[arg(long)]
    skipped: bool,
    #[arg(skip)]
    projection: Option<&'static str>,
    #[command(subcommand)]
    operation: Option<Operation>,
}

#[derive(Subcommand)]
enum Operation {
    #[command(external_subcommand)]
    Call(Vec<String>),
}

pub(super) fn failure(error: Error) -> Exit {
    let (exit, line) = api_error(&error);
    eprintln!("{line}");
    exit
}

impl ApiArgs {
    pub(super) fn project(server: String, field: &'static str) -> Self {
        Self {
            projection: Some(field),
            ..Self::view(vec!["get-server".into(), server])
        }
    }

    pub(super) fn view(words: Vec<String>) -> Self {
        Self {
            tag: None,
            projection: None,
            skipped: false,
            operation: Some(Operation::Call(words)),
        }
    }
}

pub(super) async fn connect(
    entry: &Entry,
    instance: Option<&str>,
    account: Option<&str>,
    data_dir: Option<PathBuf>,
    guest: bool,
) -> Result<Client> {
    connect_for(entry, instance, account, data_dir, guest, None).await
}

fn linked_instance<'a>(
    instance: Option<&'a str>,
    link: Option<&'a url::Url>,
) -> Result<Option<&'a str>> {
    let Some(link) = link else {
        return Ok(instance);
    };
    if instance.is_some_and(|site| super::Origin::parse(site).is_none_or(|site| !site.owns(link))) {
        eprintln!("The link belongs to a different instance. Check --instance.");
        return Err(Exit::Usage);
    }
    Ok(Some(&link[..url::Position::BeforePath]))
}

/// Resolve before unlocking a vault or contacting an instance. A link can
/// select a saved account but never the legacy, unindexed sign-in path.
pub(super) fn local_account(
    book: &LocalBook,
    instance: Option<&str>,
    account: Option<&str>,
    write: bool,
    link: Option<&url::Url>,
) -> Result<LocalAccount> {
    let site = linked_instance(instance, link)?;
    let local = book
        .resolve_with(site, account, write, |ids| {
            eprintln!("More than one account matches.");
            for (i, id) in ids.iter().enumerate() {
                eprintln!("  {}  {}", i + 1, super::name(id));
            }
            if !interactive() {
                return Err(Exit::Usage);
            }
            let answer =
                input("Choose an account number for this command, or press Enter to cancel.")?;
            if answer.is_empty() {
                return Err(Exit::Cancelled);
            }
            answer
                .parse::<usize>()
                .ok()
                .and_then(|i| i.checked_sub(1))
                .ok_or(Exit::Usage)
        })
        .inspect_err(|exit| {
            if *exit == Exit::Usage {
                eprintln!(
                    "Select a saved account with --account NAME@HOST. See rchat-cli account list."
                );
            }
        })?;
    if link.is_some() && local.id.is_none() {
        eprintln!(
            "This link is outside your saved accounts. Add the instance with rchat-cli account add HOST."
        );
        return Err(Exit::Usage);
    }
    if book.list().len() > 1
        && let Some(id) = &local.id
    {
        eprintln!("Using account {}.", super::name(id));
    }
    Ok(local)
}

pub(super) async fn connect_for(
    entry: &Entry,
    instance: Option<&str>,
    account: Option<&str>,
    data_dir: Option<PathBuf>,
    guest: bool,
    link: Option<&url::Url>,
) -> Result<Client> {
    let token = personal_token().inspect_err(|_| {
        eprintln!("Use one scoped personal token in RCHAT_TOKEN_FILE or RCHAT_TOKEN.")
    })?;
    if guest || token.is_some() || !interactive() || !entry.accepts_bearer() {
        linked_instance(instance, link)?;
        if link.is_some() && instance.is_none() {
            eprintln!(
                "For a guest or script, select the link's host explicitly with --instance HOST."
            );
            return Err(Exit::Usage);
        }
    }
    let site = || {
        instance.ok_or_else(|| {
            eprintln!("Select an instance with --instance HOST.");
            Exit::Usage
        })
    };
    let read = entry.op.method == Method::GET;
    if guest && (!entry.public() || !read || account.is_some() || token.is_some()) {
        eprintln!("Guest access is for public reads only. Use it without an account or token.");
        return Err(Exit::Refused);
    }
    if !entry.accepts_bearer() || guest {
        if account.is_some() || token.is_some() {
            eprintln!(
                "This operation cannot use an account or script token. Select only --instance HOST."
            );
            return Err(Exit::Usage);
        }
        return Client::builder(site()?).build().map_err(failure);
    }
    if let Some(token) = token {
        if account.is_some() || entry.op.path.starts_with("/admin/") {
            eprintln!(
                "A script token cannot be combined with a saved account or used for site administration."
            );
            return Err(Exit::Refused);
        }
        if !entry.accepts_personal_token() {
            eprintln!(
                "{}",
                entry
                    .session_requirement()
                    .unwrap_or("This operation requires a session or an application grant.")
            );
            return Err(Exit::Disabled);
        }
        let base = Client::builder(site()?).build().map_err(failure)?;
        discover(&base, None).await?;
        return Client::builder(base.origin())
            .token(token)
            .build()
            .map_err(failure);
    }
    if !interactive() {
        if entry.public() && read && account.is_none() {
            return Client::builder(site()?).build().map_err(failure);
        }
        eprintln!(
            "{}",
            entry.session_requirement().unwrap_or(
                "Interactive sign-in requires a terminal. Scripts use RCHAT_TOKEN_FILE."
            )
        );
        return Err(Exit::SignIn);
    }
    let book = LocalBook::open(&directory(data_dir)?)?;
    let local = local_account(&book, instance, account, !read, link)?;
    restored(&book, &local).await
}

pub(super) fn format(explicit: Option<Format>, data_dir: Option<&PathBuf>) -> Result<Format> {
    use clap::ValueEnum;
    use rchat_cli_core::account::config::Preferences;
    if let Some(format) = explicit {
        return Ok(format);
    }
    let Ok(root) = directory(data_dir.cloned()) else {
        return Ok(Format::Json);
    };
    let setting = Preferences::load(&root)?.get("output")?;
    Format::from_str(&setting, false).map_err(|_| Exit::Usage)
}

pub(super) async fn whoami(
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
    output: Option<Format>,
) -> Result<()> {
    let format = format(output, data_dir.as_ref())?;
    let me = api::entry(false, "me").ok_or(Exit::Error)?;
    let client = connect(
        &me,
        instance.as_deref(),
        account.as_deref(),
        data_dir,
        guest,
    )
    .await?;
    let user = client.account().await.map_err(failure)?;
    let info = serde_json::json!({"instance":client.origin(),"username":user.username,"display_name":user.display_name});
    Sink::new(false, None)?.write_format(
        Fields::default().render(info.to_string().as_bytes(), Reveal::Withhold)?,
        format,
    )
}

fn list(admin: bool, tag: Option<&str>, skipped: bool) -> Result<()> {
    let mut rows = api::entries(admin)
        .filter(|e| tag.is_none_or(|t| e.tag.eq_ignore_ascii_case(t)))
        .filter_map(|e| {
            let reason = e.skipped();
            (reason.is_some() == skipped).then_some((
                e.tag,
                e.name(),
                e.op.method.as_str(),
                reason.unwrap_or(e.summary),
            ))
        })
        .collect::<Vec<_>>();
    rows.sort_unstable();
    let mut out = io::stdout().lock();
    for (section, name, method, description) in rows {
        if let Err(e) = writeln!(out, "{section}\t{name}\t{method}\t{description}") {
            return if e.kind() == io::ErrorKind::BrokenPipe {
                Ok(())
            } else {
                Err(Exit::Error)
            };
        }
    }
    Ok(())
}

fn stopped(e: Stop) -> Exit {
    match &e {
        Stop::Once => {
            eprintln!("Choose --show-secret or --out FILE before creating a one-time value.")
        }
        Stop::Terminal => {
            eprintln!("Signing in to a full session requires an interactive terminal.")
        }
        Stop::Encrypted | Stop::UnknownEncryption => eprintln!(
            "The conversation may be encrypted. Send the message from an approved RChat device."
        ),
        Stop::TypeTarget { verb, shown } => {
            eprintln!("This cannot be undone. Confirm with --confirm-{verb}={shown}.")
        }
        Stop::Target => eprintln!("A unique confirmation target is required."),
        Stop::Declined | Stop::Confirm => eprintln!("Operation cancelled."),
        Stop::Failed(_) => eprintln!("The response cannot be displayed safely."),
    }
    e.exit()
}

// External subcommands parse their own trailing options. Conflicting
// selections on either side of the operation must never pick a new account.
fn merged<T: PartialEq>(name: &str, outer: Option<T>, inner: Option<T>) -> Result<Option<T>> {
    if outer
        .as_ref()
        .zip(inner.as_ref())
        .is_some_and(|(a, b)| a != b)
    {
        eprintln!("Provide one value for --{name}.");
        return Err(Exit::Usage);
    }
    Ok(inner.or(outer))
}

pub(super) async fn execute(
    admin: bool,
    args: ApiArgs,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
    output: Option<Format>,
) -> Result<()> {
    let Some(Operation::Call(words)) = args.operation else {
        return list(admin, args.tag.as_deref(), args.skipped);
    };
    if args.tag.is_some() || args.skipped {
        return Err(Exit::Usage);
    }
    let id = words.first().ok_or(Exit::Usage)?;
    let entry = api::entry(admin, id).ok_or_else(|| {
        eprintln!(
            "Unknown API operation. Run rchat-cli api or rchat-cli admin to list operations."
        );
        Exit::Usage
    })?;
    if let Some(reason) = entry.skipped() {
        eprintln!("{reason}.");
        return Err(Exit::Disabled);
    }
    let guard = entry.guard()?;
    let parsed = match entry.command()?.try_get_matches_from(words) {
        Ok(matches) => matches,
        Err(e) if !e.use_stderr() => {
            e.print().map_err(|_| Exit::Error)?;
            return Ok(());
        }
        Err(_) => {
            eprintln!(
                "Invalid arguments. Run rchat-cli {} {} --help.",
                if admin { "admin" } else { "api" },
                entry.name()
            );
            return Err(Exit::Usage);
        }
    };
    let local_output = parsed
        .get_one::<Format>("output")
        .copied()
        .or_else(|| parsed.get_flag("json").then_some(Format::Json));
    let guest = guest || parsed.get_flag("guest");
    let data_dir = merged(
        "data-dir",
        data_dir,
        parsed.get_one::<PathBuf>("data_dir").cloned(),
    )?;
    let account = merged(
        "account",
        account,
        parsed.get_one::<String>("account").cloned(),
    )?;
    let instance = merged(
        "instance",
        instance,
        parsed.get_one::<String>("instance").cloned(),
    )?;
    let instance = instance.as_deref();
    let format = format(merged("output", output, local_output)?, data_dir.as_ref())?;
    let history_root = directory(data_dir.clone()).ok();
    let terminal = interactive();
    let sink = Sink::new(
        parsed.get_flag("show-secret"),
        parsed.get_one::<String>("out").map(std::path::Path::new),
    ).inspect_err(|_| {
        eprintln!("Use --out with a new file in a writable directory, or reveal in an interactive terminal.");
    })?;
    // In particular, never consume piped input to make a full login session.
    if guard.shown_once() && sink.reveal() == Reveal::Withhold {
        return Err(stopped(Stop::Once));
    }
    if guard.creates_session() && !terminal {
        return Err(stopped(Stop::Terminal));
    }
    let mut invocation = entry.arguments(&parsed, io::stdin().lock())?;
    let guard = if entry.op.id == "admin_site_action" {
        let action = invocation
            .body
            .as_ref()
            .and_then(|body| body["action"].as_str())
            .ok_or(Exit::Usage)?;
        let (guard, target) =
            guard.site_action(action, invocation.target.as_deref().ok_or(Exit::Usage)?)?;
        invocation.target = Some(target);
        guard
    } else {
        guard
    };
    let mut connected = None;
    if guard.carries_content()
        || (matches!(guard.tier(), Tier::Irreversible(_)) && invocation.target.is_none())
    {
        let client = connect(
            &entry,
            instance,
            account.as_deref(),
            data_dir.clone(),
            guest,
        )
        .await?;
        if invocation.target.is_none() && matches!(guard.tier(), Tier::Irreversible(_)) {
            invocation.target = Some(client.account().await.map_err(failure)?.username.clone());
        }
        connected = Some(client);
    }
    let always_confirm = entry.op.method != Method::GET
        && matches!(guard.tier(), Tier::None)
        && match history_root.as_deref() {
            Some(root) => {
                rchat_cli_core::account::config::Preferences::load(root)?.get("confirm")?
                    == "always"
            }
            None => false,
        };
    let mut request = Request {
        always_confirm,
        terminal,
        reveal: sink.reveal(),
        target: invocation.target.as_deref(),
        ..Request::default()
    };
    let typed;
    request.consent = match if always_confirm {
        &Tier::Ordinary
    } else {
        guard.tier()
    } {
        Tier::Ordinary if parsed.get_flag("yes") => Consent::Yes,
        Tier::Ordinary if terminal => {
            typed = input(&format!("Run {}? [y/N]", entry.name()))?;
            Consent::Typed(&typed)
        }
        Tier::Irreversible(verb) if parsed.contains_id("confirm") => Consent::Flag {
            verb,
            value: parsed.get_one::<String>("confirm").ok_or(Exit::Usage)?,
        },
        Tier::Irreversible(_) if terminal => {
            let Some(target) = request.target else {
                return Err(stopped(Stop::Target));
            };
            typed = input(&format!(
                "This cannot be undone. Type {} to confirm.",
                super::name(target)
            ))?;
            Consent::Typed(&typed)
        }
        _ => Consent::Absent,
    };
    if guard.carries_content() {
        let client = connected.as_ref().ok_or(Exit::Error)?;
        request.place = super::messages::raw_encryption(client, entry.op.id, &invocation).await?;
    }
    let permitted = guard.authorize(&request).map_err(stopped)?;
    let client = match connected {
        Some(client) => client,
        None => connect(&entry, instance, account.as_deref(), data_dir, guest).await?,
    };
    let started = std::time::Instant::now();
    let response = entry.send(&client, invocation).await;
    let elapsed = started.elapsed();
    // The bundled catalog is the sole source of the path. Never expand
    // private webhook tokens, headers, query strings or request bodies.
    if parsed.get_flag("verbose") {
        let outcome = match &response {
            Ok(_) => "ok".to_owned(),
            Err(Error::Api(refusal)) => format!("HTTP {}", refusal.api.status),
            Err(_) => "failed".to_owned(),
        };
        eprintln!(
            "{} {}  {}  {} ms",
            entry.op.method,
            entry.op.path,
            outcome,
            elapsed.as_millis()
        );
    }
    let response = response.map_err(failure);
    if client.data_dir().is_some() {
        let exit = response.as_ref().err().copied().unwrap_or(Exit::Ok);
        let record = rchat_cli_core::account::history::Record::completed(entry.op, elapsed, exit);
        super::history::record(history_root.as_deref(), &client, record).await;
    }
    let bytes = response?;
    if entry.binary() {
        return sink.write_bytes(&bytes);
    }
    let bytes = if let Some(field) = args.projection {
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| Exit::Error)?;
        let rows = value[field].as_array().ok_or(Exit::Error)?;
        serde_json::to_vec(rows).map_err(|_| Exit::Error)?
    } else {
        bytes
    };
    sink.write_format(permitted.render(bytes).map_err(stopped)?, format)
}
