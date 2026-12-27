use std::net::IpAddr;

use axum::extract::Request;
use axum::http::{HeaderMap, header};
use serde::Deserialize;
use sqlx::AnyConnection;

use crate::api::notices::{self, NewNotice, NoticeKind};
use crate::db::secret_key;
use crate::identity::random_id;

pub use rchat_wire::AddressPolicy;

pub(crate) async fn policy_for_write(conn: &mut AnyConnection) -> sqlx::Result<AddressPolicy> {
    let sql = match conn.backend_name() {
        "PostgreSQL" => "SELECT value FROM settings WHERE key = 'session_addresses' FOR SHARE",
        _ => "SELECT value FROM settings WHERE key = 'session_addresses'",
    };
    let value: Option<String> = sqlx::query_scalar(sql).fetch_optional(conn).await?;
    Ok(AddressPolicy::parse(value.as_deref().unwrap_or("off")))
}

// Personal addresses stay inside session storage and the signed-in account's response.
#[derive(Clone, Copy)]
pub(crate) struct SessionAddress {
    ip: IpAddr,
    network: bool,
}

impl SessionAddress {
    fn of(ip: IpAddr) -> Self {
        Self {
            ip: ip.to_canonical(),
            network: false,
        }
    }

    fn prefix(self) -> Self {
        let ip = match self.ip {
            IpAddr::V4(v4) => IpAddr::V4((u32::from(v4) & 0xffff_ff00).into()),
            IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & (u128::MAX << 80)).into()),
        };
        Self { ip, network: true }
    }

    fn kept(self, mode: AddressPolicy) -> Option<Self> {
        match mode {
            AddressPolicy::Full => Some(self),
            AddressPolicy::Truncated => Some(self.prefix()),
            AddressPolicy::Off => None,
        }
    }

    fn owner_text(self) -> String {
        match (self.network, self.ip) {
            (false, ip) => ip.to_string(),
            (true, IpAddr::V4(ip)) => format!("{ip}/24"),
            (true, IpAddr::V6(ip)) => format!("{ip}/48"),
        }
    }

    fn store(self, mode: AddressPolicy) -> (Option<String>, Option<String>) {
        match self.kept(mode) {
            Some(kept) => (
                (!kept.network).then(|| kept.ip.to_string()),
                Some(kept.prefix().owner_text()),
            ),
            None => (None, None),
        }
    }

    pub(crate) fn owner(
        mode: AddressPolicy,
        exact: Option<&str>,
        network: Option<&str>,
    ) -> Option<Self> {
        let raw = exact.and_then(|ip| ip.parse().ok()).map(Self::of);
        let prefix = network
            .and_then(|value| value.split_once('/'))
            .and_then(|(ip, size)| match (ip.parse::<IpAddr>().ok()?, size) {
                (ip @ IpAddr::V4(_), "24") | (ip @ IpAddr::V6(_), "48") => {
                    Some(Self::of(ip).prefix())
                }
                _ => None,
            });
        raw.or(prefix)?.kept(mode)
    }

    pub(crate) fn present(
        self,
        geo: Option<&maxminddb::Reader<Vec<u8>>>,
    ) -> (String, Option<String>) {
        let location = geo
            .and_then(|db| db.lookup(self.ip).ok())
            .and_then(|result| result.decode::<GeoPlace>().ok().flatten())
            .and_then(
                |place| match (place.city.names.en, place.country.names.en) {
                    (Some(city), Some(country)) if city != country => {
                        Some(format!("{city}, {country}"))
                    }
                    (city, country) => city.or(country),
                },
            );
        (self.owner_text(), location)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct GeoPlace {
    city: GeoName,
    country: GeoName,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct GeoName {
    names: GeoNames,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct GeoNames {
    en: Option<String>,
}

pub(crate) struct RequestClient {
    address: Option<SessionAddress>,
    label: Option<String>,
    foreground: bool,
}

tokio::task_local! { static REQUEST_CLIENT: RequestClient; }

impl RequestClient {
    pub(crate) fn from_request(ip: Option<IpAddr>, req: &Request) -> Self {
        let address = ip.map(SessionAddress::of);
        let label = req
            .uri()
            .path()
            .contains("/auth/")
            .then(|| client_label(req.headers()));
        Self {
            address,
            label,
            foreground: !req.headers().contains_key(crate::api::BACKGROUND),
        }
    }

    pub(crate) fn label() -> String {
        REQUEST_CLIENT
            .try_with(|c| c.label.clone())
            .ok()
            .flatten()
            .unwrap_or_else(|| "Unknown client".to_string())
    }

    fn address(mode: AddressPolicy) -> Option<SessionAddress> {
        REQUEST_CLIENT
            .try_with(|c| c.address?.kept(mode))
            .ok()
            .flatten()
    }
}

/// Only a due, foreground use with a real client address needs a write.
pub(crate) async fn record_use(
    state: &crate::state::AppState,
    bearer: &str,
    mode: &str,
    last: Option<i64>,
) -> sqlx::Result<()> {
    let t = state.clock.unix();
    if last.is_some_and(|at| at > t.saturating_sub(600)) {
        return Ok(());
    }
    let Some(address) = REQUEST_CLIENT
        .try_with(|c| {
            c.foreground
                .then_some(c.address)
                .flatten()?
                .kept(AddressPolicy::parse(mode))
        })
        .ok()
        .flatten()
    else {
        return Ok(());
    };
    let mut tx = crate::db::begin_write(&state.db).await?;
    let (exact, network) = address.store(policy_for_write(&mut tx).await?);
    if network.is_some() {
        sqlx::query("UPDATE tokens SET last_address=$1, last_network=$2, address_at=$3, last_used_at=CASE WHEN last_used_at < $3 THEN $3 ELSE last_used_at END WHERE token=$4 AND (address_at IS NULL OR address_at <= $5)")
            .bind(exact).bind(network).bind(t).bind(secret_key(bearer)).bind(t.saturating_sub(600)).execute(&mut *tx).await?;
    }
    tx.commit().await
}

pub(crate) async fn with_client<F: Future>(client: RequestClient, next: F) -> F::Output {
    REQUEST_CLIENT.scope(client, next).await
}

pub(crate) fn client_label(headers: &HeaderMap) -> String {
    let hint = headers.get("x-rchat-client").and_then(|s| s.to_str().ok());
    let explicit = match hint {
        Some("desktop-windows") => Some("Desktop app on Windows"),
        Some("desktop-macos") => Some("Desktop app on macOS"),
        Some("desktop-linux") => Some("Desktop app on Linux"),
        Some("android") => Some("Android app"),
        Some("ios") => Some("iOS app"),
        Some("cli") => Some("CLI"),
        Some("personal-token") => Some("Personal token"),
        _ => None,
    };
    if let Some(label) = explicit {
        return label.to_string();
    }
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|s| s.to_str().ok())
        .unwrap_or("");
    let browser = if ua.contains("Edg/") || ua.contains("EdgiOS/") || ua.contains("EdgA/") {
        "Edge"
    } else if ua.contains("Firefox/") || ua.contains("FxiOS/") {
        "Firefox"
    } else if ua.contains("OPR/") {
        "Opera"
    } else if ua.contains("Chrome/") || ua.contains("CriOS/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else if hint == Some("web") {
        "Browser"
    } else {
        return "Unknown client".to_string();
    };
    let os = if ua.contains("Android") {
        "Android"
    } else if ua.contains("iPhone") || ua.contains("iPad") || ua.contains("iPod") {
        "iOS"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Mac OS") || ua.contains("Macintosh") {
        "macOS"
    } else if ua.contains("CrOS") {
        "ChromeOS"
    } else if ua.contains("Linux") {
        "Linux"
    } else {
        return browser.to_string();
    };
    format!("{browser} on {os}")
}

pub(crate) async fn assign_handles(
    conn: &mut AnyConnection,
    username: Option<&str>,
) -> sqlx::Result<()> {
    let sql = match conn.backend_name() {
        "PostgreSQL" => {
            "UPDATE tokens SET session_id = replace(gen_random_uuid()::text, '-', '') WHERE session_id IS NULL AND (CAST($1 AS TEXT) IS NULL OR username = $1)"
        }
        _ => {
            "UPDATE tokens SET session_id = lower(hex(randomblob(16))) WHERE session_id IS NULL AND (CAST($1 AS TEXT) IS NULL OR username = $1)"
        }
    };
    sqlx::query(sql).bind(username).execute(conn).await?;
    Ok(())
}

/// A grant has no session record. Keep the same frequency and address policy,
/// and record its last use even when address retention is off.
pub(crate) async fn record_grant_use(
    state: &crate::state::AppState,
    id: i64,
    last: Option<i64>,
) -> sqlx::Result<()> {
    let now = state.clock.unix();
    let due = now.saturating_sub(600);
    if last.is_some_and(|at| at > due) {
        return Ok(());
    }
    let mut tx = crate::db::begin_write(&state.db).await?;
    let mode = policy_for_write(&mut tx).await?;
    let (exact, network) = RequestClient::address(mode)
        .map(|address| address.store(mode))
        .unwrap_or_default();
    let retired = crate::e2ee::application::retire_idle(&mut tx, id, now).await?;
    sqlx::query("UPDATE grants SET last_address=$1,last_network=$2,address_at=$3,last_used_at=$4 WHERE id=$5 AND (last_used_at IS NULL OR last_used_at<=$6)")
        .bind(exact).bind(&network).bind(network.as_ref().map(|_|now)).bind(now).bind(id).bind(due).execute(&mut *tx).await?;
    tx.commit().await?;
    if let Some((username, name)) = retired {
        notices::send(
            state,
            &NewNotice {
                username: &username,
                server: None,
                channel_id: None,
                kind: NoticeKind::Security,
                text: &format!(
                    "The application \"{name}\" no longer reads encrypted chats because it was not used for 90 days. Give access again if needed."
                ),
                jump: None,
            },
        )
        .await?;
        crate::api::grants::changed(state, &username);
    }
    Ok(())
}

pub(crate) async fn apply_address_policy(conn: &mut AnyConnection) -> sqlx::Result<()> {
    let (sessions, grants) = match policy_for_write(conn).await? {
        AddressPolicy::Full => return Ok(()),
        AddressPolicy::Truncated => (
            "UPDATE tokens SET first_address = NULL, last_address = NULL WHERE first_address IS NOT NULL OR last_address IS NOT NULL",
            "UPDATE grants SET last_address = NULL WHERE last_address IS NOT NULL",
        ),
        AddressPolicy::Off => (
            "UPDATE tokens SET first_address = NULL, first_network = NULL, last_address = NULL, last_network = NULL, address_at = NULL WHERE first_network IS NOT NULL OR last_network IS NOT NULL OR first_address IS NOT NULL OR last_address IS NOT NULL OR address_at IS NOT NULL",
            "UPDATE grants SET last_address = NULL, last_network = NULL, address_at = NULL WHERE last_address IS NOT NULL OR last_network IS NOT NULL OR address_at IS NOT NULL",
        ),
    };
    sqlx::query(sessions).execute(&mut *conn).await?;
    sqlx::query(grants).execute(conn).await?;
    Ok(())
}

pub(crate) enum SignIn<'a> {
    Password,
    BackupPhrase,
    /// The password or the backup phrase (`first`), then a second kind of proof.
    TwoFactor {
        first: rchat_identity::signin::Proof,
        second: rchat_identity::signin::Proof,
    },
    /// Approved by entering the new device's code in a signed-in client.
    Device {
        label: &'a str,
        amr: &'a str,
        provider: Option<&'a str>,
        sid: Option<&'a str>,
    },
    /// A grant of a move to another device, used up by its redemption.
    DeviceMove(&'a crate::api::access::moves::Redeemed),
    Sso {
        provider: &'a str,
        sid: Option<&'a str>,
        evidence: rchat_identity::signin::Sso,
        second: Option<rchat_identity::signin::Proof>,
    },
}

impl SignIn<'_> {
    /// What the sign-in proved, as the session's `amr`: RFC 8176 values, sorted and comma
    /// separated. An untrusted provider contributes no second-factor claims.
    fn amr(&self) -> String {
        use rchat_identity::signin::{Proof, amr_of};
        let two;
        let proofs: &[Proof] = match self {
            SignIn::TwoFactor { first, second } => {
                two = [*first, *second];
                &two
            }
            SignIn::Password => &[Proof::Pwd],
            SignIn::BackupPhrase => &[Proof::Phrase],
            SignIn::Device { amr, .. } => return (*amr).to_owned(),
            SignIn::DeviceMove(_) => &[Proof::Device],
            SignIn::Sso {
                evidence, second, ..
            } => {
                let proofs = if let Some(second) = second {
                    two = [Proof::Sso, *second];
                    &two[..]
                } else {
                    &[Proof::Sso]
                };
                return amr_of(proofs, Some(evidence)).join(",");
            }
        };
        amr_of(proofs, None).join(",")
    }
}

/// A public handle for a session about to be issued.
pub(crate) fn reserve_id() -> String {
    random_id()
}

pub(crate) async fn issue(
    conn: &mut AnyConnection,
    bearer: &str,
    username: &str,
    t: i64,
    method: SignIn<'_>,
) -> Result<(), crate::api::ApiError> {
    issue_with(conn, bearer, &random_id(), username, t, method).await
}

/// `issue` under the public handle `id`.
pub(crate) async fn issue_with(
    conn: &mut AnyConnection,
    bearer: &str,
    id: &str,
    username: &str,
    t: i64,
    method: SignIn<'_>,
) -> Result<(), crate::api::ApiError> {
    let amr = method.amr();
    // Record the trust decision at exchange time. Changing the provider's policy cannot
    // promote an older session, or make a locally verified code look provider-issued.
    let trusted = match &method {
        SignIn::Sso {
            evidence,
            second: None,
            ..
        } if rchat_identity::signin::sso_trusted(Some(evidence)) => {
            use rchat_identity::signin::{ACR_2_PROVIDER, Proof, acr_for};
            Some(
                if acr_for(&[Proof::Sso], Some(evidence)) == ACR_2_PROVIDER {
                    "provider"
                } else {
                    "amr"
                },
            )
        }
        _ => None,
    };
    let label = match &method {
        SignIn::Device { label, .. } => (*label).to_owned(),
        _ => RequestClient::label(),
    };
    let (method, provider, sid) = match method {
        SignIn::Password => ("password", None, None),
        SignIn::BackupPhrase => ("backup_phrase", None, None),
        SignIn::TwoFactor { first, second: _ } => match first {
            rchat_identity::signin::Proof::Phrase => ("backup_phrase", None, None),
            _ => ("password", None, None),
        },
        SignIn::Device { provider, sid, .. } => ("device", provider, sid),
        SignIn::DeviceMove(redeemed) => match redeemed.sso() {
            Some((provider, sid)) => ("device_move", Some(provider), sid),
            None => ("device_move", None, None),
        },
        SignIn::Sso { provider, sid, .. } => ("sso", Some(provider), sid),
    };
    crate::infrastructure::domains::check_signin(conn, username, method == "password").await?;
    let mode = policy_for_write(conn).await?;
    let address = RequestClient::address(mode);
    let (exact, network) = address.map(|ip| ip.store(mode)).unwrap_or_default();
    sqlx::query(
        "UPDATE tokens SET notice_id = $1, notice_client = $2, notice_at = $3 WHERE username = $4",
    )
    .bind(id)
    .bind(&label)
    .bind(t)
    .bind(username)
    .execute(&mut *conn)
    .await?;
    sqlx::query("INSERT INTO tokens(token, username, created_at, last_used_at, sso_provider, sso_sid, session_id, client_label, sign_in_method, first_address, first_network, last_address, last_network, address_at, amr, auth_time, sso_two_factor) VALUES($1,$2,$3,$3,$4,$5,$6,$7,$8,$9,$10,$9,$10,$11,$12,$3,$13)")
        .bind(secret_key(bearer)).bind(username).bind(t).bind(provider).bind(sid).bind(id).bind(label).bind(method)
        .bind(exact).bind(network).bind(address.map(|_| t)).bind(amr).bind(trusted).execute(&mut *conn).await?;
    crate::infrastructure::domains::record_session(conn, bearer).await?;
    Ok(())
}
