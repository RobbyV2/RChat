use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use serde::Deserialize;
use utoipa::ToSchema;

use rchat_identity::signin::{self, Proof, USED_TEXT, amr_of, reauth_ok};

use crate::api::access::Login;
use crate::api::auth::{note_change_failure, session_key, throttle_change, verify_password};
use crate::api::two_factor::{AccountCode, Checked, check_code};
use crate::api::{ApiError, bearer_token, unauthorized};
use crate::db::{Db, User};
use crate::state::AppState;

pub const NONCE_TTL_SECS: i64 = 300;
pub const FRESH_SESSION_SECS: i64 = 900;
pub const RECOVER: &str = "recover";

const FRESH_SESSION_SKEW_SECS: i64 = 60;

const PHRASE_TAG: &[u8] = b"rchat-recovery1";

pub(super) const ONE_WAY: &str =
    "Confirm with exactly one of password, words, phrase, fresh_session or idp";
/// Two proofs of one kind, or a pair the change does not take.
pub(crate) const SAME_KIND: &str = "Use your authenticator app or your password with this";
/// A single proof from an account with authenticator codes.
pub(crate) const CODE_NEEDED: &str = "Enter the code from your authenticator app";
/// A code or recovery code from an account without authenticator codes.
pub(crate) const CODES_OFF: &str = "Authenticator codes are off";
pub(crate) const WRONG_CODE: &str = "Wrong code";

/// A signed-in request: the account, the request's bearer token and when that session was
/// created.
#[derive(Clone)]
pub struct Session {
    pub user: User,
    pub token: String,
    pub created_at: i64,
}

/// The `Session` of a request, with the lookup and errors of `Authed`.
pub struct AuthedSession(pub Session);

/// Signed-in account setup and ending other sessions. Only these handlers accept a
/// session with overdue protections.
pub(crate) struct SetupSession(pub Session);

impl FromRequestParts<AppState> for SetupSession {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let caller = super::bearer_caller(parts, state)
            .await?
            .ok_or_else(unauthorized)?;
        let token = bearer_token(&parts.headers).ok_or_else(unauthorized)?;
        Ok(Self(Session {
            user: caller.user,
            token: token.to_string(),
            created_at: caller.session_created_at,
        }))
    }
}

impl FromRequestParts<AppState> for AuthedSession {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let SetupSession(session) = SetupSession::from_request_parts(parts, state).await?;
        super::two_factor::requirements::check_session(
            state,
            &session.user,
            &crate::db::secret_key(&session.token),
        )
        .await?;
        Ok(Self(session))
    }
}

/// How a signed-in user confirms a sensitive change. `Password` holds a text password or the
/// account's words joined by single spaces.
pub enum ReAuth {
    Password(crate::secret::Secret),
    Phrase {
        nonce: String,
        sig: String,
    },
    FreshSession,
    FreshIdp {
        provider: String,
        code: String,
    },
    /// Two proofs, for an account with authenticator codes.
    Two(Box<Two>),
}

/// Two proofs of different kinds.
pub struct Two {
    first: Given,
    second: Given,
}

/// One proof given with another.
pub enum Given {
    Password(crate::secret::Secret),
    Phrase { nonce: String, sig: String },
    Idp { provider: String, code: String },
    Code(String),
    RecoveryCode(String),
}

impl Given {
    fn proof(&self) -> Proof {
        match self {
            Given::Password(_) => Proof::Pwd,
            Given::Phrase { nonce: _, sig: _ } => Proof::Phrase,
            Given::Idp {
                provider: _,
                code: _,
            } => Proof::Sso,
            Given::Code(_) => Proof::Totp,
            Given::RecoveryCode(_) => Proof::RecoveryCode,
        }
    }

    /// The proof a single confirmation checks, or the code this is.
    fn single(self) -> Result<ReAuth, AccountCode> {
        match self {
            Given::Password(secret) => Ok(ReAuth::Password(secret)),
            Given::Phrase { nonce, sig } => Ok(ReAuth::Phrase { nonce, sig }),
            Given::Idp { provider, code } => Ok(ReAuth::FreshIdp { provider, code }),
            Given::Code(code) => Err(AccountCode::Totp(code)),
            Given::RecoveryCode(code) => Err(AccountCode::Recovery(code)),
        }
    }
}

/// A backup phrase signature over a recovery challenge.
#[derive(Deserialize, ToSchema)]
pub struct PhraseProof {
    /// The nonce from `POST /api/v1/auth/recovery/challenge` for this account.
    pub nonce: String,
    /// The Ed25519 signature by the account key of the backup phrase over the challenge, as
    /// base64url without padding (86 characters).
    pub sig: String,
}

/// A fresh sign-in with an identity provider.
#[derive(Deserialize, ToSchema)]
pub struct IdpCode {
    /// The provider's id.
    pub provider: String,
    /// The one-time RChat code delivered to `/sso` after the provider confirms the user.
    pub code: String,
}

/// How you confirm a sensitive change. With an authenticator enabled, combine two different kinds of proof.
#[derive(Deserialize, ToSchema)]
pub struct ReAuthBody {
    /// The account's text password.
    #[schema(value_type = Option<String>)]
    password: Option<crate::secret::Secret>,
    /// The account's 7 words, in order (case-insensitive).
    words: Option<Vec<String>>,
    /// A backup phrase signature over a fresh challenge. The change says which purpose and
    /// context it signs.
    phrase: Option<PhraseProof>,
    /// `true` to confirm with this session alone. No change accepts it: it answers 401
    /// `Confirm with your password`.
    fresh_session: Option<bool>,
    /// A single-use code from a fresh sign-in with the linked provider.
    idp: Option<IdpCode>,
    /// The code the authenticator app shows now. With authenticator codes on, every change takes
    /// two kinds of proof: give it with one of the fields above, or with `recovery_code`.
    code: Option<String>,
    /// One unused recovery code, as the second kind of proof.
    recovery_code: Option<String>,
}

impl ReAuthBody {
    /// The one proof this body gives after the password: a code, a recovery code or a phrase.
    pub(crate) fn after_password(self) -> Result<Given, ApiError> {
        let ReAuthBody {
            password,
            words,
            phrase,
            fresh_session,
            idp,
            code,
            recovery_code,
        } = self;
        match (
            password,
            words,
            phrase,
            fresh_session.unwrap_or(false),
            idp,
            code,
            recovery_code,
        ) {
            (None, None, None, false, None, Some(code), None) => Ok(Given::Code(code)),
            (None, None, None, false, None, None, Some(code)) => Ok(Given::RecoveryCode(code)),
            (None, None, Some(PhraseProof { nonce, sig }), false, None, None, None) => {
                Ok(Given::Phrase { nonce, sig })
            }
            _ => Err(ApiError::invalid(SAME_KIND, "code")),
        }
    }
}

impl TryFrom<ReAuthBody> for ReAuth {
    type Error = ApiError;

    fn try_from(body: ReAuthBody) -> Result<ReAuth, ApiError> {
        let ReAuthBody {
            password,
            words,
            phrase,
            fresh_session,
            idp,
            code,
            recovery_code,
        } = body;
        let typed = match (password, words) {
            (Some(password), None) => Some(Given::Password(password)),
            (None, Some(words)) => Some(Given::Password(
                words
                    .iter()
                    .map(|w| w.to_lowercase())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .into(),
            )),
            (None, None) => None,
            (Some(_), Some(_)) => return Err(ApiError::invalid(ONE_WAY, "reauth")),
        };
        let given: Vec<Given> = [
            typed,
            phrase.map(|PhraseProof { nonce, sig }| Given::Phrase { nonce, sig }),
            idp.map(|IdpCode { provider, code }| Given::Idp { provider, code }),
            code.map(Given::Code),
            recovery_code.map(Given::RecoveryCode),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut given = given.into_iter();
        match (
            fresh_session.unwrap_or(false),
            given.next(),
            given.next(),
            given.next(),
        ) {
            (true, None, None, None) => Ok(ReAuth::FreshSession),
            (false, Some(one), None, None) => one
                .single()
                .map_err(|_| ApiError::invalid(SAME_KIND, "code")),
            (false, Some(first), Some(second), None) => {
                Ok(ReAuth::Two(Box::new(Two { first, second })))
            }
            _ => Err(ApiError::invalid(ONE_WAY, "reauth")),
        }
    }
}

/// What a re-auth confirms. A phrase signature covers its name and its context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Purpose {
    SetPhrase {
        key: String,
    },
    RemovePhrase,
    LinkIdp {
        provider: String,
    },
    /// Removing a linked provider.
    UnlinkIdp {
        provider: String,
    },
    SetPassword,
    P2pData {
        ik: String,
    },
    StaffView {
        channel: String,
    },
    DeleteAccount,
    SignOutSessions {
        target: String,
    },
    /// Stop holding a local copy, bound to its immutable room id.
    FedRoomStop {
        target: String,
    },
    /// Authorize sharing a server with a specific partner.
    ServerShare {
        target: String,
    },
    /// An address change or ownership check, bound to the reviewed domain and action.
    Domains {
        target: String,
    },
    /// Changing site administration, bound to the target account number.
    SiteAdmins {
        target: String,
    },
    /// The canonical instance host, a newline and the exact key thumbprint.
    FedTrust {
        key: String,
    },
    FedDistrust {
        key: String,
    },
    /// Resetting the authenticator for another account (lowercase username).
    AdminResetTwoFactor {
        target: String,
    },
    /// Extending a setup deadline (lowercase username, key and deadline).
    AdminMoreTime {
        extension: String,
    },
    /// Encrypting or decrypting the stored messages of a place: `seal:<place>` or
    /// `unseal:<place>`, the place `s:<server>`, `d:<dm id>` or `*`.
    SealData {
        job: String,
    },
    /// Turning a site encryption switch on or off: `required:<on|off>`, `copies:<on|off>` or
    /// `server:<server>:<on|off>`.
    SealSetting {
        setting: String,
    },
    /// Saying a copy of the key file is kept somewhere safe.
    KeysSaved,
    /// Rotating data keys.
    RotateKeys,
    /// Approving an encryption device: `<device id>:<signature_pub>`.
    ApproveDevice {
        device: String,
    },
    /// Revoking an encryption device of the account.
    RevokeDevice {
        device: String,
    },
    /// Setting or replacing the account's encryption identity key (its public key).
    RotateE2eeIdentity {
        key: String,
    },
    /// Setting the key the encryption key backup is sealed to (its public key).
    SetE2eeBackup {
        key: String,
    },
    /// Deleting the encryption key backup.
    DeleteE2eeBackup,
    /// Setting up authenticator codes.
    TotpOn,
    /// Turning authenticator codes off.
    TotpOff,
    /// Replacing the recovery codes.
    NewRecoveryCodes,
    /// Creating, changing or rotating a personal token.
    PersonalToken,
    /// Issuing or revoking a confidential application's credential.
    ApplicationSecret {
        id: String,
    },
    /// Confirming a new first-party session on another device.
    ApproveDeviceSignIn {
        code: String,
    },
    /// Confirming the application named by a pending sign-in request.
    ApplicationConsent {
        id: String,
    },
    /// Changing the password, after the current one.
    PasswordChange,
}

impl Purpose {
    pub fn as_str(&self) -> &'static str {
        match self {
            Purpose::SetPhrase { .. } => "set",
            Purpose::RemovePhrase => "remove",
            Purpose::LinkIdp { .. } => "link_idp",
            Purpose::UnlinkIdp { .. } => "unlink_idp",
            Purpose::SetPassword => "set_password",
            Purpose::P2pData { .. } => "p2p-data",
            Purpose::StaffView { .. } => "staff_view",
            Purpose::DeleteAccount => "delete_account",
            Purpose::SignOutSessions { .. } => "sign_out_sessions",
            Purpose::ServerShare { .. } => "server_share",
            Purpose::FedRoomStop { .. } => "fed_room_stop",
            Purpose::Domains { .. } => "domains",
            Purpose::SiteAdmins { .. } => "site_admins",
            Purpose::FedTrust { .. } => "fed_trust",
            Purpose::FedDistrust { .. } => "fed_distrust",
            Purpose::AdminResetTwoFactor { .. } => "admin_two_factor",
            Purpose::AdminMoreTime { .. } => "admin_more_time",
            Purpose::SealData { .. } => "seal-data",
            Purpose::SealSetting { .. } => "seal-setting",
            Purpose::KeysSaved => "keys-saved",
            Purpose::RotateKeys => "rotate-keys",
            Purpose::ApproveDevice { .. } => "approve_device",
            Purpose::RevokeDevice { .. } => "revoke_device",
            Purpose::RotateE2eeIdentity { .. } => "rotate_e2ee_identity",
            Purpose::SetE2eeBackup { .. } => "set_e2ee_backup",
            Purpose::DeleteE2eeBackup => "delete_e2ee_backup",
            Purpose::TotpOn => "totp_on",
            Purpose::TotpOff => "totp_off",
            Purpose::NewRecoveryCodes => "recovery_codes",
            Purpose::PersonalToken => "personal_token",
            Purpose::ApplicationSecret { .. } => "application_secret",
            Purpose::ApproveDeviceSignIn { .. } => "approve_device_sign_in",
            Purpose::ApplicationConsent { .. } => "application_consent",
            Purpose::PasswordChange => "password_change",
        }
    }

    pub fn context(&self) -> &str {
        match self {
            Purpose::SetPhrase { key } => key,
            Purpose::FedTrust { key } | Purpose::FedDistrust { key } => key,
            Purpose::RemovePhrase
            | Purpose::SetPassword
            | Purpose::DeleteAccount
            | Purpose::KeysSaved
            | Purpose::RotateKeys
            | Purpose::DeleteE2eeBackup
            | Purpose::TotpOn
            | Purpose::TotpOff
            | Purpose::NewRecoveryCodes
            | Purpose::PersonalToken
            | Purpose::PasswordChange => "",
            Purpose::FedRoomStop { target }
            | Purpose::ServerShare { target }
            | Purpose::Domains { target }
            | Purpose::SiteAdmins { target }
            | Purpose::SignOutSessions { target }
            | Purpose::AdminResetTwoFactor { target } => target,
            Purpose::ApproveDeviceSignIn { code } => code,
            Purpose::ApplicationSecret { id } | Purpose::ApplicationConsent { id } => id,
            Purpose::AdminMoreTime { extension } => extension,
            Purpose::LinkIdp { provider } | Purpose::UnlinkIdp { provider } => provider,
            Purpose::P2pData { ik } => ik,
            Purpose::StaffView { channel } => channel,
            Purpose::SealData { job } => job,
            Purpose::SealSetting { setting } => setting,
            Purpose::ApproveDevice { device } | Purpose::RevokeDevice { device } => device,
            Purpose::RotateE2eeIdentity { key } | Purpose::SetE2eeBackup { key } => key,
        }
    }

    pub fn fresh_session_ok(&self, _user: &User) -> bool {
        match self {
            Purpose::SetPhrase { .. }
            | Purpose::RemovePhrase
            | Purpose::P2pData { .. }
            | Purpose::SealData { .. }
            | Purpose::SealSetting { .. }
            | Purpose::KeysSaved
            | Purpose::RotateKeys
            | Purpose::LinkIdp { .. }
            | Purpose::UnlinkIdp { .. }
            | Purpose::StaffView { .. }
            | Purpose::DeleteAccount
            | Purpose::ServerShare { .. }
            | Purpose::FedRoomStop { .. }
            | Purpose::Domains { .. }
            | Purpose::SiteAdmins { .. }
            | Purpose::FedTrust { .. }
            | Purpose::FedDistrust { .. }
            | Purpose::AdminResetTwoFactor { .. }
            | Purpose::AdminMoreTime { .. }
            | Purpose::SignOutSessions { .. }
            | Purpose::SetPassword
            | Purpose::ApproveDevice { .. }
            | Purpose::SetE2eeBackup { .. }
            | Purpose::TotpOn
            | Purpose::TotpOff
            | Purpose::NewRecoveryCodes
            | Purpose::ApplicationSecret { .. }
            | Purpose::ApproveDeviceSignIn { .. }
            | Purpose::ApplicationConsent { .. }
            | Purpose::PersonalToken
            | Purpose::PasswordChange => false,
            Purpose::RevokeDevice { .. }
            | Purpose::RotateE2eeIdentity { .. }
            | Purpose::DeleteE2eeBackup => true,
        }
    }

    /// Only a backup phrase proves it: what it confirms is held by whoever has the phrase.
    pub fn phrase_only(&self) -> bool {
        match self {
            Purpose::ApproveDevice { .. } | Purpose::SetE2eeBackup { .. } => true,
            Purpose::SetPhrase { .. }
            | Purpose::RemovePhrase
            | Purpose::LinkIdp { .. }
            | Purpose::UnlinkIdp { .. }
            | Purpose::SetPassword
            | Purpose::P2pData { .. }
            | Purpose::StaffView { .. }
            | Purpose::DeleteAccount
            | Purpose::ServerShare { .. }
            | Purpose::FedRoomStop { .. }
            | Purpose::Domains { .. }
            | Purpose::SiteAdmins { .. }
            | Purpose::FedTrust { .. }
            | Purpose::FedDistrust { .. }
            | Purpose::AdminResetTwoFactor { .. }
            | Purpose::AdminMoreTime { .. }
            | Purpose::SignOutSessions { .. }
            | Purpose::SealData { .. }
            | Purpose::SealSetting { .. }
            | Purpose::KeysSaved
            | Purpose::RotateKeys
            | Purpose::RevokeDevice { .. }
            | Purpose::RotateE2eeIdentity { .. }
            | Purpose::DeleteE2eeBackup
            | Purpose::TotpOn
            | Purpose::TotpOff
            | Purpose::NewRecoveryCodes
            | Purpose::ApplicationSecret { .. }
            | Purpose::ApproveDeviceSignIn { .. }
            | Purpose::ApplicationConsent { .. }
            | Purpose::PersonalToken
            | Purpose::PasswordChange => false,
        }
    }

    /// The purpose as the shared sign-in rules know it.
    fn identity(&self) -> signin::Purpose {
        match self {
            Purpose::SetPhrase { .. } => signin::Purpose::SetPhrase,
            Purpose::RemovePhrase => signin::Purpose::RemovePhrase,
            Purpose::LinkIdp { .. } => signin::Purpose::LinkIdp,
            Purpose::SetPassword => signin::Purpose::SetPassword,
            Purpose::TotpOn => signin::Purpose::TotpOn,
            Purpose::TotpOff => signin::Purpose::TotpOff,
            Purpose::NewRecoveryCodes => signin::Purpose::NewRecoveryCodes,
            Purpose::ApplicationSecret { .. } => signin::Purpose::ApplicationSecret,
            Purpose::ApproveDeviceSignIn { .. } => signin::Purpose::ApproveDeviceSignIn,
            Purpose::ApplicationConsent { .. } => signin::Purpose::ApplicationConsentStrong,
            Purpose::PersonalToken => signin::Purpose::PersonalToken,
            Purpose::PasswordChange => signin::Purpose::PasswordChange,
            Purpose::Domains { .. }
            | Purpose::ServerShare { .. }
            | Purpose::SiteAdmins { .. }
            | Purpose::FedRoomStop { .. } => signin::Purpose::SiteAdmins,
            Purpose::FedTrust { .. } | Purpose::FedDistrust { .. } => signin::Purpose::Ordinary,
            Purpose::AdminResetTwoFactor { .. } => signin::Purpose::AdminResetTwoFactor,
            Purpose::UnlinkIdp { .. }
            | Purpose::P2pData { .. }
            | Purpose::StaffView { .. }
            | Purpose::DeleteAccount
            | Purpose::AdminMoreTime { .. }
            | Purpose::SignOutSessions { .. }
            | Purpose::SealData { .. }
            | Purpose::SealSetting { .. }
            | Purpose::KeysSaved
            | Purpose::RotateKeys
            | Purpose::ApproveDevice { .. }
            | Purpose::RevokeDevice { .. }
            | Purpose::RotateE2eeIdentity { .. }
            | Purpose::SetE2eeBackup { .. }
            | Purpose::DeleteE2eeBackup => signin::Purpose::Ordinary,
        }
    }
}

/// The answer to a confirmation with a temporary password, or with a session it opened: the
/// person who issued it knows it too.
pub(crate) const CHANGE_TEMPORARY: &str = "Change your temporary password first";

fn refused(why: Login) -> ApiError {
    crate::api::access::refused_login(why)
}

async fn counted(state: &AppState, pace: &str, why: Login) -> Result<(), ApiError> {
    note_change_failure(&state.db, pace).await?;
    Err(refused(why))
}

pub async fn check(
    state: &AppState,
    session: &Session,
    reauth: ReAuth,
    purpose: Purpose,
) -> Result<(), ApiError> {
    check_at(state, session, reauth, purpose, state.clock.unix()).await
}

pub(crate) async fn check_at(
    state: &AppState,
    session: &Session,
    reauth: ReAuth,
    purpose: Purpose,
    t: i64,
) -> Result<(), ApiError> {
    match reauth {
        ReAuth::Two(two) => check_two(state, session, *two, purpose, t).await,
        single if session.user.totp_at.is_some() => {
            drop(single);
            Err(ApiError::invalid_at(
                axum::http::StatusCode::UNAUTHORIZED,
                CODE_NEEDED,
                "code",
            ))
        }
        single if matches!(purpose, Purpose::ApplicationConsent { .. }) => {
            // An interactive prompt=login or max_age challenge updates the
            // proof and time the provider reports in the resulting ID token.
            let proof = match &single {
                ReAuth::Password(_) => Proof::Pwd,
                ReAuth::Phrase { .. } => Proof::Phrase,
                ReAuth::FreshIdp { .. } => Proof::Sso,
                ReAuth::FreshSession | ReAuth::Two(_) => {
                    return Err(refused(Login::ConfirmWithPassword));
                }
            };
            check_single(state, session, single, purpose, t).await?;
            fresh_sign_in(state, session, &[proof], t).await
        }
        single => check_single(state, session, single, purpose, t).await,
    }
}

/// Two proofs: each checked, and together of two kinds the change takes. The session then
/// counts as freshly signed in with both.
async fn check_two(
    state: &AppState,
    session: &Session,
    two: Two,
    purpose: Purpose,
    t: i64,
) -> Result<(), ApiError> {
    if session.user.totp_at.is_none() {
        return Err(ApiError::invalid(CODES_OFF, "code"));
    }
    let Two { first, second } = two;
    let proofs = [first.proof(), second.proof()];
    let set_password = purpose == Purpose::SetPassword
        && !proofs
            .iter()
            .any(|p| matches!(p, Proof::Phrase | Proof::Sso));
    if !reauth_ok(true, purpose.identity(), &proofs, None)
        || (purpose.phrase_only() && !proofs.contains(&Proof::Phrase))
        || set_password
    {
        return Err(ApiError::invalid(SAME_KIND, "code"));
    }
    let mut codes = Vec::new();
    let mut paced = false;
    for given in [first, second] {
        match given.single() {
            Ok(single) => {
                let uses_pace = matches!(single, ReAuth::Password(_) | ReAuth::Phrase { .. });
                check_single_paced(state, session, single, purpose.clone(), t, paced).await?;
                paced |= uses_pace;
            }
            Err(code) => codes.push(code),
        }
    }
    let pace = session_key(&session.token);
    if !paced {
        throttle_change(&state.db, &pace, t).await?;
    }
    for code in codes {
        codes_checked(state, session, &pace, code, t).await?;
    }
    fresh_sign_in(state, session, &proofs, t).await
}

/// After the right current password: the second proof of a password change.
pub(crate) async fn check_after_password(
    state: &AppState,
    session: &Session,
    second: Given,
    t: i64,
) -> Result<(), ApiError> {
    let proofs = [Proof::Pwd, second.proof()];
    if !reauth_ok(true, signin::Purpose::PasswordChange, &proofs, None) {
        return Err(ApiError::invalid(SAME_KIND, "code"));
    }
    let pace = session_key(&session.token);
    match second.single() {
        Ok(phrase) => {
            check_single_paced(state, session, phrase, Purpose::PasswordChange, t, true).await?
        }
        Err(code) => codes_checked(state, session, &pace, code, t).await?,
    }
    fresh_sign_in(state, session, &proofs, t).await
}

async fn codes_checked(
    state: &AppState,
    session: &Session,
    pace: &str,
    code: AccountCode,
    t: i64,
) -> Result<(), ApiError> {
    let recovery = matches!(code, AccountCode::Recovery(_));
    match check_code(state, session.user.uid, &code, t).await? {
        Checked::Accepted if recovery => {
            let left: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM recovery_codes WHERE uid = $1 AND used_at IS NULL",
            )
            .bind(session.user.uid)
            .fetch_one(&state.db)
            .await?;
            crate::api::two_factor::notices::tell(
                state,
                &session.user.username,
                crate::api::two_factor::notices::Security::RecoveryCodeUsed { left },
            )
            .await
        }
        Checked::Accepted => Ok(()),
        Checked::Used => Err(ApiError::invalid_at(
            axum::http::StatusCode::UNAUTHORIZED,
            USED_TEXT,
            "code",
        )),
        Checked::Wrong => {
            note_change_failure(&state.db, pace).await?;
            Err(ApiError::invalid_at(
                axum::http::StatusCode::UNAUTHORIZED,
                WRONG_CODE,
                "code",
            ))
        }
    }
}

/// Marks the session as signed in again with `proofs` at `t`.
async fn fresh_sign_in(
    state: &AppState,
    session: &Session,
    proofs: &[Proof],
    t: i64,
) -> Result<(), ApiError> {
    // This proof was checked locally. A provider that supplied MFA at sign-in
    // no longer accounts for the session's most recent authentication.
    sqlx::query(
        "UPDATE tokens SET auth_time = $1, amr = $2, sso_two_factor = NULL WHERE token = $3",
    )
    .bind(t)
    .bind(amr_of(proofs, None).join(","))
    .bind(crate::db::secret_key(&session.token))
    .execute(&state.db)
    .await?;
    Ok(())
}

async fn check_single(
    state: &AppState,
    session: &Session,
    reauth: ReAuth,
    purpose: Purpose,
    t: i64,
) -> Result<(), ApiError> {
    check_single_paced(state, session, reauth, purpose, t, false).await
}

/// `check_single`; `paced` when the caller already took this session's pace for the request.
async fn check_single_paced(
    state: &AppState,
    session: &Session,
    reauth: ReAuth,
    purpose: Purpose,
    t: i64,
    paced: bool,
) -> Result<(), ApiError> {
    let Session {
        user,
        token,
        created_at,
    } = session;
    if purpose == Purpose::SetPassword
        && matches!(reauth, ReAuth::Password(_) | ReAuth::FreshSession)
    {
        return Err(refused(Login::ConfirmWithProviderOrPhrase));
    }
    let known_to_others = match reauth {
        ReAuth::Two(_) => return Err(ApiError::invalid(ONE_WAY, "reauth")),
        ReAuth::Password(_) | ReAuth::FreshSession => user.temp.is_some(),
        ReAuth::Phrase { nonce: _, sig: _ }
        | ReAuth::FreshIdp {
            provider: _,
            code: _,
        } => false,
    };
    if known_to_others {
        return Err(refused(Login::ChangeTemporary));
    }
    if purpose.phrase_only() && !matches!(reauth, ReAuth::Phrase { nonce: _, sig: _ }) {
        let pace = session_key(token);
        if !paced {
            throttle_change(&state.db, &pace, t).await?;
        }
        return counted(state, &pace, Login::WrongPhrase).await;
    }
    match reauth {
        ReAuth::Password(secret) => {
            let pace = session_key(token);
            if !paced {
                throttle_change(&state.db, &pace, t).await?;
            }
            let secret = secret.into_inner();
            let secret = match user.password_kind.as_str() {
                "words" => secret
                    .split_whitespace()
                    .map(str::to_lowercase)
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => secret,
            };
            match verify_password(&secret, &user.password_hash).await {
                true => Ok(()),
                false => counted(state, &pace, Login::WrongPassword).await,
            }
        }
        ReAuth::Phrase { nonce, sig } => {
            let pace = session_key(token);
            if !paced {
                throttle_change(&state.db, &pace, t).await?;
            }
            let fresh = take_nonce(&state.db, &user.username, &nonce, t).await?;
            let signed = user.recovery_pub.as_deref().is_some_and(|key| {
                phrase_sig_ok(
                    key,
                    purpose.as_str(),
                    &user.username,
                    &nonce,
                    purpose.context(),
                    &sig,
                )
            });
            match fresh && signed {
                true => Ok(()),
                false => counted(state, &pace, Login::WrongPhrase).await,
            }
        }
        ReAuth::FreshSession => match purpose.fresh_session_ok(user) && fresh_at(*created_at, t) {
            true => Ok(()),
            false => Err(refused(Login::ConfirmWithPassword)),
        },
        ReAuth::FreshIdp { provider, code } => {
            crate::sso::flow::verify_fresh(state, session, &provider, &code).await
        }
        ReAuth::Two(_) => Err(ApiError::invalid(ONE_WAY, "reauth")),
    }
}

/// Whether a session created at `created_at` is young enough at `t` to confirm on its own.
fn fresh_at(created_at: i64, t: i64) -> bool {
    (-FRESH_SESSION_SKEW_SECS..FRESH_SESSION_SECS).contains(&(t - created_at))
}

/// What a backup phrase signs: `rchat-recovery1`, then the purpose, the lowercase username, the
/// nonce and the context, each after a zero byte.
pub fn phrase_message(purpose: &str, username: &str, nonce: &str, context: &str) -> Vec<u8> {
    [
        PHRASE_TAG,
        b"\0",
        purpose.as_bytes(),
        b"\0",
        username.to_lowercase().as_bytes(),
        b"\0",
        nonce.as_bytes(),
        b"\0",
        context.as_bytes(),
    ]
    .concat()
}

#[cfg(test)]
thread_local! {
    static PHRASE_CHECKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn phrase_checks() -> u64 {
    PHRASE_CHECKS.with(|c| c.get())
}

/// Whether `sig` (base64url) is a signature by the recovery key `key` (base64url Ed25519) over
/// `phrase_message`.
pub fn phrase_sig_ok(
    key: &str,
    purpose: &str,
    username: &str,
    nonce: &str,
    context: &str,
    sig: &str,
) -> bool {
    crate::identity::p2p_key(key).is_some_and(|key| {
        #[cfg(test)]
        PHRASE_CHECKS.with(|c| c.set(c.get() + 1));
        crate::identity::sig_ok(
            &key,
            &phrase_message(purpose, username, nonce, context),
            sig,
        )
    })
}

/// A new single-use challenge nonce for `username`, valid for `NONCE_TTL_SECS` from `t`.
pub async fn issue_nonce(db: &Db, username: &str, t: i64) -> Result<String, ApiError> {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let nonce = URL_SAFE_NO_PAD.encode(bytes);
    crate::db::accounts::add_challenge(db, &nonce, &username.to_lowercase(), t + NONCE_TTL_SECS)
        .await?;
    Ok(nonce)
}

/// Uses up `nonce`: true once, when it was issued for `username` and has not expired at `t`.
pub async fn take_nonce(db: &Db, username: &str, nonce: &str, t: i64) -> Result<bool, ApiError> {
    take_nonce_on(&mut *db.acquire().await?, username, nonce, t).await
}

/// `take_nonce` on `conn`, for a caller inside a transaction.
pub(crate) async fn take_nonce_on(
    conn: &mut sqlx::AnyConnection,
    username: &str,
    nonce: &str,
    t: i64,
) -> Result<bool, ApiError> {
    let issued = nonce.len() == 43
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !issued || username.contains('\0') {
        return Ok(false);
    }
    let taken =
        crate::db::accounts::take_challenge(&mut *conn, nonce, &username.to_lowercase(), t).await?;
    Ok(taken == 1)
}

#[cfg(test)]
mod tests {
    use axum::Json;
    use axum::extract::{FromRequestParts, State};
    use axum::http::{Request, StatusCode, header};
    use serde_json::json;
    use sqlx::Row;

    use super::*;
    use crate::api::auth::{RegisterReq, hash_password, register, session_key};
    use crate::api::test_util::{PHRASE_KEY as KEY, done, phrase_sign as sign, temp_state};
    use crate::db::{get_user, secret_key};

    const RECOVER_SIG: &str =
        "cJyitejzn10C9qYWcUrbSYk5kY-uICu9vkDIcm939uiM9hjQMj2l8Xjteb0SSBZKUN6rmMSvvx8c74T6ZoApBA";
    const SET_SIG: &str =
        "dbdLi9psy37fHJAkwh-ERVnJcRa3WnjT7jKyc_ilbjBTYDfYvn6ojQmLoAm3HdxXx_1cHNZHLL9QPdpuF8N0BA";
    const NEW_KEY: &str = "2Rd0E35G1_IAGOrmcRFbBetgSdlSqRK04n1s5rgrekE";
    const T: i64 = 20_000 * 86400 + 3600;

    async fn add_user(state: &AppState, name: &str, kind: &str, secret: &str, key: Option<&str>) {
        let hash = hash_password(secret).await.expect("hash");
        crate::db::NewUser::plain(name)
            .hash(&hash)
            .kind(kind)
            .at(1)
            .add_recoverable(&state.db, key, key.map(|_| 2i64))
            .await;
    }

    async fn session(state: &AppState, name: &str, token: &str, created_at: i64) -> Session {
        let user = get_user(&state.db, name)
            .await
            .expect("load user")
            .expect("user exists");
        Session {
            user,
            token: token.to_string(),
            created_at,
        }
    }

    fn denied(result: Result<(), ApiError>) -> (StatusCode, String) {
        let ApiError(code, msg, _) = result.expect_err("denied");
        (code, msg)
    }

    fn refusal(code: StatusCode, msg: &str) -> (StatusCode, String) {
        (code, msg.to_string())
    }

    async fn failures(state: &AppState, token: &str) -> i64 {
        sqlx::query("SELECT failures FROM change_attempts WHERE session = $1")
            .bind(session_key(token))
            .fetch_optional(&state.db)
            .await
            .expect("failures")
            .map(|r| r.try_get(0).expect("failures"))
            .unwrap_or(0)
    }

    #[test]
    fn the_signature_vector_verifies() {
        let nonce = "A".repeat(43);
        assert!(phrase_sig_ok(
            KEY,
            "recover",
            "alice",
            &nonce,
            "",
            RECOVER_SIG
        ));
        assert!(phrase_sig_ok(KEY, "set", "alice", &nonce, NEW_KEY, SET_SIG));
        assert!(!phrase_sig_ok(
            KEY,
            "remove",
            "alice",
            &nonce,
            "",
            RECOVER_SIG
        ));
        assert!(!phrase_sig_ok(
            KEY,
            "recover",
            "bob",
            &nonce,
            "",
            RECOVER_SIG
        ));
        assert!(!phrase_sig_ok(
            KEY,
            "recover",
            "alice",
            &nonce,
            "x",
            RECOVER_SIG
        ));
        assert!(!phrase_sig_ok(
            KEY,
            "recover",
            "alice",
            &nonce,
            "",
            "not-base64"
        ));
        assert!(!phrase_sig_ok(
            NEW_KEY,
            "recover",
            "alice",
            &nonce,
            "",
            RECOVER_SIG
        ));
        assert!(!phrase_sig_ok(
            "not-a-key",
            "recover",
            "alice",
            &nonce,
            "",
            RECOVER_SIG
        ));
        assert_eq!(sign(RECOVER, "alice", &nonce, ""), RECOVER_SIG);
        assert_eq!(sign("set", "alice", &nonce, NEW_KEY), SET_SIG);
        assert_eq!(
            phrase_message("set", "alice", "n", "k"),
            b"rchat-recovery1\0set\0alice\0n\0k".to_vec()
        );
    }

    #[tokio::test]
    async fn a_nonce_works_once_for_its_account_until_it_expires() {
        let (state, path) = temp_state("reauth_nonce").await;
        let db = &state.db;
        let nonce = issue_nonce(db, "alice", T).await.expect("issue");
        assert_eq!(nonce.len(), 43);
        assert!(!take_nonce(db, "bob", &nonce, T).await.expect("take"));
        assert!(
            take_nonce(db, "alice", &nonce, T + 300)
                .await
                .expect("take")
        );
        assert!(
            !take_nonce(db, "alice", &nonce, T + 300)
                .await
                .expect("take"),
            "single use"
        );
        let late = issue_nonce(db, "alice", T).await.expect("issue");
        assert_ne!(late, nonce);
        assert!(
            !take_nonce(db, "alice", &late, T + 301).await.expect("take"),
            "expired"
        );
        for odd in [
            format!("{}!", "A".repeat(42)),
            "A".repeat(44),
            "A".repeat(42),
        ] {
            sqlx::query(
                "INSERT INTO recovery_challenges(nonce, username, expires_at) VALUES($1, 'alice', $2)",
            )
            .bind(&odd)
            .bind(T + 300)
            .execute(db)
            .await
            .expect("plant");
            assert!(
                !take_nonce(db, "alice", &odd, T).await.expect("take"),
                "{odd}"
            );
        }
        let planted = "A".repeat(43);
        sqlx::query(
            "INSERT INTO recovery_challenges(nonce, username, expires_at) VALUES($1, $2, $3)",
        )
        .bind(&planted)
        .bind("ali\0ce")
        .bind(T + 300)
        .execute(db)
        .await
        .expect("plant");
        let kept = || async {
            sqlx::query(
                "SELECT COUNT(*) FROM recovery_challenges WHERE nonce = $1 AND username = $2",
            )
            .bind(&planted)
            .bind("ali\0ce")
            .fetch_one(db)
            .await
            .expect("count")
            .try_get::<i64, _>(0)
            .expect("count value")
        };
        assert_eq!(kept().await, 1);
        assert!(!take_nonce(db, "ali\0ce", &planted, T).await.expect("take"));
        assert_eq!(kept().await, 1);
        done(state, path).await;
    }

    #[tokio::test]
    async fn check_by_password() {
        let (state, path) = temp_state("reauth_password").await;
        add_user(&state, "alice", "text", "Hunter 2", None).await;
        let words = "apple river stone cloud maple tiger ocean";
        add_user(&state, "wendy", "words", words, None).await;
        let alice = session(&state, "alice", "tok-alice", T).await;
        let wendy = session(&state, "wendy", "tok-wendy", T).await;
        let remove = || Purpose::RemovePhrase;
        check_at(
            &state,
            &alice,
            ReAuth::Password("Hunter 2".into()),
            remove(),
            T,
        )
        .await
        .expect("text password");
        let typed = "Apple  RIVER\tstone cloud maple tiger ocean";
        check_at(&state, &wendy, ReAuth::Password(typed.into()), remove(), T)
            .await
            .expect("words");
        assert_eq!(failures(&state, "tok-alice").await, 0);
        assert_eq!(
            denied(
                check_at(
                    &state,
                    &alice,
                    ReAuth::Password("hunter 2".into()),
                    remove(),
                    T + 3
                )
                .await
            ),
            refusal(StatusCode::UNAUTHORIZED, "Wrong password")
        );
        assert_eq!(failures(&state, "tok-alice").await, 1);
        assert_eq!(
            denied(
                check_at(
                    &state,
                    &alice,
                    ReAuth::Password("Hunter 2".into()),
                    remove(),
                    T + 5
                )
                .await
            )
            .0,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(failures(&state, "tok-alice").await, 1);
        assert_eq!(failures(&state, "tok-wendy").await, 0);
        done(state, path).await;
    }

    #[tokio::test]
    async fn check_by_phrase() {
        let (state, path) = temp_state("reauth_phrase").await;
        add_user(&state, "alice", "text", "pw", Some(KEY)).await;
        add_user(&state, "bob", "text", "pw", None).await;
        let alice = session(&state, "alice", "tok-alice", T).await;
        let wrong = refusal(StatusCode::UNAUTHORIZED, "Wrong backup phrase");
        let nonce = issue_nonce(&state.db, "alice", T).await.expect("nonce");
        let proof = || ReAuth::Phrase {
            nonce: nonce.clone(),
            sig: sign("remove", "alice", &nonce, ""),
        };
        check_at(&state, &alice, proof(), Purpose::RemovePhrase, T)
            .await
            .expect("phrase");
        assert_eq!(
            denied(check_at(&state, &alice, proof(), Purpose::RemovePhrase, T + 3).await),
            wrong,
            "replayed"
        );
        assert_eq!(failures(&state, "tok-alice").await, 1);
        let set = || Purpose::SetPhrase {
            key: NEW_KEY.to_string(),
        };
        let nonce = issue_nonce(&state.db, "alice", T).await.expect("nonce");
        let no_context = ReAuth::Phrase {
            nonce: nonce.clone(),
            sig: sign("set", "alice", &nonce, ""),
        };
        assert_eq!(
            denied(check_at(&state, &alice, no_context, set(), T + 6).await),
            wrong
        );
        let right = ReAuth::Phrase {
            nonce: nonce.clone(),
            sig: sign("set", "alice", &nonce, NEW_KEY),
        };
        assert_eq!(
            denied(check_at(&state, &alice, right, set(), T + 9).await),
            wrong,
            "a failed try uses up its nonce"
        );
        let nonce = issue_nonce(&state.db, "alice", T).await.expect("nonce");
        let late = ReAuth::Phrase {
            nonce: nonce.clone(),
            sig: sign("set", "alice", &nonce, NEW_KEY),
        };
        assert_eq!(
            denied(check_at(&state, &alice, late, set(), T + 301).await),
            wrong,
            "expired"
        );
        let nonce = issue_nonce(&state.db, "alice", T + 304)
            .await
            .expect("nonce");
        let right = ReAuth::Phrase {
            nonce: nonce.clone(),
            sig: sign("set", "alice", &nonce, NEW_KEY),
        };
        check_at(&state, &alice, right, set(), T + 304)
            .await
            .expect("set");
        assert_eq!(failures(&state, "tok-alice").await, 4);
        let bob = session(&state, "bob", "tok-bob", T).await;
        let nonce = issue_nonce(&state.db, "bob", T).await.expect("nonce");
        let keyless = ReAuth::Phrase {
            nonce: nonce.clone(),
            sig: sign("remove", "bob", &nonce, ""),
        };
        assert_eq!(
            denied(check_at(&state, &bob, keyless, Purpose::RemovePhrase, T).await),
            wrong
        );
        assert_eq!(failures(&state, "tok-bob").await, 1);
        let nonce = issue_nonce(&state.db, "alice", T + 310)
            .await
            .expect("nonce");
        let paced = ReAuth::Phrase {
            nonce: nonce.clone(),
            sig: sign("remove", "alice", &nonce, ""),
        };
        assert_eq!(
            denied(check_at(&state, &alice, paced, Purpose::RemovePhrase, T + 305).await).0,
            StatusCode::TOO_MANY_REQUESTS
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn fresh_session_never_sets_or_removes_a_phrase() {
        let (state, path) = temp_state("reauth_fresh").await;
        add_user(&state, "alice", "text", "pw", None).await;
        add_user(&state, "carol", "text", "pw", Some(KEY)).await;
        let set = || Purpose::SetPhrase {
            key: NEW_KEY.to_string(),
        };
        assert_eq!((set().as_str(), set().context()), ("set", NEW_KEY));
        assert_eq!(
            (
                Purpose::RemovePhrase.as_str(),
                Purpose::RemovePhrase.context()
            ),
            ("remove", "")
        );
        let alice = session(&state, "alice", "tok-alice", T).await;
        let carol = session(&state, "carol", "tok-carol", T).await;
        for user in [&alice.user, &carol.user] {
            assert!(!set().fresh_session_ok(user));
            assert!(!Purpose::RemovePhrase.fresh_session_ok(user));
        }
        let confirm = refusal(StatusCode::UNAUTHORIZED, "Confirm with your password");
        for (who, purpose, at) in [
            (&alice, set(), T + 1),
            (&alice, set(), T),
            (&alice, set(), T + 899),
            (&carol, set(), T + 1),
            (&alice, Purpose::RemovePhrase, T + 1),
            (&carol, Purpose::RemovePhrase, T + 1),
        ] {
            assert_eq!(
                denied(check_at(&state, who, ReAuth::FreshSession, purpose, at).await),
                confirm
            );
        }
        assert_eq!(failures(&state, "tok-alice").await, 0);
        assert_eq!(failures(&state, "tok-carol").await, 0);
        check_at(&state, &alice, ReAuth::Password("pw".into()), set(), T + 1)
            .await
            .expect("the password sets a first phrase");
        done(state, path).await;
    }

    fn body(value: serde_json::Value) -> Result<ReAuth, ApiError> {
        ReAuth::try_from(serde_json::from_value::<ReAuthBody>(value).expect("body"))
    }

    #[tokio::test]
    async fn reauth_body_needs_exactly_one_way() {
        let one = refusal(
            StatusCode::BAD_REQUEST,
            "Confirm with exactly one of password, words, phrase, fresh_session or idp",
        );
        for value in [
            json!({}),
            json!({"password": "pw", "words": ["a"]}),
            json!({"password": "pw", "fresh_session": true}),
            json!({"fresh_session": false}),
            json!({"password": "pw", "phrase": {"nonce": "n", "sig": "s"}, "code": "123456"}),
        ] {
            match body(value.clone()) {
                Err(ApiError(code, msg, _)) => assert_eq!((code, msg), one, "{value}"),
                Ok(_) => panic!("{value} was taken"),
            }
        }
        assert!(
            matches!(body(json!({"words": ["A", "b"]})), Ok(ReAuth::Password(p)) if p.expose() == "a b")
        );
        assert!(matches!(
            body(
                json!({"phrase": {"nonce": "n", "sig": "s"}, "idp": {"provider": "p", "code": "c"}})
            ),
            Ok(ReAuth::Two(_))
        ));
        for code in [
            json!({"code": "123456"}),
            json!({"recovery_code": "abcde-fghjk"}),
        ] {
            match body(code.clone()) {
                Err(ApiError(code, msg, _)) => {
                    assert_eq!((code, msg.as_str()), (StatusCode::BAD_REQUEST, SAME_KIND))
                }
                Ok(_) => panic!("{code} was taken alone"),
            }
        }
        assert!(matches!(
            body(json!({"password": "Pw", "fresh_session": false})),
            Ok(ReAuth::Password(p)) if p.expose() == "Pw"
        ));
        assert!(matches!(
            body(json!({"phrase": {"nonce": "n", "sig": "s"}})),
            Ok(ReAuth::Phrase { nonce, sig }) if nonce == "n" && sig == "s"
        ));
        assert!(matches!(
            body(json!({"fresh_session": true, "password": null})),
            Ok(ReAuth::FreshSession)
        ));
        let idp = body(json!({"idp": {"provider": "okta", "code": "c0de"}})).expect("idp");
        assert!(
            matches!(&idp, ReAuth::FreshIdp { provider, code } if provider == "okta" && code == "c0de")
        );
        let (state, path) = temp_state("reauth_body").await;
        add_user(&state, "alice", "text", "pw", None).await;
        let alice = session(&state, "alice", "tok-alice", T).await;
        assert_eq!(
            denied(check_at(&state, &alice, idp, Purpose::RemovePhrase, T).await),
            refusal(StatusCode::UNAUTHORIZED, "Sign in again to continue")
        );
        done(state, path).await;
    }

    async fn extract(state: &AppState, auth: Option<&str>) -> Result<AuthedSession, ApiError> {
        let mut req = Request::builder();
        if let Some(auth) = auth {
            req = req.header(header::AUTHORIZATION, auth);
        }
        let (mut parts, ()) = req.body(()).expect("request").into_parts();
        AuthedSession::from_request_parts(&mut parts, state).await
    }

    #[tokio::test]
    async fn authed_session_carries_the_token_age() {
        let (state, path) = temp_state("reauth_session").await;
        let req: RegisterReq = serde_json::from_value(
            json!({"username": "Alice", "password": "pw", "avatar_kind": "identicon"}),
        )
        .expect("register body");
        let Json(resp) = register(State(state.clone()), Default::default(), Json(req))
            .await
            .expect("register");
        let token = resp.token.into_inner();
        sqlx::query("UPDATE tokens SET created_at = created_at + 12345 WHERE token = $1")
            .bind(secret_key(&token))
            .execute(&state.db)
            .await
            .expect("age the token");
        let stored: i64 = sqlx::query("SELECT created_at FROM tokens WHERE token = $1")
            .bind(secret_key(&token))
            .fetch_one(&state.db)
            .await
            .expect("token row")
            .try_get(0)
            .expect("created_at");
        let AuthedSession(session) = extract(&state, Some(&format!("Bearer {token}")))
            .await
            .expect("session");
        assert_eq!(session.created_at, stored);
        assert_ne!(session.created_at, session.user.created_at);
        assert_eq!(session.token, token);
        assert_eq!(session.user.username, "alice");
        assert_eq!(session.user.recovery_pub, None);
        for auth in [None, Some("Bearer nope"), Some(token.as_str())] {
            let ApiError(code, msg, _) = extract(&state, auth).await.err().expect("refused");
            assert_eq!(
                (code, msg.as_str()),
                (StatusCode::UNAUTHORIZED, "Unauthorized"),
                "{auth:?}"
            );
        }
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let starved = sqlx::any::AnyPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(std::time::Duration::from_millis(200))
            .connect(&url)
            .await
            .expect("starved pool");
        let held = starved.acquire().await.expect("the only connection");
        let mut stalled = state.clone();
        stalled.db = starved.clone();
        let ApiError(code, msg, _) = extract(&stalled, Some(&format!("Bearer {token}")))
            .await
            .err()
            .expect("lookup fails");
        assert_eq!(
            (code, msg.as_str()),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                crate::api::AUTH_UNAVAILABLE
            )
        );
        drop(held);
        starved.close().await;
        done(state, path).await;
    }
}
