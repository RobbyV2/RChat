//! A home may forward an admitted wire, but it cannot vouch for another
//! door's account. The door signs its own room-specific join. Check that
//! detached signature against previously authenticated instance keys.
use super::*;
use rchat_fed::{
    health::{self, Gate},
    keys,
    levels::Service,
};
use rchat_p2p_proto::{bytes::from_b64u, canonical::canonical_bytes};

fn statement(room: &Room, door: &str, account: &str, event: &Event) -> Result<Vec<u8>, ApiError> {
    canonical_bytes(&json!([
        "rchat-room-join-v1",
        room.id,
        door,
        account,
        event.field("a"),
        event.field("dev"),
        event.id
    ]))
    .ok_or_else(invalid)
}

pub(super) async fn attach(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &mut Event,
) -> Result<(), ApiError> {
    let door = here(state)?;
    let name:String=sqlx::query_scalar(
        "SELECT member FROM fed_room_identities WHERE room=$1 AND ik=$2 AND dk=$3 AND door=$4 AND secrets IS NOT NULL AND joined=1"
    ).bind(&room.id).bind(event.field("a")).bind(event.field("dev")).bind(&door).fetch_one(tx).await?;
    let key = state.instance.keys.active().federation_signing_key();
    let sig = key.sign(&statement(room, &door, &name, event)?);
    event.value["door"] =
        json!({"kid":keys::thumbprint(key.verifying_key()),"sig":b64u(&sig.encode())});
    event.wire = canonical_bytes(&event.value).ok_or_else(invalid)?;
    if event.wire.len() > engine::MAX_WIRE {
        return Err(invalid());
    }
    Ok(())
}

pub(super) async fn check(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    door: &str,
    member: &str,
    event: &Event,
    settings: &Settings,
) -> Result<(), ApiError> {
    if !room.local_home() {
        holders::require_source(tx, &room.id, door).await?;
    }
    let name = member
        .strip_suffix(&format!("@{door}"))
        .filter(|s| account(s))
        .ok_or_else(invalid)?;
    let peer = peers::origin(door)
        .filter(|p| p.authority() == door)
        .ok_or_else(invalid)?;
    let raw: String = sqlx::query_scalar("SELECT record FROM fed_hosts WHERE host=$1")
        .bind(door)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| unavailable("Waiting for the member's instance key."))?;
    let record = peers::Record::decode(door, &raw)?;
    if (settings.fed_allowlist && !record.allowed)
        || !matches!(
            health::gate(
                &record.health,
                peers::local_caps(),
                Service::Rooms,
                Dir::In,
                state.clock.unix(),
                None
            ),
            Gate::Go
        )
    {
        return Err(not_found());
    }
    if event.field("t") == "join" {
        let proof = &event.value["door"];
        let kid = proof["kid"].as_str().ok_or_else(invalid)?;
        let sig = proof["sig"]
            .as_str()
            .and_then(from_b64u)
            .ok_or_else(invalid)?;
        let keys = record.keys();
        if !record.current(kid)
            || !keys::verified(
                keys.get(kid).ok_or_else(invalid)?,
                &statement(room, door, name, event)?,
                &sig,
            )
        {
            return Err(invalid());
        }
        if !room.local_home() {
            let qualified = sharing::remote_at(tx, &peer, name, state.clock.unix()).await?;
            if qualified != member {
                return Err(invalid());
            }
            sharing::project_member(tx, room, member, state.clock.unix()).await?;
        }
    }
    if !room.local_home() {
        sqlx::query(
            "SELECT 1 FROM fed_people WHERE name=$1 AND host=$2 AND username=$3 AND gone_at IS NULL
            AND NOT EXISTS(SELECT 1 FROM users WHERE username=$1)",
        )
        .bind(member)
        .bind(door)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
    }
    Ok(())
}

/// No network call while a room is locked. A replica with a verified owner
/// grant can learn the issuing door's key through the ordinary Hello path.
pub(super) async fn introduce(state: &AppState, id: &str) -> Result<(), ApiError> {
    let doors: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT i.door,h.record FROM fed_room_identities i
        JOIN fed_room_sources s ON s.room=i.room AND s.host=i.door AND s.active=1
        JOIN fed_rooms r ON r.room=i.room LEFT JOIN fed_hosts h ON h.host=i.door
        WHERE i.room=$1 AND r.home=r.host AND r.state IN ('joining','live')
        AND i.joined=0 AND i.uid IS NULL AND i.door<>r.home ORDER BY i.door",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    for (host, raw) in doors {
        // A failed Hello can leave a host row with no keys. Retry under its
        // stored policy and backoff rather than treating it as introduced.
        let row = match raw {
            Some(raw) => peers::Record::decode(&host, &raw)?,
            None => peers::Record::new(&host),
        };
        if !row.keys().is_empty() {
            continue;
        }
        let peer = peers::origin(&host).ok_or_else(invalid)?;
        if !allowed(&state.db, &peer, Dir::Out).await? {
            return Err(not_found());
        }
        let (other, keys) = outgoing::probe(state, &peer, &row)
            .await
            .map_err(|_| unavailable("Waiting for the member's instance key."))?;
        let now = state.clock.unix();
        peers::change(&state.db, &peer, now, |record| {
            record.hello(other, &keys, Dir::Out, now)
        })
        .await?;
        break;
    }
    Ok(())
}

// Only the authenticated account instance and its home know the enrollment
// tag. Bind the proposed room and device keys to that exact enrollment
// without publishing the tag itself to the other holders.
const CUSTODY_DOMAIN: &str = "rchat-room-custody-v1";

pub(super) async fn enrollment(
    tx: &mut AnyConnection,
    room: &Room,
    account: &str,
    door: &str,
    ik: &str,
    dk: &str,
) -> Result<String, ApiError> {
    use sha2::{Digest, Sha256};
    let tag: Option<String> = if room.local_home() {
        sqlx::query_scalar("SELECT tag FROM fed_holder_tags WHERE server=$1 AND name=$2")
            .bind(&room.server)
            .bind(format!("{account}@{door}"))
            .fetch_optional(tx)
            .await?
    } else {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT t.tag FROM fed_joined j LEFT JOIN fed_joined_tags t
             ON j.username=t.username AND j.host=t.host AND j.server=t.server
             WHERE j.username=$1 AND j.host=$2 AND j.server=$3 AND j.state='active'
               AND (t.generation IS NULL OR t.generation=j.generation)",
        )
        .bind(account)
        .bind(&room.home)
        .bind(&room.original)
        .fetch_optional(tx)
        .await?
        .ok_or_else(not_found)?
    };
    let statement = canonical_bytes(&json!([
        CUSTODY_DOMAIN,
        room.id,
        room.home,
        room.original,
        door,
        account,
        ik,
        dk,
        tag
    ]))
    .ok_or_else(invalid)?;
    Ok(b64u(&Sha256::digest(statement)))
}

pub(super) async fn register(
    tx: &mut AnyConnection,
    room: &Room,
    ik: &str,
    binding: &str,
) -> Result<(), ApiError> {
    let recorded: String = sqlx::query_scalar(
        "INSERT INTO fed_room_custody(room,ik,binding) VALUES($1,$2,$3)
         ON CONFLICT(room,ik) DO UPDATE SET binding=fed_room_custody.binding RETURNING binding",
    )
    .bind(&room.id)
    .bind(ik)
    .bind(binding)
    .fetch_one(tx)
    .await?;
    if recorded != binding {
        return Err(not_found());
    }
    Ok(())
}

pub(super) async fn current(
    tx: &mut AnyConnection,
    room: &Room,
    account: &str,
    door: &str,
    ik: &str,
    dk: &str,
) -> Result<(), ApiError> {
    let expected: Option<String> =
        sqlx::query_scalar("SELECT binding FROM fed_room_custody WHERE room=$1 AND ik=$2")
            .bind(&room.id)
            .bind(ik)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(expected) = expected {
        if expected != enrollment(tx, room, account, door, ik, dk).await? {
            return Err(not_found());
        }
        return Ok(());
    }
    // Never allow loss of a projection row to turn an admission with an
    // owner-signed binding into a legacy admission. Only an actual legacy
    // invitation for this same account and device is grandfathered.
    let wires:Vec<Vec<u8>>=sqlx::query_scalar(
        "SELECT wire FROM fed_room_log WHERE room=$1 AND author=$2 AND layer='a' ORDER BY position DESC"
    ).bind(&room.id).bind(&room.owner).fetch_all(tx).await?;
    for wire in wires {
        let grant = Event::parse(wire)?;
        if grant.field("t") == "add" && grant.body("to") == ik {
            if grant.body("dk") == dk
                && grant.body("host") == door
                && grant.body("account") == account
                && grant.value["c"].get("seat").is_none()
            {
                return Ok(());
            }
            break;
        }
    }
    Err(not_found())
}

pub(super) fn proof(keys: &Keys, binding: &str) -> Result<Vec<u8>, ApiError> {
    use rchat_p2p_proto::keys::{hybrid_sign_tagged, hybrid_text, sign_tagged};
    let statement = json!(binding);
    let proof = json!({
        "ikh":hybrid_text(&keys.ik.sk),
        "identity":hybrid_sign_tagged(&keys.ik.sk,CUSTODY_DOMAIN,&statement).ok_or_else(invalid)?,
        "device":sign_tagged(&keys.dk.sk,CUSTODY_DOMAIN,&statement).ok_or_else(invalid)?
    });
    canonical_bytes(&proof).ok_or_else(invalid)
}

pub(super) fn verify_proof(
    ik: &str,
    dk: &str,
    binding: &str,
    bytes: &[u8],
) -> Result<(), ApiError> {
    use rchat_p2p_proto::{
        canonical::parse_canonical_bytes,
        keys::{is_hybrid_of, verify_hybrid_tagged, verify_tagged_strict},
    };
    let proof = parse_canonical_bytes(bytes).ok_or_else(not_found)?;
    let statement = json!(binding);
    let key = proof["ikh"].as_str().ok_or_else(not_found)?;
    if ik == dk
        || !is_hybrid_of(&json!(ik), &proof["ikh"])
        || !verify_hybrid_tagged(key, CUSTODY_DOMAIN, &statement, &proof["identity"])
        || !verify_tagged_strict(dk, CUSTODY_DOMAIN, &statement, &proof["device"])
    {
        return Err(not_found());
    }
    Ok(())
}

/// A receipt is useful only for this device's exact signed join and only
/// from the instance responsible for admitting it. Bind both directions.
fn receipt(room: &str, home: &str, door: &str, event: &Event) -> Result<Vec<u8>, ApiError> {
    canonical_bytes(&json!([
        "rchat-room-confirm-v1",
        room,
        home,
        door,
        event.field("a"),
        event.field("dev"),
        event.id
    ]))
    .ok_or_else(invalid)
}

pub(super) fn confirm(
    state: &AppState,
    room: &str,
    door: &str,
    event: &Event,
) -> Result<pb::CustodyResponse, ApiError> {
    let key = state.instance.keys.active().federation_signing_key();
    let sig = key.sign(&receipt(room, &here(state)?, door, event)?);
    Ok(pb::CustodyResponse {
        found: true,
        record: id_bytes(&event.id)?,
        sig: canonical_bytes(
            &json!({"kid":keys::thumbprint(key.verifying_key()),"sig":b64u(&sig.encode())}),
        )
        .ok_or_else(invalid)?,
    })
}

pub(super) async fn confirmed(
    state: &AppState,
    room: &str,
    peer: &Origin,
    event: &Event,
    reply: pb::CustodyResponse,
) -> Result<(), ApiError> {
    if !reply.found || reply.record != id_bytes(&event.id)? {
        return Err(invalid());
    }
    let proof: Value = serde_json::from_slice(&reply.sig).map_err(|_| invalid())?;
    let kid = proof["kid"].as_str().ok_or_else(invalid)?;
    let sig = proof["sig"]
        .as_str()
        .and_then(from_b64u)
        .ok_or_else(invalid)?;
    let record = peers::read(&state.db, peer.authority())
        .await?
        .ok_or_else(not_found)?;
    let keys = record.keys();
    if !record.current(kid)
        || !keys::verified(
            keys.get(kid).ok_or_else(invalid)?,
            &receipt(room, peer.authority(), &here(state)?, event)?,
            &sig,
        )
    {
        return Err(invalid());
    }
    Ok(())
}
