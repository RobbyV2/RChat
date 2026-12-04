//! KeyPackages: the upload checks, the stock and the low warning.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::codec::{Kind, hex};
use rchat_e2ee::ds::check_key_package;
use rchat_e2ee::profile::KEYPACKAGE_DAYS_MAX;
use sqlx::AnyConnection;

use crate::api::ApiError;
use crate::db::Db;
use crate::limits::Limits;
use crate::state::AppState;
use crate::ws::WsEvent;

const DAY: i64 = 86_400;
const BAD: &str = "That KeyPackage isn't valid for this device";

/// A KeyPackage that passed the upload checks.
pub struct Checked {
    r#ref: String,
    data: Vec<u8>,
    last_resort: bool,
    expires_at: i64,
}

/// Who a KeyPackage must name.
pub struct Owner<'a> {
    pub kind: Kind,
    pub username: &'a str,
    pub device_id: &'a str,
    /// The device's signature key, with its suite id.
    pub signature_pub: &'a [u8],
}

/// Checks the KeyPackage `b64` (base64url of its TLS bytes, without padding) for `owner` at
/// `now`: the suite, lifetime and range, the leaf signature, the credential naming `owner`,
/// its leaf key, the binding capability, and whether it is the last-resort kind asked for. Its
/// lifetime must have started by a day after `now` (a device clock ahead) and end within 83
/// days and an hour.
pub fn check(
    b64: &str,
    owner: &Owner<'_>,
    last_resort: bool,
    now: i64,
    field: &str,
) -> Result<Checked, ApiError> {
    let bad = || ApiError::invalid(BAD, field);
    let data = URL_SAFE_NO_PAD.decode(b64).map_err(|_| bad())?;
    let info = check_key_package(&data).map_err(|_| bad())?;
    let latest = now + i64::from(KEYPACKAGE_DAYS_MAX) * DAY + 3_600;
    let named = info.identity.kind == owner.kind
        && info.identity.username == owner.username
        && info.identity.device_id == owner.device_id
        && info.signature_pub == owner.signature_pub;
    let Ok(not_after) = i64::try_from(info.not_after) else {
        return Err(bad());
    };
    let Ok(not_before) = i64::try_from(info.not_before) else {
        return Err(bad());
    };
    match named
        && info.last_resort == last_resort
        && not_after > now
        && not_after <= latest
        && not_before <= now + DAY
    {
        true => Ok(Checked {
            r#ref: hex(&info.r#ref),
            data,
            last_resort,
            expires_at: not_after,
        }),
        false => Err(bad()),
    }
}

/// Stores `packages` for `device`. A last-resort one replaces the device's last-resort one.
pub async fn store(
    conn: &mut AnyConnection,
    device: &str,
    packages: Vec<Checked>,
    now: i64,
) -> sqlx::Result<()> {
    for Checked {
        r#ref,
        data,
        last_resort,
        expires_at,
    } in packages
    {
        if last_resort {
            sqlx::query("DELETE FROM e2ee_keypackages WHERE device_id = $1 AND last_resort = 1")
                .bind(device)
                .execute(&mut *conn)
                .await?;
        }
        sqlx::query("INSERT INTO e2ee_keypackages(ref, device_id, data, last_resort, expires_at, created_at) VALUES($1, $2, $3, $4, $5, $6) ON CONFLICT(ref) DO NOTHING")
            .bind(r#ref)
            .bind(device)
            .bind(data)
            .bind(i64::from(last_resort))
            .bind(expires_at)
            .bind(now)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// The single-use KeyPackages `device` holds that have not expired at `now`.
pub async fn stocked(conn: &mut AnyConnection, device: &str, now: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM e2ee_keypackages WHERE device_id = $1 AND last_resort = 0 AND expires_at > $2",
    )
    .bind(device)
    .bind(now)
    .fetch_one(&mut *conn)
    .await
}

/// The earliest expiry a KeyPackage may have for the delivery service to use it at `now`: it
/// must outlast the kept log by a week.
pub fn usable_after(limits: &Limits, now: i64) -> i64 {
    now + (i64::from(limits.e2ee_key_retention_days) + 7) * DAY
}

/// The single-use KeyPackages of `device` the delivery service may still use at `now`.
pub async fn usable(db: &Db, limits: &Limits, device: &str, now: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM e2ee_keypackages WHERE device_id = $1 AND last_resort = 0 AND expires_at > $2",
    )
    .bind(device)
    .bind(usable_after(limits, now))
    .fetch_one(db)
    .await
}

/// Tells `username`'s apps to top up `device` when fewer than half its stock is usable.
pub async fn warn_low(
    state: &AppState,
    username: &str,
    device: &str,
    now: i64,
) -> Result<(), ApiError> {
    let count = usable(&state.db, &state.limits, device, now).await?;
    if count < i64::from(state.limits.e2ee_keypackages_per_device) / 2 {
        state.hub.broadcast(WsEvent::E2eeKeypackagesLow {
            device_id: device.to_string(),
            count,
            username: username.to_string(),
        });
    }
    Ok(())
}
