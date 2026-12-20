//! Publish replacement keys in advance and continue publishing their
//! predecessors while signed tokens and remote key caches may still exist.
use super::*;
use anyhow::{Context, ensure};
use rchat_identity::jose::Jwk;
use std::collections::BTreeSet;

const ALGS: [Alg; 2] = [Alg::Rs256, Alg::Es256];
const DAY: i64 = 86400;
const AHEAD: i64 = 7 * DAY;
const RETAIN: i64 = 30 * DAY;

/// Every supplied public key is visible. Only the first of each algorithm signs.
pub(super) fn configured(spec: Option<&str>) -> anyhow::Result<Vec<SigningKey>> {
    let Some(spec) = spec else {
        return Ok(Vec::new());
    };
    const END: &str = "-----END PRIVATE KEY-----";
    let mut keys = Vec::new();
    let mut rest = spec.trim();
    while !rest.is_empty() {
        let stop = rest
            .find(END)
            .context("OAUTH_SIGNING_KEYS needs PKCS#8 PEM keys")?
            + END.len();
        let key = SigningKey::from_pkcs8_pem(&rest[..stop])
            .context("OAUTH_SIGNING_KEYS needs RSA or P-256 PKCS#8 PEM keys")?;
        ensure!(
            !keys.iter().any(|k: &SigningKey| k.kid() == key.kid()),
            "OAUTH_SIGNING_KEYS repeats a key"
        );
        keys.push(key);
        rest = rest[stop..].trim();
    }
    ensure!(
        !keys.is_empty(),
        "OAUTH_SIGNING_KEYS contains no private keys"
    );
    Ok(keys)
}

async fn put(
    conn: &mut AnyConnection,
    sealer: &Sealer,
    key: &SigningKey,
    now: i64,
    start: Option<i64>,
    env: bool,
) -> anyhow::Result<()> {
    let private = Zeroizing::new(URL_SAFE_NO_PAD.encode(key.to_pkcs8()?.bytes()));
    let sealed = Slot::OAuth { kid: key.kid() }.seal(sealer, &private)?;
    sqlx::query("INSERT INTO oauth_keys(kid,alg,private_sealed,public_jwk,created_at,active_from,from_env)
        VALUES($1,$2,$3,$4,$5,$6,$7)
        ON CONFLICT(kid) DO UPDATE SET private_sealed=excluded.private_sealed,public_jwk=excluded.public_jwk,
        active_from=excluded.active_from,from_env=excluded.from_env,retired_at=NULL,retire_at=NULL")
        .bind(key.kid()).bind(key.alg().name()).bind(sealed).bind(serde_json::to_string(key.public_jwk())?)
        .bind(now).bind(start).bind(i64::from(env)).execute(conn).await?;
    Ok(())
}

async fn generate(
    conn: &mut AnyConnection,
    sealer: &Sealer,
    alg: Alg,
    now: i64,
    start: i64,
) -> anyhow::Result<()> {
    let key = tokio::task::spawn_blocking(move || SigningKey::generate(alg)).await??;
    put(conn, sealer, &key, now, Some(start), false).await
}

pub(super) async fn initialize(
    conn: &mut AnyConnection,
    sealer: &Sealer,
    supplied: &[SigningKey],
    now: i64,
) -> anyhow::Result<bool> {
    let mut changed = false;
    for alg in ALGS {
        let wanted: Vec<_> = supplied.iter().filter(|k| k.alg() == alg).collect();
        let env:Vec<(String,Option<i64>)>=sqlx::query_as("SELECT kid,active_from FROM oauth_keys WHERE alg=$1 AND from_env=1 AND retire_at IS NULL AND retired_at IS NULL")
            .bind(alg.name()).fetch_all(&mut *conn).await?;
        let mut have = BTreeSet::new();
        for (kid, start) in env {
            let position = wanted.iter().position(|k| k.kid() == kid);
            if position.is_none() {
                sqlx::query("UPDATE oauth_keys SET active_from=NULL,retire_at=$2 WHERE kid=$1")
                    .bind(&kid)
                    .bind(now + RETAIN)
                    .execute(&mut *conn)
                    .await?;
                changed = true;
            } else if (position == Some(0)) == start.is_some() {
                have.insert(kid);
            }
        }
        if wanted.is_empty() {
            let n:i64=sqlx::query_scalar("SELECT COUNT(*) FROM oauth_keys WHERE alg=$1 AND from_env=0 AND active_from<=$2 AND retired_at IS NULL AND (retire_at IS NULL OR retire_at>$2)")
                .bind(alg.name()).bind(now).fetch_one(&mut *conn).await?;
            if n == 0 {
                generate(conn, sealer, alg, now, now).await?;
                changed = true;
            }
        } else {
            let stopped=sqlx::query("UPDATE oauth_keys SET active_from=NULL,retire_at=$2 WHERE alg=$1 AND from_env=0 AND retired_at IS NULL AND active_from IS NOT NULL")
                .bind(alg.name()).bind(now+RETAIN).execute(&mut *conn).await?;
            changed |= stopped.rows_affected() > 0;
            for (i, key) in wanted.into_iter().enumerate() {
                if !have.contains(key.kid()) {
                    put(conn, sealer, key, now, (i == 0).then_some(now), true).await?;
                    changed = true;
                }
            }
        }
    }
    Ok(changed)
}

pub(super) async fn rotate(
    conn: &mut AnyConnection,
    sealer: &Sealer,
    mode: Turn,
    now: i64,
) -> anyhow::Result<bool> {
    let expired=sqlx::query("UPDATE oauth_keys SET private_sealed=NULL,retired_at=$1 WHERE retired_at IS NULL AND retire_at<=$1")
        .bind(now).execute(&mut *conn).await?;
    let mut changed = expired.rows_affected() != 0;
    for alg in ALGS {
        let Some((from_env,created_at,active_from))=sqlx::query_as::<_,(i64,i64,i64)>("SELECT from_env,created_at,active_from FROM oauth_keys WHERE alg=$1 AND active_from IS NOT NULL AND retired_at IS NULL ORDER BY active_from DESC LIMIT 1")
            .bind(alg.name()).fetch_optional(&mut *conn).await? else {continue;};
        if from_env != 0 {
            continue;
        }
        if let Turn::Due(days) = mode
            && now.saturating_sub(created_at) < i64::from(days) * DAY
        {
            continue;
        }
        if matches!(mode, Turn::StopOld) {
            sqlx::query("UPDATE oauth_keys SET private_sealed=NULL,retired_at=$2,retire_at=$2 WHERE alg=$1 AND retired_at IS NULL")
                .bind(alg.name()).bind(now).execute(&mut *conn).await?;
            generate(conn, sealer, alg, now, now).await?;
        } else {
            if active_from > now {
                continue;
            }
            let activate = now + AHEAD;
            sqlx::query("UPDATE oauth_keys SET retire_at=$2 WHERE alg=$1 AND retired_at IS NULL AND retire_at IS NULL")
                .bind(alg.name()).bind(activate+RETAIN).execute(&mut *conn).await?;
            generate(conn, sealer, alg, now, activate).await?;
        }
        changed = true;
    }
    Ok(changed)
}

pub(super) async fn load(
    db: &db::Db,
    conn: &mut AnyConnection,
    now: i64,
) -> anyhow::Result<Snapshot> {
    let rows=sqlx::query("SELECT kid,alg,private_sealed,public_jwk,active_from,retire_at FROM oauth_keys WHERE retired_at IS NULL AND (retire_at IS NULL OR retire_at>$1) ORDER BY active_from DESC,kid")
        .bind(now).fetch_all(&mut *conn).await?;
    let mut public = JwkSet::default();
    let mut signers = Vec::<SigningKey>::new();
    let mut expires = now + 60;
    let ring = db::ring(db);
    for row in rows {
        let kid: String = row.try_get("kid")?;
        let alg = Alg::parse(&row.try_get::<String, _>("alg")?)
            .context("Unknown provider signing algorithm")?;
        let jwk: Jwk = serde_json::from_str(&row.try_get::<String, _>("public_jwk")?)?;
        ensure!(
            jwk.thumbprint().as_deref() == Some(&kid)
                && jwk.kid.as_deref() == Some(&kid)
                && jwk.signing_alg() == Some(alg),
            "Invalid public key {kid}"
        );
        public.keys.push(jwk);
        if let Some(retire) = row.try_get::<Option<i64>, _>("retire_at")? {
            expires = expires.min(retire);
        }
        let Some(start) = row.try_get::<Option<i64>, _>("active_from")? else {
            continue;
        };
        if start > now {
            expires = expires.min(start);
            continue;
        }
        if signers.iter().any(|k| k.alg() == alg) {
            continue;
        }
        let opened = Slot::OAuth { kid: &kid }
            .open(&ring, conn, row.try_get("private_sealed")?)
            .await?;
        let bytes = Zeroizing::new(URL_SAFE_NO_PAD.decode(opened.as_bytes())?);
        let key = SigningKey::from_pkcs8(&bytes)?;
        ensure!(
            key.kid() == kid && key.alg() == alg,
            "Mismatched provider signing key {kid}"
        );
        signers.push(key);
    }
    ensure!(signers.len() == ALGS.len(), "Missing provider signing keys");
    let pairwise = pairwise::load(db, conn).await?;
    ensure!(
        !pairwise.versions().is_empty(),
        "Missing provider subject keys"
    );
    Ok(Snapshot {
        public,
        signers,
        pairwise,
        expires,
    })
}
