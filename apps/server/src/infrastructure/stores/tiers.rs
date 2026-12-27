//! Filecoin policy belongs to site IPFS rows. A schedule is never evidence of
//! a copy, a proof or permission to give up the original pin. Session-bound
//! IPFS and device copies expire with their grants and cannot enter a tier.

use rchat_placement::{Class, Site, Store};
use rchat_settings::items as st;
use serde::Serialize;
use sqlx::AnyConnection;
use utoipa::ToSchema;

use crate::api::{ApiError, controls::Control};
use crate::db;

#[cfg(test)]
mod tests;
pub(crate) mod warm;

pub(crate) const KEYS: &[&str] = &[
    st::FILECOIN.key(),
    st::FILECOIN_MIN_MIB.key(),
    st::FILECOIN_SPEND_CAP_MONTH.key(),
];

/// A snapshot of the operator's policy. No transfer is implied by a cutoff.
#[derive(Serialize, ToSchema)]
pub(super) struct FilecoinStatus {
    /// Whether site tier schedules are enabled.
    enabled: bool,
    /// Original file size in MiB required for a warm copy, inclusive.
    min_mib: u32,
    /// Maximum total monthly commitment in USDFC. Zero disallows new commitments.
    spend_cap_month: u32,
    /// Sum of active monthly rates in USDFC, null without a verified reading.
    committed_month: Option<String>,
    /// Whether even the site's maximum upload is too small for a warm copy.
    minimum_exceeds_upload_limit: bool,
    /// An operator configured a local calibration provider for temporary checks.
    local_staging: bool,
    /// Warm service state. Saving a policy cannot connect a wallet.
    warm: FilecoinAvailability,
    /// Sealed Onchain Cloud storage has no deployed service.
    cold: FilecoinAvailability,
    /// Unread cutoffs for explicitly scheduled classes, empty when disabled.
    schedules: Vec<FilecoinSchedule>,
}

/// No service can become available from a configured cap, a pin or a timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum FilecoinAvailability {
    Off,
    WalletRequired,
    Unavailable,
}

/// Cutoffs are for durable IPFS files only. They are separate from the
/// editable placement document, which must round-trip without a clock value.
#[derive(Serialize, ToSchema)]
struct FilecoinSchedule {
    /// File class from the site table.
    #[schema(value_type = String)]
    class: Class,
    /// Inclusive latest read time for warm storage, in Unix seconds.
    warm_read_by: i64,
    /// Inclusive latest read time under a saved cold policy, in Unix seconds.
    cold_read_by: Option<i64>,
    /// Active, unexpired session pins of this class excluded from tiering.
    excluded_temporary_pins: i64,
}

fn schedules(site: &Site, now: i64) -> Vec<FilecoinSchedule> {
    let cutoff = |days: u16| now.saturating_sub(i64::from(days) * 86_400);
    site.rows
        .iter()
        .filter(|(_, row)| row.allowed.contains(&Store::Ipfs))
        .filter_map(|(class, row)| {
            let tiers = row.tiers?;
            Some(FilecoinSchedule {
                class: *class,
                warm_read_by: cutoff(tiers.warm_after_days),
                cold_read_by: tiers.cold_after_days.map(cutoff),
                excluded_temporary_pins: 0,
            })
        })
        .collect()
}

// Only the two hosted media classes have session pins. Read their aggregate
// count once, never their receipts, identifiers or contents. A temporary pin
// remains ineligible even at size and unread thresholds of zero.
async fn count_excluded_pins(
    conn: &mut AnyConnection,
    schedules: &mut [FilecoinSchedule],
    now: i64,
) -> Result<(), ApiError> {
    if !schedules
        .iter()
        .any(|s| matches!(s.class, Class::Attachment | Class::VoiceMessage))
    {
        return Ok(());
    }
    let counts = sqlx::query_as::<_, (String, i64)>(
        "SELECT COALESCE(m.class, 'attachment'), COUNT(*)
         FROM media_ipfs_pins p LEFT JOIN media_placement m ON m.media_id = p.media_id
         WHERE p.active = 1 AND p.expires_at > $1
         GROUP BY COALESCE(m.class, 'attachment')",
    )
    .bind(now)
    .fetch_all(conn)
    .await?;
    for (name, count) in counts {
        let class = match name.as_str() {
            "attachment" => Class::Attachment,
            "voice_message" => Class::VoiceMessage,
            _ => continue,
        };
        if let Some(schedule) = schedules.iter_mut().find(|s| s.class == class) {
            schedule.excluded_temporary_pins = count;
        }
    }
    Ok(())
}

struct Limits {
    enabled: bool,
    min_mib: u32,
    spend_cap_month: u32,
}

async fn limits(conn: &mut AnyConnection) -> Result<Limits, ApiError> {
    let values = db::instance::settings_among(conn, KEYS).await?;
    let read = |key: &'static str| {
        let control = Control::find(key).expect("registered Filecoin control");
        let value = values.get(key).map_or(control.default, String::as_str);
        control
            .parse(value)
            .map_err(|e| ApiError::unavailable_by(e, key))
    };
    let number = |key| {
        read(key)?
            .parse::<u32>()
            .map_err(|_| ApiError::unavailable_by("Invalid Filecoin limit", key))
    };
    Ok(Limits {
        enabled: read(st::FILECOIN.key())? == "1",
        min_mib: number(st::FILECOIN_MIN_MIB.key())?,
        spend_cap_month: number(st::FILECOIN_SPEND_CAP_MONTH.key())?,
    })
}

pub(super) async fn status(
    conn: &mut AnyConnection,
    provider: &warm::Provider,
    site: &Site,
    now: i64,
) -> Result<FilecoinStatus, ApiError> {
    let Limits {
        enabled,
        min_mib,
        spend_cap_month,
    } = limits(conn).await?;
    // This build has no wallet or provider. In particular, absence of a
    // rate reading cannot be treated as zero when considering a commitment.
    let (warm, cold, schedules) = if enabled {
        let mut schedules = schedules(site, now);
        count_excluded_pins(conn, &mut schedules, now).await?;
        (
            FilecoinAvailability::WalletRequired,
            FilecoinAvailability::Unavailable,
            schedules,
        )
    } else {
        (FilecoinAvailability::Off, FilecoinAvailability::Off, vec![])
    };
    Ok(FilecoinStatus {
        enabled,
        min_mib,
        spend_cap_month,
        committed_month: None,
        minimum_exceeds_upload_limit: u64::from(min_mib) * 1_048_576 > site.upload_max,
        local_staging: provider.configured_locally(),
        warm,
        cold,
        schedules,
    })
}
