//! Authenticated key lookup, per-recipient landing and ciphertext pulls.
use prost::Message;
use rchat_fed::{
    call::Origin,
    keys::verified,
    levels::SEALED,
    negotiate::service_use,
    pb::{self, DeliverRequest, Delivery, LetterKey, LetterObject, Seal, SealBody, Via},
};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use tokio::time::Instant;

use super::{GET_KEY_METHOD, PULL_FILE_METHOD, outgoing, peers};
use crate::{
    api::{ApiError, letters::keys},
    db::{
        self,
        letters::sealed::{self, Object, invalid, parts},
    },
    limits::bucket::{Keyed, Policy},
    state::AppState,
};

pub(super) fn allow_key(host: &str) -> bool {
    static LOOKUPS: LazyLock<Keyed> =
        LazyLock::new(|| Keyed::new(Policy::per_minute(100, 600), 100_000));
    LOOKUPS.take(host, 1.0, Instant::now())
}

pub(super) fn supported(row: &peers::Record) -> bool {
    row.negotiated
        && row.health.caps.as_ref().is_some_and(|c| {
            service_use(
                &["core", "letters", "letters.keys", SEALED],
                peers::local_caps(),
                c,
            )
            .is_ok()
        })
}

fn home(state: &AppState) -> Option<String> {
    let url = state.instance.public_url.as_ref()?;
    Some(state.instance.host(&url.origin().ascii_serialization()))
}

pub(super) async fn local_key(state: &AppState, username: &str) -> Option<LetterKey> {
    if !db::setting_on(&state.db, "letters").await.ok()?
        || crate::e2ee::require_on(&state.db).await.is_err()
        || matches!(
            db::letters::remote_mode(&state.db).await.ok()?.as_str(),
            "0" | "off"
        )
    {
        return None;
    }
    keys::current(&state.db, username, &home(state)?, state.clock.unix())
        .await
        .ok()
        .flatten()
}

pub(crate) async fn lookup(
    state: &AppState,
    username: &str,
    host: &str,
) -> Result<Option<LetterKey>, ApiError> {
    let unsupported = || keys::unsupported(host);
    let peer = peers::origin(host)
        .filter(|p| p.authority() == host)
        .ok_or_else(unsupported)?;
    let request = pb::GetKeyRequest {
        username: username.into(),
    };
    let raw = outgoing::call(state, &peer, GET_KEY_METHOD, request.encode_to_vec(), 65536)
        .await
        .map_err(|_| unsupported())?;
    if !peers::read(&state.db, host)
        .await?
        .as_ref()
        .is_some_and(supported)
    {
        return Err(unsupported());
    }
    let response = pb::decode::<pb::GetKeyResponse>(&raw, 65536).map_err(|_| unsupported())?;
    if let Some(ref key) = response.letter_key {
        keys::check(key, &format!("{username}@{host}"), state.clock.unix())
            .ok_or_else(unsupported)?;
    }
    Ok(response.letter_key)
}

fn check_seal(
    raw: &[u8],
    obj: &Object,
    typ: &str,
    id: &str,
    issuer: &Origin,
    record: &peers::Record,
) -> bool {
    let Ok(seal) = pb::decode::<Seal>(raw, 8192) else {
        return false;
    };
    let Ok(body) = pb::decode::<SealBody>(&seal.body, 2048) else {
        return false;
    };
    body.iss == issuer.as_str()
        && body.typ == typ
        && body.sub == obj.core.author
        && body.uid == obj.core.uid
        && body.id == id
        && record.keys().get(&seal.kid).is_some_and(|key| {
            verified(
                key,
                &[b"rchat-letter-seal2\0".as_slice(), &seal.body].concat(),
                &seal.sig,
            )
        })
}

async fn checked(
    state: &AppState,
    request: &DeliverRequest,
    wire: &LetterObject,
    local: &str,
) -> sqlx::Result<Object> {
    let core = pb::decode::<pb::LetterCore>(&wire.core, sealed::MAX_CORE).map_err(|_| invalid())?;
    let snap = if core.kind() == pb::LetterKind::Forward {
        request
            .snapshots
            .iter()
            .find(|s| Some(&s.id) == core.share.first())
            .cloned()
    } else {
        None
    };
    let obj = Object::parse(wire.clone(), snap)?;
    let (_, host) = parts(&obj.core.author)?;
    // A returned local ancestor must be the exact object already held here.
    // Never ask a location named only by an untrusted chain for signing keys.
    if host == local {
        if sqlx::query("SELECT 1 FROM letter_objects o JOIN letter_sealed s ON s.id=o.id WHERE o.id=$1 AND o.core=$2 AND o.seal=$3 AND o.local_author IS NOT NULL")
            .bind(&wire.id).bind(&wire.core).bind(&wire.seal).fetch_optional(&state.db).await?.is_none(){return Err(invalid());}
    } else {
        let issuer = peers::origin(host).ok_or_else(invalid)?;
        let record = peers::read(&state.db, host)
            .await?
            .filter(supported)
            .ok_or_else(invalid)?;
        if !check_seal(&wire.seal, &obj, "msg", &wire.id, &issuer, &record)
            || obj
                .snapshot
                .as_ref()
                .is_some_and(|s| !check_seal(&s.seal, &obj, "snap", &s.id, &issuer, &record))
        {
            return Err(invalid());
        }
    }
    Ok(obj)
}

pub(super) async fn land(
    state: &AppState,
    origin: &Origin,
    request: &DeliverRequest,
    delivery: &Delivery,
    wire: &LetterObject,
) -> sqlx::Result<()> {
    let local = home(state).ok_or_else(invalid)?;
    if delivery.wraps.len() != 1
        || request.rcpt.len() > 50
        || delivery.to.contains('@')
        || !db::setting_on(&state.db, "letters").await?
        || crate::e2ee::require_on(&state.db).await.is_err()
        || matches!(
            db::letters::remote_mode(&state.db).await?.as_str(),
            "0" | "off"
        )
    {
        return Err(invalid());
    }
    let msg = checked(state, request, wire, &local).await?;
    let name = delivery.to.as_str();
    let address = format!("{name}@{local}");
    let now = state.clock.unix();
    if parts(&msg.core.author)?.1 != origin.authority()
        || msg.via(&address) != delivery.via()
        || msg.core.ts > now.saturating_add(300)
    {
        return Err(invalid());
    }
    let mut path = Vec::new();
    let mut prior = Vec::new();
    for id in msg.path() {
        let object = request
            .objects
            .iter()
            .find(|o| o.id == *id)
            .ok_or_else(invalid)?;
        let ancestor = checked(state, request, object, &local).await?;
        if ancestor.cid != msg.cid {
            return Err(invalid());
        }
        ancestor.check_parent(&path)?;
        path.push(object.clone());
        prior.push(ancestor);
    }
    msg.check_parent(&path)?;
    let mut tx = db::begin_write(&state.db).await?;
    if !crate::api::access_profiles::letters_allowed(
        &mut tx,
        name,
        [origin.authority()],
        msg.has_files(),
    )
    .await?
    {
        return Err(invalid());
    }
    let public = sealed::local_key(&mut tx, name).await?;
    let wrap = &delivery.wraps[0];
    if !sealed::valid_wrap(wrap, &wire.id, &public) {
        return Err(invalid());
    }
    let policy: String = sqlx::query_scalar(
        "SELECT COALESCE((SELECT letters_remote FROM privacy WHERE username=$1),'requests')",
    )
    .bind(name)
    .fetch_one(&mut *tx)
    .await?;
    if policy == "off" {
        return Ok(());
    }
    for obj in prior {
        obj.store(&mut tx, None, now, &[]).await?;
    }
    msg.store(&mut tx, None, now, &[]).await?;
    let reason = match delivery.via() {
        Via::To => "to",
        Via::Cc => "cc",
        Via::Bcc => "bcc",
        _ => return Err(invalid()),
    };
    msg.deliver(&mut tx, name, reason, wrap, now, policy == "requests")
        .await?;
    tx.commit().await
}

// Called only after PullFile's authenticated host and exact delivery check.
pub(super) async fn file_chunk(
    state: &AppState,
    req: &pb::PullFileRequest,
    max: usize,
) -> Option<pb::PullFileResponse> {
    let data=sqlx::query_scalar::<_,Vec<u8>>("SELECT d.data FROM letter_sealed_files d JOIN letter_files f ON d.id=f.id AND d.ord=f.ord WHERE d.id=$1 AND f.sha256=$2")
        .bind(&req.via).bind(hex::encode(&req.sha256)).fetch_optional(&state.db).await.ok()??;
    let start = usize::try_from(req.offset).ok()?;
    let end = start.saturating_add(max).min(data.len());
    Some(pb::PullFileResponse {
        size: data.len() as u64,
        data: data.get(start..end)?.to_vec(),
        missing: false,
    })
}

pub(crate) async fn pull_file(
    state: &AppState,
    host: &str,
    user: &str,
    id: &str,
    hash: &str,
) -> Option<Vec<u8>> {
    let peer = peers::origin(host)?;
    let req = pb::PullFileRequest {
        recipient: format!("{user}@{}", home(state)?),
        sha256: hex::decode(hash).ok()?,
        offset: 0,
        max: sealed::MAX_FILE_BYTES as u32,
        via: id.into(),
    };
    let max = sealed::MAX_FILE_BYTES + 128;
    let raw = outgoing::call(state, &peer, PULL_FILE_METHOD, req.encode_to_vec(), max)
        .await
        .ok()?;
    let file = pb::decode::<pb::PullFileResponse>(&raw, max).ok()?;
    (!file.missing
        && file.data.len() as u64 == file.size
        && hex::encode(Sha256::digest(&file.data)) == hash)
        .then_some(file.data)
}
