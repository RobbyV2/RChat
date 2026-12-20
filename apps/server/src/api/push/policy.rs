use crate::{
    api::{ApiError, Authed},
    db::Db,
    state::AppState,
};
use axum::{Json, extract::State, http::StatusCode};
use jiff::{
    Timestamp,
    tz::{TimeZone, TimeZoneDatabase},
};
use rchat_notify::Rule;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::collections::BTreeMap;
use utoipa::ToSchema;

fn version() -> u8 {
    1
}

/// The account can turn each kind of alert on or off independently.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PushKinds {
    /// Alert for new direct messages.
    pub dms: bool,
    /// Alert for mentions addressed to this account.
    pub mentions: bool,
    /// Alert for replies to this account.
    pub replies: bool,
    /// Alert for incoming calls.
    pub calls: bool,
    /// Alert for new friend requests.
    pub friend_requests: bool,
    /// Allow content-free reminders of new peer messages.
    pub p2p_wakes: bool,
}
impl Default for PushKinds {
    fn default() -> Self {
        Self {
            dms: true,
            mentions: true,
            replies: true,
            calls: true,
            friend_requests: true,
            p2p_wakes: true,
        }
    }
}

/// A daily interval during which this account receives no alerts. An interval may cross midnight.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QuietHours {
    /// Local minutes after midnight. The start is inclusive and the end exclusive.
    pub start: u16,
    /// Local minute after midnight at which alerts resume.
    pub end: u16,
    /// IANA time zone, including daylight-saving transitions.
    pub zone: String,
}
impl QuietHours {
    fn time_zone(&self) -> Option<TimeZone> {
        static ZONES: std::sync::LazyLock<TimeZoneDatabase> =
            std::sync::LazyLock::new(TimeZoneDatabase::bundled);
        ZONES
            .get(&self.zone)
            .ok()
            .filter(|zone| zone.iana_name() == Some(self.zone.as_str()))
    }

    fn valid(&self) -> bool {
        self.start < 1440
            && self.end < 1440
            && self.start != self.end
            && self.zone.len() <= 100
            && self.time_zone().is_some()
    }
    pub(super) fn active(&self, now: i64) -> bool {
        let Ok(time) = Timestamp::from_second(now) else {
            return true;
        };
        let Some(zone) = self.time_zone() else {
            return true;
        };
        let local = time.to_zoned(zone);
        let minute = local.hour() as u16 * 60 + local.minute() as u16;
        rchat_notify::quiet_minute(self.start, self.end, minute)
    }
}

/// Only hosted scopes belong in this account document. Peer identities, rooms, and device
/// choices stay on the person's devices.
#[derive(Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PushDocument {
    /// Document format version. Current clients use 1.
    #[serde(default = "version")]
    pub v: u8,
    /// Per-server overrides keyed by hosted server name.
    pub servers: BTreeMap<String, Rule>,
    /// Per-channel overrides keyed by decimal hosted channel ID.
    pub channels: BTreeMap<String, Rule>,
    /// Per-conversation overrides keyed by decimal direct message channel ID.
    pub dms: BTreeMap<String, Rule>,
    /// Explicit thread follows keyed by t followed by the hosted thread root ID.
    pub threads: BTreeMap<String, bool>,
    /// Account choices for each kind of alert.
    pub kinds: PushKinds,
    /// Optional quiet interval in the account owner's chosen time zone.
    pub quiet_hours: Option<QuietHours>,
}
fn id(value: &str) -> bool {
    value.len() <= 16
        && !value.starts_with('0')
        && value.bytes().all(|c| c.is_ascii_digit())
        && !value.is_empty()
}
impl PushDocument {
    fn empty() -> Self {
        Self {
            v: 1,
            ..Self::default()
        }
    }
    fn validate(&self) -> Result<(), ApiError> {
        let maps = [&self.servers, &self.channels, &self.dms];
        let valid = self.v == 1 && self.threads.len() <= 5000 && maps.iter().all(|map| map.len() <= 5000) &&
            self.servers.keys().all(|name| !name.is_empty() && name != "__proto__" && name.chars().count() <= 64) &&
            self.channels.keys().chain(self.dms.keys()).all(|s| id(s)) &&
            self.threads.keys().all(|key| key.strip_prefix('t').is_some_and(id)) &&
            maps.iter().flat_map(|m|m.values()).all(|r| !matches!(r.mute_until,Some(rchat_notify::MuteUntil::At(end)) if !end.is_finite() || end <= 0.0)) &&
            self.quiet_hours.as_ref().is_none_or(QuietHours::valid);
        if !valid || serde_json::to_vec(self).map_or(true, |bytes| bytes.len() > 256 * 1024) {
            return Err(ApiError::invalid("Invalid notification rules", "rules"));
        }
        Ok(())
    }

    pub(super) fn place(
        &self,
        scope: &str,
        server: Option<&str>,
        now: i64,
    ) -> rchat_notify::Resolved {
        let dm = scope.strip_prefix('d');
        let parent = server
            .and_then(|name| self.servers.get(name))
            .copied()
            .unwrap_or_default();
        let own = if let Some(id) = dm {
            self.dms.get(id)
        } else {
            scope.strip_prefix('c').and_then(|id| self.channels.get(id))
        };
        let place = if dm.is_some() {
            rchat_notify::Place::Direct
        } else {
            rchat_notify::Place::Server
        };
        place.resolve(
            own.copied().unwrap_or_default(),
            parent,
            now as f64 * 1000.0,
        )
    }
}

/// Saved hosted notification rules and their revision.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct RulesResponse {
    /// Monotonically increasing revision. Zero describes the initial defaults.
    pub revision: i64,
    /// Hosted rules for this account.
    pub rules: PushDocument,
}
/// A full replacement for the current hosted notification rules.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateRules {
    /// Send back the revision returned by GET. A concurrent update returns 409.
    pub revision: i64,
    /// Hosted rules for this account.
    pub rules: PushDocument,
}

pub(super) async fn rules(db: &Db, user: &str) -> Result<RulesResponse, ApiError> {
    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT revision, document FROM push_rules WHERE username=$1")
            .bind(user)
            .fetch_optional(db)
            .await?;
    match row {
        Some((revision, s)) => Ok(RulesResponse {
            revision,
            rules: serde_json::from_str(&s).map_err(|_| {
                ApiError::unavailable("Notification settings could not be read", None)
            })?,
        }),
        None => Ok(RulesResponse {
            revision: 0,
            rules: PushDocument::empty(),
        }),
    }
}
/// Read hosted notification rules
///
/// Returns this account's settings with the revision needed to save changes.
#[utoipa::path(get, path="/api/v1/me/push/rules", tag="Push", operation_id="push_rules", responses((status=200,description="Rules of this account",body=RulesResponse),(status=401,description="Sign in required",body=crate::api::ApiErrorBody)), security(("bearer"=[])))]
pub async fn get_rules(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(rules(&state.db, &user.username).await?),
    ))
}

/// Save hosted notification rules
///
/// Replaces the account's rules if its saved revision still matches the caller's revision.
#[utoipa::path(put, path="/api/v1/me/push/rules", tag="Push", operation_id="update_push_rules", request_body=UpdateRules, responses((status=200,description="Saved revision",body=RulesResponse),(status=400,description="Invalid rules",body=crate::api::ApiErrorBody),(status=401,description="Sign in required",body=crate::api::ApiErrorBody),(status=409,description="A newer revision is available",body=crate::api::ApiErrorBody)),security(("bearer"=[])))]
pub async fn put_rules(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<UpdateRules>,
) -> Result<Json<RulesResponse>, ApiError> {
    req.rules.validate()?;
    let document = serde_json::to_string(&req.rules).expect("validated rules");
    let written = if req.revision == 0 {
        sqlx::query("INSERT INTO push_rules(username,revision,document) VALUES($1,1,$2) ON CONFLICT(username) DO NOTHING").bind(&user.username).bind(document).execute(&state.db).await?
    } else {
        sqlx::query("UPDATE push_rules SET revision=revision+1, document=$1 WHERE username=$2 AND revision=$3").bind(document).bind(&user.username).bind(req.revision).execute(&state.db).await?
    };
    if written.rows_affected() == 0 {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "Notification settings changed. Reload and try again.",
        ));
    }
    Ok(Json(RulesResponse {
        revision: req.revision + 1,
        rules: req.rules,
    }))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub(super) enum DeliveryKind {
    Channel,
    Dm,
    Mention,
    Reply,
    Reaction,
    Friend,
    Call,
    P2pWake,
    Clear,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Urgency {
    VeryLow,
    Low,
    Normal,
    High,
}
impl Urgency {
    pub fn header(self) -> &'static str {
        match self {
            Self::VeryLow => "very-low",
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeliveryPolicy {
    pub ttl: i64,
    pub urgency: Urgency,
}
type Policies = BTreeMap<DeliveryKind, DeliveryPolicy>;

fn parse_policies(text: &str) -> Result<Policies, String> {
    if text.is_empty() {
        return Ok(Policies::new());
    }
    let bad = || {
        "Expected a JSON object of delivery kinds with ttl in seconds and urgency (very-low, low, normal, high)".to_owned()
    };
    let policies: Policies = serde_json::from_str(text).map_err(|_| bad())?;
    if policies.iter().any(|(kind, p)| {
        !(0..=if *kind == DeliveryKind::Call {
            300
        } else {
            604800
        })
            .contains(&p.ttl)
    }) {
        return Err(
            "Notification TTL must be between 0 and 604800 seconds, or 0 and 300 for calls".into(),
        );
    }
    Ok(policies)
}

pub(crate) fn control_text(key: &str, raw: &str) -> Result<String, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    match key {
        "push_delivery_policies" => serde_json::to_string(&parse_policies(text)?)
            .map_err(|_| "Invalid notification delivery policies".to_owned()),
        "push_vapid_subject" => {
            let url = url::Url::parse(text)
                .map_err(|_| "Enter a mailto or HTTPS contact URL".to_owned())?;
            if !matches!(url.scheme(), "https" | "mailto")
                || (url.scheme() == "mailto" && !url.path().contains('@'))
                || url.password().is_some()
                || !url.username().is_empty()
            {
                return Err("Enter a mailto or HTTPS contact URL".to_owned());
            }
            Ok(url.to_string())
        }
        _ => {
            let mut services = std::collections::BTreeSet::new();
            for item in text.split(',').map(str::trim) {
                let uri = if item.contains("://") {
                    item.to_string()
                } else {
                    format!("https://{item}")
                };
                let url = url::Url::parse(&uri).map_err(|_| {
                    "Enter a comma-separated list of HTTPS relay origins".to_owned()
                })?;
                if url.scheme() != "https"
                    || url.host().is_none()
                    || url.port().is_some()
                    || url.path() != "/"
                    || url.query().is_some()
                    || url.fragment().is_some()
                    || url.password().is_some()
                    || !url.username().is_empty()
                {
                    return Err("Enter a comma-separated list of HTTPS relay origins".to_owned());
                }
                services.insert(url.origin().ascii_serialization());
            }
            Ok(services.into_iter().collect::<Vec<_>>().join(","))
        }
    }
}

pub(super) struct Options {
    pub enabled: bool,
    pub peer_wakes: bool,
    pub mobile: bool,
    pub peer_per_minute: u32,
    pub previews: bool,
    pub services: Vec<String>,
    pub subject: Option<String>,
    pub bytes: usize,
    pub devices: i64,
    pub per_minute: u32,
    pub alert_ttl: i64,
    pub ring_ttl: i64,
    policies: Policies,
}

impl Options {
    pub async fn load(db: &Db) -> Result<Self, ApiError> {
        use rchat_settings::items as st;
        let rows = sqlx::query("SELECT key, value
         FROM settings
         WHERE key IN
         ('push','push_mobile','push_peer_wakes','push_per_peer_minute','push_allow_previews','push_services','push_vapid_subject','push_alert_ttl','push_delivery_policies','push_ring_ttl','push_payload_bytes','push_per_account_minute','push_devices_per_account')").fetch_all(db).await?;
        let mut values = BTreeMap::<String, String>::new();
        for r in rows {
            values.insert(r.try_get(0)?, r.try_get(1)?);
        }
        let get = |k: &str| values.get(k).map(String::as_str);
        let number = |k: &str| {
            crate::api::controls::number(k, get(k))
                .ok_or_else(|| ApiError::unavailable("Invalid site push setting", None))
        };
        Ok(Self {
            enabled: get("push").map_or(st::FEATURE_PUSH.default(), |x| x == "1" || x == "true"),
            mobile: get("push_mobile")
                .map_or(st::PUSH_MOBILE.default(), |s| s == "true" || s == "1"),
            peer_wakes: get("push_peer_wakes")
                .map_or(st::PUSH_PEER_WAKES.default(), |s| s == "1" || s == "true"),
            peer_per_minute: number("push_per_peer_minute")? as u32,
            previews: get("push_allow_previews").map_or(st::PUSH_ALLOW_PREVIEWS.default(), |x| {
                x == "1" || x == "true"
            }),
            services: get("push_services")
                .unwrap_or("")
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase)
                .collect(),
            subject: get("push_vapid_subject")
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            bytes: number("push_payload_bytes")? as usize,
            devices: number("push_devices_per_account")?,
            per_minute: number("push_per_account_minute")? as u32,
            alert_ttl: number("push_alert_ttl")?,
            ring_ttl: number("push_ring_ttl")?,
            policies: parse_policies(get("push_delivery_policies").unwrap_or(""))
                .map_err(|_| ApiError::unavailable("Invalid site delivery settings", None))?,
        })
    }

    pub fn delivery(&self, kind: DeliveryKind) -> DeliveryPolicy {
        self.policies
            .get(&kind)
            .copied()
            .unwrap_or_else(|| DeliveryPolicy {
                ttl: if kind == DeliveryKind::Call {
                    self.ring_ttl
                } else {
                    self.alert_ttl
                },
                urgency: if kind == DeliveryKind::Clear {
                    Urgency::Low
                } else {
                    Urgency::High
                },
            })
    }

    pub fn require(&self) -> Result<(), ApiError> {
        if self.enabled {
            Ok(())
        } else {
            Err(crate::api::access::switches::refusal(
                &rchat_settings::features::PUSH,
                rchat_settings::features::OffAt::Site,
            ))
        }
    }
}
