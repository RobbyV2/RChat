//! Each app retains its original key version. Supplying another version can only
//! affect new registrations. Never replace the key behind an existing subject.
use super::*;
use anyhow::{Context, ensure};
use rand::Rng;
use rchat_identity::subject::{KeyCheck, PairwiseKeys, reconcile_keys};
use std::collections::BTreeMap;

type Keys = BTreeMap<u32, Zeroizing<Vec<u8>>>;

fn configured(spec: Option<&str>) -> anyhow::Result<Keys> {
    let mut keys = Keys::new();
    let Some(spec) = spec else { return Ok(keys) };
    for item in spec.split(',') {
        let (number, encoded) = item
            .trim()
            .split_once(':')
            .context("PAIRWISE_KEY expects version:base64url entries")?;
        let n = number
            .parse::<u32>()
            .context("PAIRWISE_KEY has an invalid version")?;
        ensure!(n > 0, "PAIRWISE_KEY versions start at 1");
        let key = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(encoded)
                .context("PAIRWISE_KEY expects unpadded base64url")?,
        );
        ensure!(
            key.len() == 32,
            "PAIRWISE_KEY version {n} needs a 32-byte key"
        );
        ensure!(
            keys.insert(n, key).is_none(),
            "PAIRWISE_KEY repeats version {n}"
        );
    }
    Ok(keys)
}

async fn stored(db: &db::Db, conn: &mut AnyConnection) -> anyhow::Result<Keys> {
    let rows: Vec<(i64, Vec<u8>)> =
        sqlx::query_as("SELECT version,key_sealed FROM pairwise_keys ORDER BY version")
            .fetch_all(&mut *conn)
            .await?;
    let mut keys = Keys::new();
    let ring = db::ring(db);
    for (v, record) in rows {
        let version = u32::try_from(v)?;
        let opened = Slot::Pairwise { version }
            .open(&ring, conn, record)
            .await
            .with_context(|| format!("cannot open pairwise key version {version}"))?;
        let bytes = Zeroizing::new(URL_SAFE_NO_PAD.decode(opened.as_bytes())?);
        ensure!(bytes.len() == 32, "invalid pairwise key version {version}");
        keys.insert(version, bytes);
    }
    Ok(keys)
}

fn material(keys: &Keys) -> PairwiseKeys {
    PairwiseKeys::new(keys.iter().map(|(v, k)| (*v, k.to_vec())).collect())
}

pub(super) async fn reconcile(
    db: &db::Db,
    conn: &mut AnyConnection,
    sealer: &Sealer,
    spec: Option<&str>,
    now: i64,
) -> anyhow::Result<bool> {
    let present = stored(db, conn).await?;
    let mut additions = configured(spec)?;
    if present.is_empty() && !additions.contains_key(&1) {
        let mut key = Zeroizing::new(vec![0u8; 32]);
        rand::rng().fill_bytes(&mut key);
        additions.insert(1, key);
    }
    let add = match reconcile_keys(&material(&present), &material(&additions)) {
        KeyCheck::Conflict { version } => anyhow::bail!(
            "PAIRWISE_KEY version {version} differs from its stored value. Restore that key or add a new version"
        ),
        KeyCheck::Ok { add, .. } => add,
    };
    for &version in &add {
        let encoded = Zeroizing::new(URL_SAFE_NO_PAD.encode(additions[&version].as_slice()));
        let sealed = Slot::Pairwise { version }.seal(sealer, &encoded)?;
        sqlx::query("INSERT INTO pairwise_keys(version,key_sealed,created_at) VALUES($1,$2,$3) ON CONFLICT(version) DO NOTHING")
            .bind(i64::from(version)).bind(sealed).bind(now).execute(&mut *conn).await?;
    }
    Ok(!add.is_empty())
}

pub(super) async fn load(db: &db::Db, conn: &mut AnyConnection) -> anyhow::Result<PairwiseKeys> {
    Ok(material(&stored(db, conn).await?))
}

/// Called only by the explicit local `server keys show-pairwise` command.
pub(crate) async fn export(db: &db::Db) -> anyhow::Result<String> {
    let mut conn = db.acquire().await?;
    let keys = stored(db, &mut conn).await?;
    ensure!(!keys.is_empty(), "no pairwise keys are stored yet");
    let mut text = String::from("PAIRWISE_KEY=");
    for (i, (version, key)) in keys.iter().enumerate() {
        if i > 0 {
            text.push(',');
        }
        text.push_str(&version.to_string());
        text.push(':');
        URL_SAFE_NO_PAD.encode_string(key.as_slice(), &mut text);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_are_unique_nonzero_and_32_bytes() {
        let key = URL_SAFE_NO_PAD.encode([27; 32]);
        assert!(configured(Some(&format!("1:{key},2:{key}"))).is_ok());
        for value in [
            String::new(),
            format!("0:{key}"),
            format!("1:{key},1:{key}"),
            "1:AA".into(),
        ] {
            assert!(configured(Some(&value)).is_err());
        }
    }
}
