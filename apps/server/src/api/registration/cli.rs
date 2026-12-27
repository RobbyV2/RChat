//! Host-only management of registration codes.

use super::admin::{self, Issuer, RegistrationTerms};
use crate::config::AppConfig;
use crate::db::cli::{Keys, with_db};

#[derive(Debug, clap::Subcommand)]
pub enum CodeCommand {
    /// Issue a generated code and show it once.
    Create {
        /// Private label for tracking sign-ups.
        #[arg(long)]
        label: Option<String>,
        /// Access profile key, name or numeric id. Omit for Default.
        #[arg(long)]
        profile: Option<String>,
        /// Also join this server by key. Repeat for multiple servers.
        #[arg(long = "server")]
        servers: Vec<String>,
        /// Maximum number of uses. Defaults to one.
        #[arg(long, conflicts_with_all=["unlimited","site_admin"])]
        uses: Option<i64>,
        /// Allow unlimited uses.
        #[arg(long, conflicts_with = "site_admin")]
        unlimited: bool,
        /// Expire after a duration such as 7d, 24h, 30m or a number of seconds.
        #[arg(long, value_parser = duration)]
        expires_in: Option<i64>,
        /// No expiration.
        #[arg(long, conflicts_with_all=["expires_in","site_admin"])]
        never: bool,
        /// Give the new account site administration. One use, 24 hours by default.
        #[arg(long)]
        site_admin: bool,
    },
    /// List code ids and terms as JSON. Use the next cursor to continue.
    List {
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Stop a code by id.
    Revoke { id: i64 },
}

fn duration(value: &str) -> Result<i64, &'static str> {
    let (amount, multiplier) = match value.as_bytes().last() {
        Some(b'd') => (&value[..value.len() - 1], 86_400),
        Some(b'h') => (&value[..value.len() - 1], 3600),
        Some(b'm') => (&value[..value.len() - 1], 60),
        Some(b's') => (&value[..value.len() - 1], 1),
        _ => (value, 1),
    };
    amount
        .parse::<i64>()
        .ok()
        .and_then(|n| n.checked_mul(multiplier))
        .filter(|n| (1..=315_360_000).contains(n))
        .ok_or("Use a duration from 1 second to 3650 days")
}

fn links(public_url: Option<&str>, code: &str) -> String {
    let Some(url) = public_url
        .and_then(|s| url::Url::parse(s).ok())
        .filter(|u| {
            u.has_host()
                && matches!(u.scheme(), "https" | "http")
                && u.username().is_empty()
                && u.password().is_none()
        })
    else {
        return String::new();
    };
    let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let code: String = url::form_urlencoded::byte_serialize(code.as_bytes()).collect();
    format!(
        "\n{}/signup/#code={code}\nrchat://{host}/signup#code={code}",
        url.origin().ascii_serialization()
    )
}

/// Host commands accept the same active profile names, keys and account-facing ids.
/// A numeric name can match a different id. Reject ambiguous selections.
pub(crate) async fn active_profile(
    conn: &mut sqlx::AnyConnection,
    name: Option<&str>,
) -> Result<Option<i64>, crate::api::ApiError> {
    let Some(name) = name else { return Ok(None) };
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM profiles WHERE config_key=$1
         OR (archived_at IS NULL AND (name_key=$2 OR id=$3)) LIMIT 2",
    )
    .bind(name)
    .bind(name.to_lowercase())
    .bind(name.parse::<i64>().ok())
    .fetch_all(&mut *conn)
    .await?;
    let [id] = ids.as_slice() else {
        return Err(crate::api::ApiError::invalid(
            "Choose one active access profile by key, name or id.",
            "profile_id",
        ));
    };
    crate::api::access_profiles::assignable(conn, Some(*id)).await
}

pub async fn run(config: &AppConfig, command: CodeCommand) -> anyhow::Result<String> {
    crate::api::auth::configure(&config.limits);
    with_db(config, Keys::Load, async |db| {
        let at = crate::db::now();
        match command {
            CodeCommand::List { cursor } => {
                let page = admin::list(db, cursor.as_deref(), at)
                    .await
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                Ok(serde_json::to_string(&page)?)
            }
            CodeCommand::Revoke { id } => {
                admin::revoke(db, Issuer::Console { admin: false }, id, at)
                    .await
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                Ok(format!("Revoked registration code #{id}."))
            }
            CodeCommand::Create {
                label,
                profile,
                servers,
                uses,
                unlimited,
                expires_in,
                never,
                site_admin,
            } => {
                let profile = active_profile(&mut *db.acquire().await?, profile.as_deref())
                    .await
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                let terms = RegistrationTerms {
                    code: None,
                    label: Some(label),
                    profile_id: Some(profile),
                    servers: Some(servers),
                    max_uses: if unlimited {
                        Some(None)
                    } else {
                        uses.map(Some)
                    },
                    expires_at: if never {
                        Some(None)
                    } else {
                        expires_in.map(|s| Some(at + s))
                    },
                };
                let made = admin::issue(
                    db,
                    config.limits.registration_codes_live_max,
                    Issuer::Console { admin: site_admin },
                    terms,
                    at,
                )
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))?;
                Ok(format!(
                    "Registration code #{} (shown once)\n{}{}",
                    made.registration.id,
                    made.code.expose(),
                    links(config.public_url.as_deref(), made.code.expose())
                ))
            }
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn retired_file_key_cannot_be_reused_as_an_unrelated_profile_name() {
        for (state, temp) in crate::api::test_util::each_db("registration_cli_shadow").await {
            sqlx::query(
                "INSERT INTO profiles(name,name_key,config_key,archived_at,created_at,updated_at)
                 VALUES('Original','original','staff',1,1,1),('Staff','staff',NULL,NULL,1,1)",
            )
            .execute(&state.db)
            .await
            .unwrap();
            let mut conn = state.db.acquire().await.unwrap();
            assert!(active_profile(&mut conn, Some("staff")).await.is_err());
            assert!(
                active_profile(&mut conn, Some("Staff"))
                    .await
                    .unwrap()
                    .is_some()
            );
            drop(conn);
            temp.done(state).await;
        }
    }

    #[test]
    fn expiration_and_invitation_links() {
        assert_eq!(duration("7d"), Ok(604_800));
        assert_eq!(duration("24h"), Ok(86_400));
        assert_eq!(duration("12"), Ok(12));
        for bad in ["0", "NaN", "1h3m", "9999999999999999999d", "-1"] {
            assert!(duration(bad).is_err());
        }
        assert_eq!(
            links(Some("https://example.org:9443/"), "code"),
            "\nhttps://example.org:9443/signup/#code=code\nrchat://example.org:9443/signup#code=code"
        );
        assert!(links(None, "code").is_empty());
        assert!(links(Some("https://admin:pass@site.test/"), "code").is_empty());
    }
}
