use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use rchat_place::listing::{self, Listing};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use crate::api::access::not_found;
use crate::api::features::Feature;
use crate::api::join_modes::JoinMode;
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, Settings, ok};
use crate::db::Db;
use crate::identity::{p2p_key, sig_ok};
use crate::p2p_chain::canonical;
use crate::state::AppState;

/// How long a listing stays without a refresh.
pub const LISTING_DAYS: i64 = 7;
/// How far a listing's signing time may be from now.
const SIGNED_WITHIN: i64 = 86_400;
const PAGE: i64 = 50;

/// A P2P room listed in server search by one of its members, signed by their identity.
#[derive(Deserialize, ToSchema)]
pub struct PutListing {
    /// The member's P2P identity key (base64url Ed25519).
    pub ik: String,
    /// The room's name, 1 to 100 characters.
    pub name: String,
    /// The room's description, up to 300 characters.
    #[serde(default)]
    pub about: String,
    /// The member's display name in the room, up to 64 characters. Shown as "Listed by".
    #[serde(default)]
    pub by: String,
    /// How people join: `name` or `password`.
    pub mode: JoinMode,
    /// The peer ids of 1 to 4 member devices that let people in.
    pub peers: Vec<String>,
    /// When it was signed, Unix seconds, within a day of now.
    pub ts: i64,
    /// Ed25519 signature (base64url) by `ik` over `rchat-p2p-listing1\0` and the canonical JSON
    /// of `{about, by, ik, mode, name, peers, room, ts}`.
    pub sig: String,
}

/// One of your listings.
#[derive(Serialize, ToSchema)]
pub struct P2pListing {
    /// The room id.
    pub room: String,
    /// The identity that signed it.
    pub ik: String,
    /// The room's name.
    pub name: String,
    /// The room's description.
    pub about: String,
    /// How people join: `name` or `password`.
    pub mode: JoinMode,
    /// Member devices that let people in.
    pub peers: Vec<String>,
    /// When it was last put, Unix seconds. It is removed 7 days after that.
    pub refreshed_at: i64,
}

/// A P2P room found by server search.
#[derive(Serialize, ToSchema)]
pub struct P2pMatch {
    /// The room id.
    pub room: String,
    /// The room's name, as its members wrote it.
    pub name: String,
    /// The room's description, as its members wrote it.
    pub about: String,
    /// How people join: `name` or `password` (which asks for the room's password).
    pub mode: JoinMode,
    /// Member devices that let people in; join with `gjoin` through them.
    pub peers: Vec<String>,
    /// The display name of the member who listed it, as they gave it.
    pub listed_by: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListingSearch {
    /// Text to look for in names, 1 to 100 characters.
    q: Option<String>,
}

/// Listings on, else the uniform 404.
async fn listings_on(db: &Db) -> Result<(), ApiError> {
    let settings = Settings::cached(db).await;
    for f in [Feature::P2p, Feature::P2pListings] {
        if !settings.on(f) {
            return Err(crate::api::policy::refused(f.item(), not_found()));
        }
    }
    Ok(())
}

fn bad(msg: &str) -> ApiError {
    ApiError::invalid(msg, "listing")
}

/// What the identity signs for `room`.
fn signing_input(room: &str, put: &PutListing) -> Option<Vec<u8>> {
    let PutListing {
        ik,
        name,
        about,
        by,
        mode,
        peers,
        ts,
        sig: _,
    } = put;
    let body = canonical(&json!({
        "about": about,
        "by": by,
        "ik": ik,
        "mode": mode.as_str(),
        "name": name,
        "peers": peers,
        "room": room,
        "ts": ts,
    }))?;
    Some([listing::TAG, body.as_bytes()].concat())
}

/// List a P2P room
///
/// Lists the P2P room `room` in server search, or refreshes this account's listing of it: the
/// member's P2P identity signs it (`sig` over the canonical form of the fields and `room`). The room's
/// devices refresh it daily; a listing not refreshed for 7 days is removed. At most
/// `P2P_LISTINGS_PER_ACCOUNT` rooms per account. The text is not filtered: this instance can't
/// moderate P2P rooms. Answers 404 while `p2p` or `p2p_listings` is off. General rate-limit bucket.
#[utoipa::path(put, path = "/api/v1/p2p/listings/{room}", tag = "Account", params(("room" = String, Path, description = "The room id (base64url, 32 bytes)")), request_body = PutListing, responses((status = 200, description = "Listed", body = OkResp), (status = 400, description = "A field out of its limits, a mode other than `name` or `password`, a signing time more than a day from now, a bad signature, or past the listings an account may keep (reason `limit`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: listings are off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn put_listing(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(room): Path<String>,
    Json(put): Json<PutListing>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    listings_on(db).await?;
    super::access_profiles::for_caller(
        db,
        &user.username,
        rchat_access_policy::Switch::P2p,
        true,
        &rchat_settings::items::FEATURE_P2P,
    )
    .await?;
    listing::check(&Listing {
        room: &room,
        name: &put.name,
        about: &put.about,
        by: &put.by,
        mode: put.mode,
        peers: &put.peers,
    })
    .map_err(bad)?;
    let t = state.clock.unix();
    if (put.ts - t).abs() > SIGNED_WITHIN {
        return Err(bad("The signing time is more than a day from now"));
    }
    let key = p2p_key(&put.ik).ok_or_else(|| bad("Invalid identity key"))?;
    let input = signing_input(&room, &put).ok_or_else(|| bad("Invalid listing"))?;
    if !sig_ok(&key, &input, &put.sig) {
        return Err(bad("The signature does not match"));
    }
    let mut tx = db.begin().await?;
    let _held = crate::db::accounts::hold_count(&mut tx, "p2p listings", &user.username).await?;
    let others: i64 =
        sqlx::query("SELECT COUNT(*) FROM p2p_listings WHERE username = $1 AND room <> $2")
            .bind(&user.username)
            .bind(&room)
            .fetch_one(&mut *tx)
            .await?
            .try_get(0)?;
    if others >= state.limits.p2p_listings_per_account {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            "You list as many P2P servers as you can. Remove one first",
            &rchat_settings::items::P2P_LISTINGS_PER_ACCOUNT,
        ));
    }
    sqlx::query("INSERT INTO p2p_listings(room, username, ik, name, about, by_name, mode, peers, sig, signed_at, refreshed_at, created_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11) ON CONFLICT(room, username) DO UPDATE SET ik = excluded.ik, name = excluded.name, about = excluded.about, by_name = excluded.by_name, mode = excluded.mode, peers = excluded.peers, sig = excluded.sig, signed_at = excluded.signed_at, refreshed_at = excluded.refreshed_at")
        .bind(&room)
        .bind(&user.username)
        .bind(&put.ik)
        .bind(put.name.trim())
        .bind(&put.about)
        .bind(&put.by)
        .bind(put.mode.as_str())
        .bind(serde_json::to_string(&put.peers).unwrap_or_default())
        .bind(&put.sig)
        .bind(put.ts)
        .bind(t)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Remove a listing
///
/// Takes the P2P room `room` out of server search for this account's listing. Removing one that is
/// not listed does nothing. Answers 404 while `p2p` or `p2p_listings` is off. General rate-limit
/// bucket.
#[utoipa::path(delete, path = "/api/v1/p2p/listings/{room}", tag = "Account", params(("room" = String, Path, description = "The room id")), responses((status = 200, description = "Not listed any more", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: listings are off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_listing(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(room): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    listings_on(&state.db).await?;
    sqlx::query("DELETE FROM p2p_listings WHERE room = $1 AND username = $2")
        .bind(&room)
        .bind(&user.username)
        .execute(&state.db)
        .await?;
    Ok(ok())
}

fn peers_of(text: &str) -> Vec<String> {
    serde_json::from_str(text).unwrap_or_default()
}

/// Your listings
///
/// The P2P rooms this account lists in server search, most recently refreshed first, at most 50.
/// Answers 404 while `p2p` or `p2p_listings` is off. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/p2p/listings", tag = "Account", responses((status = 200, description = "Your listings", body = Vec<P2pListing>), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: listings are off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_listings(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<Vec<P2pListing>>, ApiError> {
    listings_on(&state.db).await?;
    let rows = sqlx::query("SELECT room, ik, name, about, mode, peers, refreshed_at FROM p2p_listings WHERE username = $1 ORDER BY refreshed_at DESC, room LIMIT $2")
        .bind(&user.username)
        .bind(PAGE)
        .fetch_all(&state.db)
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in &rows {
        out.push(P2pListing {
            room: r.try_get(0)?,
            ik: r.try_get(1)?,
            name: r.try_get(2)?,
            about: r.try_get(3)?,
            mode: JoinMode::parse(&r.try_get::<String, _>(4)?).unwrap_or_default(),
            peers: peers_of(&r.try_get::<String, _>(5)?),
            refreshed_at: r.try_get(6)?,
        });
    }
    Ok(Json(out))
}

/// Search P2P listings
///
/// Up to 10 listings of P2P rooms whose name holds `q`, ordered by name, then the oldest listing
/// first. Each listing is one row with its own lister: the instance can't check that a lister is
/// in the room, so one account's listing never replaces another's, and only the room's members
/// let anyone in. The text is as the listers wrote it, not filtered. Signed-in users only. Answers 404 while `p2p`, `p2p_listings` or server search is off. Each call takes
/// one of the caller's `search` lookups. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/p2p/listing_search", tag = "Search", params(ListingSearch), responses((status = 200, description = "Matching listed rooms", body = Vec<P2pMatch>), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: listings or server search are off", body = ApiErrorBody), (status = 429, description = "Too many lookups, or too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn search_listings(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(ListingSearch { q }): Query<ListingSearch>,
) -> Result<Json<Vec<P2pMatch>>, ApiError> {
    let db = &state.read();
    listings_on(db).await?;
    let mut settings = Settings::cached(db).await;
    super::access_profiles::for_caller(
        &state.db,
        &user.username,
        rchat_access_policy::Switch::P2p,
        true,
        &rchat_settings::items::FEATURE_P2P,
    )
    .await?;
    settings.server_search = super::access_profiles::for_caller(
        &state.db,
        &user.username,
        rchat_access_policy::Switch::ServerSearch,
        settings.server_search,
        &rchat_settings::items::SERVER_SEARCH,
    )
    .await?;
    let switches = super::access::switches::Switches::site(&settings);
    let on = switches.server_search()?;
    crate::api::lookup::take_for(&state, crate::api::lookup::LookupClass::Search, Some(&user))
        .await?;
    find_listings(&on, db, q.as_deref().unwrap_or_default()).await
}

async fn find_listings(
    _on: &super::access::switches::On<'_, rchat_settings::features::ServerSearch>,
    db: &Db,
    q: &str,
) -> Result<Json<Vec<P2pMatch>>, ApiError> {
    let q = q.trim().to_lowercase();
    if q.is_empty() || q.chars().count() > listing::NAME_MAX {
        return Ok(Json(Vec::new()));
    }
    let pattern = crate::api::admin::like_pattern(&q, false);
    let rows = sqlx::query("SELECT l.room, l.name, l.about, l.mode, l.peers, l.by_name FROM p2p_listings l WHERE lower(l.name) LIKE $1 ESCAPE '\\' ORDER BY l.name, l.created_at, l.room, l.username LIMIT 10")
        .bind(pattern)
        .fetch_all(db)
        .await?;
    let mut out: Vec<P2pMatch> = Vec::with_capacity(rows.len());
    for r in &rows {
        out.push(P2pMatch {
            room: r.try_get(0)?,
            name: r.try_get(1)?,
            about: r.try_get(2)?,
            mode: JoinMode::parse(&r.try_get::<String, _>(3)?).unwrap_or_default(),
            peers: peers_of(&r.try_get::<String, _>(4)?),
            listed_by: r.try_get(5)?,
        });
    }
    Ok(Json(out))
}

/// Deletes listings not refreshed for `LISTING_DAYS`.
pub(crate) async fn sweep(db: &Db, t: i64) -> sqlx::Result<u64> {
    Ok(
        sqlx::query("DELETE FROM p2p_listings WHERE refreshed_at < $1")
            .bind(t - LISTING_DAYS * 86_400)
            .execute(db)
            .await?
            .rows_affected(),
    )
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;
    use crate::api::test_util::{done, mem_user, site_sets, temp_state};

    const ROOM: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const PEER: &str = "rcp-abcdefghijklmnopqrstuvwxyz";

    fn signed(key: &SigningKey, room: &str, name: &str, ts: i64) -> PutListing {
        let ik = URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes());
        let mut put = PutListing {
            ik,
            name: name.to_string(),
            about: "Monthly books".to_string(),
            by: "Ann".to_string(),
            mode: JoinMode::Name,
            peers: vec![PEER.to_string()],
            ts,
            sig: String::new(),
        };
        let input = signing_input(room, &put).expect("input");
        put.sig = URL_SAFE_NO_PAD.encode(key.sign(&input).to_bytes());
        put
    }

    async fn put(
        state: &AppState,
        who: &str,
        room: &str,
        body: PutListing,
    ) -> Result<(), StatusCode> {
        put_listing(
            State(state.clone()),
            Authed(mem_user(who, false)),
            Path(room.to_string()),
            Json(body),
        )
        .await
        .map(|_| ())
        .map_err(|ApiError(code, _, _)| code)
    }

    async fn search(state: &AppState, q: &str) -> Vec<String> {
        search_listings(
            State(state.clone()),
            Authed(mem_user("bob", false)),
            Query(ListingSearch {
                q: Some(q.to_string()),
            }),
        )
        .await
        .expect("search")
        .0
        .into_iter()
        .map(|m| format!("{} {} {}", m.name, m.listed_by, m.peers.join(",")))
        .collect()
    }

    #[test]
    fn the_signature_is_the_one_the_app_makes() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../../../assets/listing_cases.json"))
                .expect("cases");
        let v = &cases["signed"];
        let text = |k: &str| v[k].as_str().expect(k).to_string();
        let seed: [u8; 32] = URL_SAFE_NO_PAD
            .decode(text("seed"))
            .expect("seed")
            .try_into()
            .expect("32 bytes");
        let key = SigningKey::from_bytes(&seed);
        assert_eq!(
            URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes()),
            text("ik")
        );
        let put: PutListing = serde_json::from_value(v.clone()).expect("listing");
        let input = signing_input(&text("room"), &put).expect("input");
        assert_eq!(URL_SAFE_NO_PAD.encode(key.sign(&input).to_bytes()), put.sig);
        assert!(sig_ok(&p2p_key(&put.ik).expect("key"), &input, &put.sig));
    }

    #[tokio::test]
    async fn members_list_rooms_they_sign_for_and_the_listing_ends() {
        let (state, path) = temp_state("p2p_listings").await;
        let db = &state.db;
        for name in ["alice", "bob"] {
            crate::db::NewUser::plain(name).add(db).await;
        }
        let key = SigningKey::from_bytes(&[9u8; 32]);
        let t = state.clock.unix();
        assert_eq!(
            put(&state, "alice", ROOM, signed(&key, ROOM, "Book club", t)).await,
            Err(StatusCode::NOT_FOUND),
            "off until the site turns it on"
        );
        site_sets(&state, serde_json::json!({"p2p_listings": true})).await;
        let mut forged = signed(&key, ROOM, "Book club", t);
        forged.name = "Other".to_string();
        assert_eq!(
            put(&state, "alice", ROOM, forged).await,
            Err(StatusCode::BAD_REQUEST),
            "the signature covers every field"
        );
        assert_eq!(
            put(
                &state,
                "alice",
                ROOM,
                signed(&key, ROOM, "Book club", t - 2 * 86_400)
            )
            .await,
            Err(StatusCode::BAD_REQUEST),
            "signed too long ago"
        );
        let mut invite = signed(&key, ROOM, "Book club", t);
        invite.mode = JoinMode::Invite;
        assert_eq!(
            put(&state, "alice", ROOM, invite).await,
            Err(StatusCode::BAD_REQUEST)
        );
        put(&state, "alice", ROOM, signed(&key, ROOM, "Book club", t))
            .await
            .expect("listed");
        assert_eq!(
            search(&state, "book").await,
            vec![format!("Book club Ann {PEER}")]
        );
        assert_eq!(search(&state, "nope").await, Vec::<String>::new());
        let other = SigningKey::from_bytes(&[5u8; 32]);
        let mut claim = signed(&other, ROOM, "Book club", t + 5);
        claim.by = "Mallory".to_string();
        claim.peers = vec!["rcp-zyxwvutsrqponmlkjihgfedcba".to_string()];
        let input = signing_input(ROOM, &claim).expect("input");
        claim.sig = URL_SAFE_NO_PAD.encode(other.sign(&input).to_bytes());
        put(&state, "bob", ROOM, claim)
            .await
            .expect("another account lists the same room");
        assert_eq!(
            search(&state, "book").await,
            vec![
                format!("Book club Ann {PEER}"),
                "Book club Mallory rcp-zyxwvutsrqponmlkjihgfedcba".to_string()
            ],
            "a later listing by another account never replaces the first"
        );
        let _ = delete_listing(
            State(state.clone()),
            Authed(mem_user("bob", false)),
            Path(ROOM.to_string()),
        )
        .await
        .expect("bob's listing goes");
        let mine = list_listings(State(state.clone()), Authed(mem_user("alice", false)))
            .await
            .expect("mine")
            .0;
        assert_eq!(mine.len(), 1);
        assert_eq!(
            sweep(db, t + LISTING_DAYS * 86_400 - 60)
                .await
                .expect("sweep"),
            0
        );
        assert_eq!(
            sweep(db, t + LISTING_DAYS * 86_400 + 60)
                .await
                .expect("sweep"),
            1
        );
        assert_eq!(search(&state, "book").await, Vec::<String>::new());
        put(&state, "alice", ROOM, signed(&key, ROOM, "Book club", t))
            .await
            .expect("listed again");
        let _ = delete_listing(
            State(state.clone()),
            Authed(mem_user("alice", false)),
            Path(ROOM.to_string()),
        )
        .await
        .expect("removed");
        assert_eq!(search(&state, "book").await, Vec::<String>::new());
        done(state, path).await;
    }

    #[tokio::test]
    async fn an_account_lists_as_many_rooms_as_the_limit() {
        let (state, path) = temp_state("p2p_listing_cap").await;
        let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
            p2p_listings_per_account: 1,
            ..crate::limits::Limits::default()
        }));
        crate::db::NewUser::plain("alice").add(&state.db).await;
        site_sets(&state, serde_json::json!({"p2p_listings": true})).await;
        let key = SigningKey::from_bytes(&[3u8; 32]);
        let t = state.clock.unix();
        let other = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        put(&state, "alice", ROOM, signed(&key, ROOM, "One", t))
            .await
            .expect("first");
        put(&state, "alice", ROOM, signed(&key, ROOM, "One again", t))
            .await
            .expect("a refresh is no new listing");
        assert_eq!(
            put(&state, "alice", other, signed(&key, other, "Two", t)).await,
            Err(StatusCode::BAD_REQUEST)
        );
        done(state, path).await;
    }
}
