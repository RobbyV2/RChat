use crate::api::SettingsExt as _;
use crate::api::auth::{
    NewAccount, add_admin_account, hash_password, shaped_display_name, username_key,
};
use crate::api::policy::Policy;
use crate::api::temp_passwords::{self, Issued, Issuer};
use crate::api::{ApiError, ProfanityTarget, Settings, check_profanity, instance_audit};

use crate::config::AppConfig;
use crate::db::cli::{Keys, with_db};
use crate::db::{AvatarKind, Db, get_user, now};
use crate::limits::Limits;
use crate::state::AppState;
use crate::ws::WsEvent;

/// What `server user` does to accounts from the command line, against the instance's database.
#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand)]
pub enum UserCommand {
    /// List up to 50 usernames in order, one per line.
    List {
        /// Continue after the last username on the previous page.
        #[arg(long)]
        after: Option<String>,
    },
    /// Prevent sign-in and end all sessions.
    Suspend { name: String },
    /// Allow sign-in again.
    Unsuspend { name: String },
    /// Schedule deletion in 14 days. Signing in again cancels it.
    Delete { name: String },
    /// Manage account sessions.
    Sessions {
        #[command(subcommand)]
        action: SessionsCommand,
    },
    /// Clear the sign-in and recovery attempt limits for this account.
    Unlock { name: String },
    /// Create an account with a temporary password. The first account administers the site.
    Create {
        /// The username.
        name: String,
        /// The name shown for the account; the username when left out.
        #[arg(long)]
        display_name: Option<String>,
        /// Access profile key, name or numeric id. Omit for Default.
        #[arg(long)]
        profile: Option<String>,
    },
    /// Give an account a new temporary password and end its sessions.
    ResetPassword {
        /// The username.
        name: String,
    },
    /// Show the protections required for this account and any deadlines.
    Protections { name: String },
    /// Clear authenticator codes, recovery codes and remembered devices.
    ClearProtections {
        name: String,
        /// Also remove the backup phrase and its encrypted key backup header.
        #[arg(long)]
        all: bool,
        /// Leave existing sessions signed in.
        #[arg(long)]
        keep_sessions: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, clap::Subcommand)]
pub enum SessionsCommand {
    /// End every session of the account.
    Revoke { name: String },
}

mod accounts;
pub mod audit;

pub async fn signup(
    config: &AppConfig,
    mode: super::features::Registration,
) -> anyhow::Result<String> {
    with_db(config, Keys::Load, async |db| {
        super::admin::set_registration(db, &config.sso, mode)
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        Ok(format!("Sign-up is {}.", mode.as_str()))
    })
    .await
}

/// Runs `command` against the database of `config` and answers what to print. The schema is
/// brought up to date; the settings and what the server config recorded about them stay as
/// they are.
pub async fn run(config: &AppConfig, command: UserCommand) -> anyhow::Result<String> {
    crate::api::auth::configure(&config.limits);
    with_db(config, Keys::Load, async |db| {
        act(db, &config.limits, &config.sso, command)
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))
    })
    .await
}

async fn act(
    db: &Db,
    limits: &Limits,
    sso: &crate::sso::config::SsoConfig,
    command: UserCommand,
) -> Result<String, ApiError> {
    let settings = Settings::load(db).await;
    let hours = settings.temp_password_hours;
    use accounts::{Change, change};
    let minimum = limits.site_admins_min;
    match command {
        UserCommand::List { after } => accounts::list(db, after.as_deref()).await,
        UserCommand::Sessions {
            action: SessionsCommand::Revoke { name },
        } => change(db, sso, minimum, &name, Change::SignOut).await,
        UserCommand::Suspend { name } => change(db, sso, minimum, &name, Change::Suspend).await,
        UserCommand::Unsuspend { name } => change(db, sso, minimum, &name, Change::Unsuspend).await,
        UserCommand::Unlock { name } => change(db, sso, minimum, &name, Change::Unlock).await,
        UserCommand::Delete { name } => change(db, sso, minimum, &name, Change::Delete).await,
        UserCommand::Create {
            name,
            display_name,
            profile,
        } => {
            let Created {
                username,
                first,
                issued,
            } = create_with_profile(
                db,
                limits,
                &name,
                display_name.as_deref(),
                profile.as_deref(),
            )
            .await?;
            let role = match first {
                true => "\nIt is the first account, so it administers this site.",
                false => "",
            };
            Ok(format!(
                "Created the account {username}.{role}\n{}",
                printed(&issued, hours)
            ))
        }
        UserCommand::Protections { name } => {
            super::admin_users::protections::show_at_console(
                db,
                sso,
                &settings,
                &name.to_lowercase(),
                now(),
            )
            .await
        }
        UserCommand::ClearProtections {
            name,
            all,
            keep_sessions,
        } => {
            super::admin_users::protections::clear_at_console(
                db,
                &settings,
                &name.to_lowercase(),
                all,
                keep_sessions,
                now(),
            )
            .await
        }
        UserCommand::ResetPassword { name } => {
            let issued = reset_password(db, &name).await?;
            Ok(format!(
                "Reset the password of {}. Its sessions are signed out.\n{}",
                name.to_lowercase(),
                printed(&issued, hours)
            ))
        }
    }
}

/// An account the command line made.
#[derive(Clone, Debug)]
pub struct Created {
    pub username: String,
    /// Whether it is the first account of the instance, which administers the site.
    pub first: bool,
    pub issued: Issued,
}

/// Makes the account `name` with a temporary password, in every sign-up mode. The first account
/// of an instance administers the site, as with sign-up; every later one is an ordinary account.
/// It joins the default servers. A running server shows it to its members when they next load.
pub async fn create_user(
    db: &Db,
    limits: &Limits,
    name: &str,
    display_name: Option<&str>,
) -> Result<Created, ApiError> {
    create_with_profile(db, limits, name, display_name, None).await
}

async fn create_with_profile(
    db: &Db,
    limits: &Limits,
    name: &str,
    display_name: Option<&str>,
    profile: Option<&str>,
) -> Result<Created, ApiError> {
    let key = username_key(name)?;
    let display_name = match display_name.map(str::trim) {
        Some(shown) if !shown.is_empty() => shaped_display_name(db, shown).await?,
        Some(_) | None => name.to_string(),
    };
    check_profanity(db, ProfanityTarget::Usernames, name).await?;
    let temp_password = temp_passwords::generate();
    let password_hash = hash_password(&temp_password).await?;
    let defaults = Policy::load(db).await.default_servers.clone();
    let hours = Settings::load(db).await.temp_password_hours;
    let t = now();
    let expires_at = temp_passwords::expiry(hours, t);
    let mut tx = crate::db::begin_write(db).await?;
    super::two_factor::requirements::hold_site_admins(&mut tx).await?;
    super::access_profiles::lock_profiles(&mut tx).await?;
    let (_, exclusive) = super::site_admins::policy(&mut tx, limits.site_admins_min).await?;
    let profile_id = super::registration::cli::active_profile(&mut tx, profile).await?;
    add_admin_account(
        &mut tx,
        limits,
        &defaults,
        profile_id,
        NewAccount {
            username: &key,
            display_name: &display_name,
            password_hash: &password_hash,
            password_kind: "text",
            avatar_kind: AvatarKind::Identicon,
            avatar_color: None,
            first_is_admin: !exclusive,
        },
        t,
    )
    .await?;
    let mut detail = serde_json::json!({ "display_name": display_name, "servers": [] });
    if let Some(id) = profile_id {
        detail["profile_id"] = id.into();
    }
    temp_passwords::mark(&mut tx, &key, None, expires_at, t).await?;
    instance_audit::record_cli(&mut tx, "user.create", Some(&key), detail, t).await?;
    tx.commit().await?;
    let first = get_user(db, &key)
        .await?
        .is_some_and(|user| user.staff().is_some());
    Ok(Created {
        username: key,
        first,
        issued: Issued {
            temp_password: crate::secret::Handed::new(temp_password),
            expires_at,
        },
    })
}

/// Replaces the password of the account `name` with a new temporary one and ends its sessions,
/// for any account. A running server closes the account's open connections within about a
/// minute (`announce_resets`).
pub async fn reset_password(db: &Db, name: &str) -> Result<Issued, ApiError> {
    let hours = Settings::load(db).await.temp_password_hours;
    temp_passwords::reset(db, &name.to_lowercase(), Issuer::Cli, hours, now()).await
}

/// How far back `announce_resets` looks, in seconds.
const RESET_WINDOW: i64 = 300;
/// The most accounts one pass of `announce_resets` tells.
const RESET_BATCH: i64 = 500;

/// Tells the connections of accounts whose password or protections the console reset in the last
/// few minutes that their sessions ended (`TokensRevoked`), so a server that was running during
/// the reset closes their sockets. Returns how many accounts it told.
pub async fn announce_resets(state: &AppState) -> sqlx::Result<usize> {
    use sqlx::Row;
    // The bus prompts a token check. Sessions retained with --keep-sessions pass it.
    let rows = sqlx::query(
        "SELECT username FROM (
            SELECT username, issued_at FROM temp_passwords WHERE issued_by IS NULL AND issued_at >= $1
            UNION ALL SELECT target, at FROM instance_audit WHERE actor IS NULL
            AND action IN ('user.clear_protections', 'user.sign_out', 'user.suspend', 'user.request_deletion',
                           'site_admin.grant', 'site_admin.revoke')
            AND target IS NOT NULL AND at >= $1
        ) changes GROUP BY username ORDER BY MAX(issued_at) DESC, username LIMIT $2",
    )
    .bind(state.clock.unix() - RESET_WINDOW)
    .bind(RESET_BATCH)
    .fetch_all(&state.db)
    .await?;
    for row in &rows {
        state.hub.broadcast(WsEvent::TokensRevoked {
            username: row.try_get(0)?,
        });
    }
    Ok(rows.len())
}

/// What the command line prints for a new or reset temporary password.
pub fn printed(issued: &Issued, hours: i64) -> String {
    let Issued {
        temp_password,
        expires_at,
    } = issued;
    let lasts = match expires_at {
        Some(_) => format!(
            "It signs in for {hours} {}.",
            match hours {
                1 => "hour",
                _ => "hours",
            }
        ),
        None => "It does not expire.".to_string(),
    };
    let temp_password = temp_password.expose();
    format!(
        "Temporary password: {temp_password}\n{lasts} It is shown only now. The account chooses its own password after signing in."
    )
}

#[cfg(test)]
mod tests;
