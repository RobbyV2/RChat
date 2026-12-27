use axum::body::Bytes;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_crypto::kem::DecapsulationKey;
use rchat_netcard::wire::{
    AddressCardBody, Endorsement, Jwk, Route,
    route::{Kind, Surface},
};
use rchat_netcard::{raw_cid, sign};
use sqlx::{AnyConnection, Row};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

use super::{CardInfo, not_found, verify};
use crate::api::{
    ApiError, admin_users::protections::check_admin, controls::Control, instance_audit,
    reauth::Session, two_factor::requirements::hold_site_admins,
};
use crate::crypt::secrets::{self, OnUse};
use crate::db::{self, Db};
use crate::infrastructure::domains;
use crate::state::AppState;

const DAY: i64 = 86400;

#[derive(Clone)]
pub(super) struct Published {
    pub(super) info: CardInfo,
    pub(super) bytes: Bytes,
}

#[derive(PartialEq)]
struct Inputs {
    id: String,
    primary: String,
    routes: Vec<Route>,
    kids: Vec<String>,
    client_cid: String,
    mirror_expiry: Option<i64>,
}

/// A hit still checks the writer's latest sequence and CID. In particular,
/// renewal on another copy supersedes our cached signature immediately.
#[derive(Default)]
pub(super) struct Cache {
    last: [Mutex<Option<(Inputs, Published)>>; 2],
}

fn route(address: String, fed: bool) -> Route {
    let mut serves = vec![Surface::Client as i32, Surface::Media as i32];
    if fed {
        serves.push(Surface::Fed as i32);
    }
    Route {
        kind: Kind::Https as i32,
        address,
        serves,
        weight: 50,
    }
}

impl Inputs {
    async fn load(
        state: &AppState,
        anchor: bool,
        conn: &mut AnyConnection,
    ) -> Result<Self, ApiError> {
        let instance = &state.instance;
        let primary = state
            .cards
            .primary(instance.public_url.as_ref())
            .ok_or_else(not_found)?;
        let kids = instance.keys.call_kids();
        if kids.len() > 8 {
            return Err(ApiError::unavailable(
                "Too many signing keys for the address card",
                None,
            ));
        }
        let hosts = domains::listed(conn, instance).await?;
        let key = rchat_settings::items::FEATURE_FED.key();
        let control = Control::find(key).expect("registered federation control");
        let setting = db::instance::setting(&mut *conn, key).await?;
        let fed = control
            .parse(setting.as_deref().unwrap_or(control.default))
            .map_err(|e| ApiError::unavailable_by(e, key))?
            == "1"
            && crate::fed::api::discovery(instance).is_some();
        let mut routes = vec![route(primary.clone(), fed)];
        let mut mirror_expiry = None;
        if !anchor {
            // Only active, listed aliases. ALLOWED_HOSTS, request headers and
            // any unlisted domain in the request's discovery are not sources.
            for host in hosts {
                let url = url::Url::parse(&format!("https://{host}")).ok();
                if let Some(alias) = state.cards.primary(url.as_ref())
                    && alias != primary
                {
                    routes.push(route(alias, false));
                }
            }
            let (mirrors, until) = crate::infrastructure::hidden::routes(state);
            routes.extend(mirrors);
            mirror_expiry = until;
            if routes.len() > 12 {
                return Err(ApiError::unavailable(
                    "The address card is full. Remove a route first.",
                    None,
                ));
            }
        }
        Ok(Self {
            id: instance.id.clone(),
            primary,
            routes,
            kids,
            client_cid: state.cards.client_cid.clone().ok_or_else(not_found)?,
            mirror_expiry,
        })
    }

    fn body(
        &self,
        state: &AppState,
        anchor: bool,
        issued: i64,
        waku_hpke: Vec<u8>,
    ) -> AddressCardBody {
        let ring = &state.instance.keys;
        let keys = ring
            .jwks()
            .keys
            .into_iter()
            .map(|j| Jwk {
                kty: j.kty,
                public: j.public,
            })
            .collect();
        let endorsements = ring
            .endorsements(&self.primary, issued)
            .iter()
            .map(|e| Endorsement {
                new_kid: e.new_kid.clone(),
                at: e.at,
                by_kid: e.by_kid.clone(),
                sig: e.sig.clone(),
            })
            .collect();
        AddressCardBody {
            v: 1,
            instance_id: self.id.clone(),
            primary: self.primary.clone(),
            seq: 0,
            anchor,
            issued,
            expires: issued
                .saturating_add(if anchor { 400 } else { 30 } * DAY)
                .min(self.mirror_expiry.unwrap_or(i64::MAX)),
            routes: self.routes.clone(),
            keys,
            endorsements,
            client_cid: self.client_cid.clone(),
            release: env!("CARGO_PKG_VERSION").to_owned(),
            names: Vec::new(),
            waku_hpke,
            // An operator-supplied CID is never evidence of an official release.
            self_built: true,
        }
    }
}

async fn delivery_key(db: &Db) -> Result<Vec<u8>, ApiError> {
    let stored = secrets::made_once(db, OnUse::WakuKem).await?;
    let mut seed = Zeroizing::new([0u8; 32]);
    if URL_SAFE_NO_PAD.decode_slice(stored.as_bytes(), seed.as_mut_slice()) != Ok(32) {
        return Err(ApiError::server("Could not open the network delivery key"));
    }
    let secret = DecapsulationKey::from_seed(rchat_fed::keys::SUITE, &seed);
    Ok(secret.encapsulation_key().encode())
}

struct Stored {
    seq: i64,
    cid: String,
    bytes: Vec<u8>,
    issued: i64,
    expires: i64,
}

async fn latest(db: &Db, anchor: bool) -> Result<Option<Stored>, ApiError> {
    let row = sqlx::query(
        "SELECT seq, cid, bytes, issued, expires FROM net_cards WHERE anchor=$1 ORDER BY seq DESC LIMIT 1"
    ).bind(i64::from(anchor)).fetch_optional(db).await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(Stored {
        seq: row.try_get("seq")?,
        cid: row.try_get("cid")?,
        bytes: row.try_get("bytes")?,
        issued: row.try_get("issued")?,
        expires: row.try_get("expires")?,
    }))
}

impl Stored {
    fn matches(&self, card: &Published) -> bool {
        self.seq == card.info.seq
            && self.cid == card.info.cid
            && self.bytes.as_slice() == card.bytes.as_ref()
            && self.issued == card.info.issued
            && self.expires == card.info.expires
    }
}

fn publication(body: &AddressCardBody, seq: i64, kid: &str, bytes: Vec<u8>) -> Published {
    Published {
        info: CardInfo {
            anchor: body.anchor,
            seq,
            issued: body.issued,
            expires: body.expires,
            cid: raw_cid(&bytes),
            kid: kid.to_owned(),
            client_cid: body.client_cid.clone(),
            self_built: body.self_built,
        },
        bytes: Bytes::from(bytes),
    }
}

/// Status must not create delivery keys, sign a new card or trigger a renewal.
pub(super) async fn status(state: &AppState) -> Result<Option<CardInfo>, ApiError> {
    let Some(primary) = state.cards.primary(state.instance.public_url.as_ref()) else {
        return Ok(None);
    };
    let Some(row) = latest(&state.db, false).await? else {
        return Ok(None);
    };
    let Some((body, kid)) = verify::local(&primary, &row.bytes, state.clock.unix()) else {
        return Ok(None);
    };
    let (mirrors, until) = crate::infrastructure::hidden::routes(state);
    if body.anchor
        || !body
            .routes
            .iter()
            .filter(|route| matches!(route.kind(), Kind::Onion | Kind::I2p))
            .eq(mirrors.iter())
        || until.is_some_and(|end| body.expires > end)
        || body.instance_id != state.instance.id
        || body.seq != row.seq as u64
        || !state.instance.keys.call_kids().contains(&kid)
        || raw_cid(&row.bytes) != row.cid
        || body.issued != row.issued
        || body.expires != row.expires
    {
        return Ok(None);
    }
    Ok(Some(publication(&body, row.seq, &kid, row.bytes).info))
}

/// Only publish a card once its sequence is committed. Concurrent copies
/// can race to sign, but just one can insert that sequence. A stale copy
/// cannot insert an old sequence even after obsolete rows were removed.
async fn commit(
    state: &AppState,
    inputs: &Inputs,
    card: &Published,
    admin: Option<&Session>,
) -> Result<bool, ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    if let Some(admin) = admin {
        hold_site_admins(&mut tx).await?;
        check_admin(&mut tx, admin).await?;
    }
    let info = &card.info;
    // Signing happens outside the write transaction. If another copy changed
    // a route in the meantime, discard the signature and rebuild it.
    domains::lock_config(&mut tx).await?;
    if Inputs::load(state, info.anchor, &mut tx).await? != *inputs {
        tx.rollback().await?;
        return Ok(false);
    }
    let inserted = sqlx::query(
        "INSERT INTO net_cards(anchor, seq, bytes, cid, issued, expires)
         SELECT $1, $2, $3, $4, $5, $6
         WHERE NOT EXISTS (SELECT 1 FROM net_cards WHERE anchor=$1 AND seq >= $2)
         ON CONFLICT(anchor, seq) DO NOTHING",
    )
    .bind(i64::from(info.anchor))
    .bind(info.seq)
    .bind(card.bytes.as_ref())
    .bind(&info.cid)
    .bind(info.issued)
    .bind(info.expires)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query("DELETE FROM net_cards WHERE anchor=$1 AND seq < $2")
        .bind(i64::from(info.anchor))
        .bind(info.seq)
        .execute(&mut *tx)
        .await?;
    if let Some(admin) = admin {
        instance_audit::record_in(
            &mut tx,
            &admin.user.username,
            "net.card.renew",
            None,
            serde_json::json!({"anchor": info.anchor, "seq": info.seq, "cid": info.cid}),
            info.issued,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

pub(super) async fn get(
    state: &AppState,
    anchor: bool,
    admin: Option<&Session>,
) -> Result<Published, ApiError> {
    let mut cache = state.cards.cache.last[usize::from(anchor)].lock().await;
    let signer = state.instance.keys.active();
    let renew_days = state.cards.renew_days();
    for _ in 0..3 {
        let inputs = Inputs::load(state, anchor, &mut *state.db.acquire().await?).await?;
        let stored = latest(&state.db, anchor).await?;
        let now = state.clock.unix();
        let current = stored.as_ref().map_or(0, |row| row.seq);
        if admin.is_none()
            && let (Some(row), Some((old, card))) = (&stored, &*cache)
            && old == &inputs
            && row.matches(card)
            && row.expires > now
            && row.issued < now.saturating_add(300)
            && (anchor || now < row.issued.saturating_add(i64::from(renew_days) * DAY))
        {
            return Ok(card.clone());
        }
        let mut body = inputs.body(state, anchor, now, delivery_key(&state.db).await?);
        body.seq = current as u64;
        if admin.is_none()
            && let Some(row) = stored
            && let Some(held) = verify::reusable(&row.bytes, &body, &signer.kid, now, renew_days)
            && held.issued == row.issued
            && held.expires == row.expires
            && raw_cid(&row.bytes) == row.cid
        {
            let card = publication(&held, current, &signer.kid, row.bytes);
            *cache = Some((inputs, card.clone()));
            return Ok(card);
        }
        let next = current
            .checked_add(1)
            .ok_or_else(|| ApiError::server("Address card sequence exhausted"))?;
        body.seq = next as u64;
        let bytes = sign(&body, &signer.federation_signing_key())
            .map_err(|_| ApiError::unavailable("The address card could not be signed", None))?;
        let card = publication(&body, next, &signer.kid, bytes);
        if commit(state, &inputs, &card, admin).await? {
            *cache = Some((inputs, card.clone()));
            return Ok(card);
        }
    }
    Err(ApiError::unavailable(
        "Another copy is renewing this address card",
        Some(1),
    ))
}
