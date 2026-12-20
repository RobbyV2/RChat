//! Only manually supplied codes are accepted on these authenticated JSON
//! routes. Even an existing grant cannot skip the review and approval step.
use super::*;
use crate::api::SettingsExt as _;
use device::{Approver, DeviceControl, DeviceRequest, Refusal};
use requests::{AuthorizationDecision, Private, grants, private};

/// The code shown on the other device.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceCode {
    /// Type or paste the code, never a URL.
    user_code: String,
}

/// Sign-in facts for comparing with the device in front of the person.
#[derive(Serialize, ToSchema)]
pub struct DeviceReview {
    /// The original code in groups of four.
    user_code: String,
    /// The requesting device's client family, when known.
    device: String,
    /// A truncated network hint.
    place: String,
    /// Seconds since the request started.
    started: i64,
    /// The request started on another network.
    other_network: bool,
    /// Safety reminder to show before approval.
    warning: String,
    /// Absent for a new session in RChat itself.
    application: Option<applications::ApplicationCard>,
    /// Requested permissions, or session for RChat itself.
    scopes: Vec<String>,
    /// Optional application permissions.
    optional_scopes: Vec<String>,
    /// Initial selections for a new consent decision.
    selected_scopes: Vec<String>,
    /// Confirm the account before accepting these permissions.
    reauthenticate: bool,
}

/// One explicit approve or deny decision on a typed device code.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceDecision {
    /// The code shown on the requesting device.
    user_code: String,
    /// Review outcome and any required proof.
    decision: AuthorizationDecision,
}

fn unknown() -> ApiError {
    ApiError::invalid("Check the code shown on the other device", "user_code")
}

// Reserve all three budgets atomically. A hit rolls the reservation back,
// so the limits count misses alone and cannot be bypassed by another copy.
async fn lookup(
    state: &AppState,
    addr: IpAddr,
    uid: i64,
    input: &str,
) -> Result<(String, String, Request, String), ApiError> {
    let now = state.clock.unix();
    let pepper = Zeroizing::new(db::pepper(&state.db).await?);
    let mut tx = db::begin_write(&state.db).await?;
    for (key, max, life) in [
        (format!("address:{}", budget::group(addr)), 10, 60),
        (format!("account:{uid}"), 10, 60),
        (format!("network:{}", budget::wide(addr)), 200, 3600),
    ] {
        let used:i64=sqlx::query_scalar(
            "INSERT INTO device_code_misses(key,misses,expires_at) VALUES($1,1,$2)
            ON CONFLICT(key) DO UPDATE SET
             misses=CASE WHEN device_code_misses.expires_at<=$3 THEN 1 ELSE device_code_misses.misses+1 END,
             expires_at=CASE WHEN device_code_misses.expires_at<=$3 THEN excluded.expires_at ELSE device_code_misses.expires_at END
            RETURNING misses")
            .bind(codes::user_code_key(&pepper,&key)).bind(now+life).bind(now)
            .fetch_one(&mut *tx).await?;
        if used > max {
            return Err(budget::slow_down());
        }
    }
    let clean = if input.len() <= 128 && !input.contains([':', '/', '?', '#', '=']) {
        codes::clean_user_code(input)
    } else {
        None
    };
    let lookup = clean.as_ref().map(|c| codes::user_code_key(&pepper, c));
    let row:Option<(String,Vec<u8>)>=sqlx::query_as(
        "SELECT id,data_sealed FROM auth_pending WHERE kind='device' AND lookup=$1 AND uid=0 AND expires_at>$2")
        .bind(lookup).bind(now).fetch_optional(&mut *tx).await?;
    let (Some((id, record)), Some(clean)) = (row, clean) else {
        tx.commit().await?;
        return Err(unknown());
    };
    tx.rollback().await?;
    let mut conn = state.db.acquire().await?;
    let request = Request::open(state, &mut conn, &id, 0, record).await?;
    Ok((id, clean, request, network(&pepper, addr)))
}

struct Review {
    id: String,
    clean: String,
    request: Request,
    facts: DeviceRequest,
    approver: Approver,
    control: DeviceControl,
    client: Option<Client>,
}

impl Review {
    async fn load(
        state: &AppState,
        session: &Session,
        addr: IpAddr,
        input: &str,
        issuer: &str,
    ) -> Result<Self, ApiError> {
        let (id, clean, request, group) = lookup(state, addr, session.user.uid, input).await?;
        if request.issuer != issuer || !matches!(request.decision, Decision::Waiting) {
            return Err(unknown());
        }
        let facts = DeviceRequest {
            client: request.client.clone(),
            label: request.label.clone(),
            address_hint: request.place.clone(),
            group: request.network.clone(),
            started_at: request.started,
        };
        let approver = Approver {
            signed_in: true,
            typed_code: true,
            step_up: false,
            is_site_admin: session.user.staff().is_some(),
            group,
        };
        let control = match Settings::cached(&state.db).await.device_sign_in {
            DeviceSignIn::On => DeviceControl::On,
            DeviceSignIn::Off => DeviceControl::Off,
            DeviceSignIn::NotAdmins => DeviceControl::NotAdmins,
        };
        let client = if request.client == FIRST_PARTY {
            None
        } else {
            let mut conn = state.db.acquire().await?;
            Some(
                Client::find(&mut conn, &request.client)
                    .await?
                    .filter(|c| request.live(c))
                    .ok_or_else(unknown)?,
            )
        };
        let review = Self {
            id,
            clean,
            request,
            facts,
            approver,
            control,
            client,
        };
        review.needs_confirmation(&review.request.scopes)?;
        Ok(review)
    }
    fn needs_confirmation(&self, scopes: &[String]) -> Result<bool, ApiError> {
        match device::may_approve(&self.facts, &self.approver, self.control, scopes) {
            Ok(()) => Ok(false),
            Err(Refusal::Confirm) => Ok(true),
            Err(_) => Err(unknown()),
        }
    }
}

/// Review a sign-in code
///
/// Enter the code displayed by the requesting device. Compare the client,
/// network and time before approving anything. This operation never approves.
#[utoipa::path(post,path="/api/v1/oauth/device",tag="Applications",request_body=DeviceCode,responses(
    (status=200,body=DeviceReview,description="Device and permission review"),
    (status=400,body=ApiErrorBody,description="Invalid or expired code"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=404,body=ApiErrorBody,description="The issuer is unavailable"),
    (status=429,body=ApiErrorBody,description="Too many incorrect codes")
),security(("bearer"=[])))]
pub(crate) async fn review_device(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Peer(peer): Peer,
    headers: HeaderMap,
    Json(body): Json<DeviceCode>,
) -> Result<Private<DeviceReview>, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let addr = client::address(&state, peer, &headers);
    let review = Review::load(&state, &session, addr, &body.user_code, &issuer).await?;
    let card = device::card(&review.facts, &review.approver, state.clock.unix());
    let scopes = &review.request.scopes;
    let (application, optional_scopes, selected_scopes) = if let Some(ref client) = review.client {
        let rules = requests::permission_rules(client);
        let Json(mut card) =
            applications::application_card(State(state.clone()), Path(client.id.clone())).await?;
        card.with_servers(&state, &session.user).await?;
        (
            Some(card),
            scopes
                .iter()
                .filter(|s| scopes::is_optional(&rules, s))
                .cloned()
                .collect(),
            scopes::initial_ticks(scopes, &rules, false),
        )
    } else {
        (None, vec![], scopes.clone())
    };
    let reauthenticate = review.needs_confirmation(&selected_scopes)?;
    Ok(private(DeviceReview {
        user_code: format!("{}-{}", &review.clean[..4], &review.clean[4..]),
        device: card.device,
        place: card.place,
        started: card.started,
        other_network: card.other_network,
        warning: card.warning.to_owned(),
        application,
        scopes: review.request.scopes,
        optional_scopes,
        selected_scopes,
        reauthenticate,
    }))
}

async fn approve(
    state: &AppState,
    session: &Session,
    review: &Review,
    mut body: AuthorizationDecision,
) -> Result<
    (
        Option<grants::Selection>,
        bool,
        Option<requests::WebhookPick>,
    ),
    ApiError,
> {
    let selection = if let Some(client) = &review.client {
        Some(requests::validate(
            &review.request.scopes,
            &[],
            client,
            &mut body,
        )?)
    } else {
        if !body.scopes.is_empty() && body.scopes != review.request.scopes {
            return Err(ApiError::invalid(
                "Confirm this RChat session only",
                "scopes",
            ));
        }
        None
    };
    let selected = selection
        .as_ref()
        .map_or(&review.request.scopes, |s| &s.scopes);
    let mut two = false;
    if review.needs_confirmation(selected)? {
        let proof = body
            .reauth
            .take()
            .ok_or_else(|| {
                ApiError::invalid_at(StatusCode::UNAUTHORIZED, "Confirm your sign-in", "reauth")
            })?
            .try_into()?;
        two = matches!(proof, reauth::ReAuth::Two(_));
        let purpose = match &review.client {
            Some(client) => reauth::Purpose::ApplicationConsent {
                id: client.id.clone(),
            },
            None => reauth::Purpose::ApproveDeviceSignIn {
                code: review.clean.clone(),
            },
        };
        reauth::check(state, session, proof, purpose).await?;
    }
    Ok((selection, two, body.webhook))
}

/// Approve or deny a sign-in code
///
/// Approval of a new RChat session always requires fresh proof. For an
/// application, select its permissions and confirm sensitive access.
#[utoipa::path(post,path="/api/v1/oauth/device/decision",tag="Applications",request_body=DeviceDecision,responses(
    (status=200,body=crate::api::OkResp,description="Decision recorded"),
    (status=400,body=ApiErrorBody,description="Invalid code or permissions"),
    (status=401,body=ApiErrorBody,description="Sign in or confirm your account"),
    (status=404,body=ApiErrorBody,description="The issuer is unavailable"),
    (status=409,body=ApiErrorBody,description="Application limit reached"),
    (status=429,body=ApiErrorBody,description="Too many incorrect codes")
),security(("bearer"=[])))]
pub(crate) async fn decide_device(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Peer(peer): Peer,
    headers: HeaderMap,
    Json(body): Json<DeviceDecision>,
) -> Result<Private<crate::api::OkResp>, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let addr = client::address(&state, peer, &headers);
    let review = Review::load(&state, &session, addr, &body.user_code, &issuer).await?;
    let approved = body.decision.approve;
    let (selection, two, webhook) = if approved {
        approve(&state, &session, &review, body.decision).await?
    } else {
        (None, false, None)
    };
    let sealer = Sealer::of(&state.db).await.map_err(ApiError::internal)?;
    let mut tx = db::begin_write(&state.db).await?;
    sessions::hold_owner(&mut tx, &state, &session).await?;
    if let Some(client) = &review.client {
        applications::lock(&mut tx, &client.id).await?;
        Client::find(&mut tx, &client.id)
            .await?
            .filter(|c| review.request.live(c))
            .ok_or_else(unknown)?;
    }
    let now = state.clock.unix();
    // Lock and re-read after step-up. A simultaneous poll may have raised the interval.
    let record: Vec<u8> = sqlx::query_scalar(
        "UPDATE auth_pending SET lookup=NULL WHERE id=$1 AND uid=0 AND kind='device'
         AND lookup IS NOT NULL AND expires_at>$2 RETURNING data_sealed",
    )
    .bind(&review.id)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(unknown)?;
    let mut data = Request::open(&state, &mut tx, &review.id, 0, record).await?;
    let auth = requests::authentication(&mut tx, &session).await?;
    let uid = session.user.uid;
    data.decision = if !approved {
        Decision::Denied
    } else if let (Some(client), Some(selection)) = (&review.client, selection) {
        requests::validate_servers(&mut tx, &session.user, &selection).await?;
        let previous = grants::previous(&mut tx, uid, client, now).await?;
        let grant_id = grants::store(&mut tx, uid, None, client, &selection, previous, now).await?;
        Decision::Application(Box::new(Code {
            encrypted_device: None,
            grant_id,
            uid,
            client_id: client.id.clone(),
            rev: client.rev,
            issuer,
            redirect: String::new(),
            challenge: String::new(),
            scopes: selection.scopes,
            nonce: None,
            sid: crate::identity::random_id(),
            session_id: auth.session_id,
            auth_time: auth.auth_time,
            amr: auth.amr.split(',').map(str::to_owned).collect(),
            webhook,
        }))
    } else if review.client.is_none() {
        let amr = auth
            .amr
            .split(',')
            .filter(|s| two || *s != "mfa")
            .collect::<Vec<_>>()
            .join(",");
        Decision::Session {
            session_id: auth.session_id,
            amr,
        }
    } else {
        return Err(unknown());
    };
    sqlx::query("UPDATE auth_pending SET uid=$1,data_sealed=$2 WHERE id=$3")
        .bind(uid)
        .bind(data.seal(&sealer, &review.id, uid)?)
        .bind(&review.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if approved && review.client.is_some() {
        crate::api::grants::changed(&state, &session.user.username);
    }
    Ok(private(crate::api::ok().0))
}
