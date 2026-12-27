//! The second step of a sign-in for an account with authenticator codes: after the right
//! password (or backup phrase) comes a code from the app, a recovery code, or the backup phrase
//! after the password. Wrong codes count per account and network under the account's row lock,
//! so copies racing each other never pass the caps.

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use rchat_identity::signin::{
    ACCOUNT_ROW, Counter, Limit, Proof, USED_TEXT, limit_of, retry_after,
};
use rchat_identity::totp;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::Row;
use utoipa::ToSchema;
use zeroize::Zeroizing;

use super::notices::{Security, Written, write};
use super::{AccountCode, Checked, NOT_A_CODE, check_code_on};
use crate::api::access::Login;
use crate::api::auth::{AuthResp, issue_token_with, me_payload};
use crate::api::error::SecondFactorStep;
use crate::api::pending::{self, Kind};
use crate::api::reauth::{CODE_NEEDED, PhraseProof, SAME_KIND, WRONG_CODE};
use crate::api::sessions::SignIn;
use crate::api::{ApiError, ApiErrorBody, budget, instance_audit};
use crate::crypt::secrets::Sealer;
use crate::db::{self, User, secret_key};
use crate::state::AppState;

const LOCKED: &str = "Too many wrong codes. Try again later";
const ONE_PROOF: &str = "Give exactly one of code, recovery_code or phrase";
/// The purpose a backup phrase signs as the second proof, over the step's handle.
pub const PHRASE_PURPOSE: &str = "second_factor";

/// What a sign-in proved first.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum First {
    Password,
    Provider(Box<super::provider::Login>),
    /// A recovery with the backup phrase, holding the new password to apply.
    Phrase {
        hash: String,
        kind: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Waiting {
    first: First,
    /// The stored key of the password hash the step was made under.
    password: String,
}

/// The second proof of a sign-in.
#[derive(Deserialize, ToSchema)]
pub struct SecondFactorReq {
    /// The username the sign-in named.
    pub username: String,
    /// The handle from the 401 answer's `second_factor.pending`.
    pub pending: String,
    /// The code the authenticator app shows now.
    pub code: Option<String>,
    /// One unused recovery code.
    pub recovery_code: Option<String>,
    /// A backup phrase signature with purpose `second_factor` and as context the lowercase hex
    /// SHA-256 of `pending`, over a challenge from `POST /api/v1/auth/recovery/challenge`.
    pub phrase: Option<PhraseProof>,
    /// `true` to remember this device when the proof signs in, for `two_factor_remember_days`.
    pub remember: Option<bool>,
}

/// The context a backup phrase signs as the second proof of the step `pending`.
pub fn phrase_context(pending: &str) -> String {
    hex::encode(Sha256::digest(pending.as_bytes()))
}

/// The network group of the request's client, keyed with the pepper so no address is stored.
fn group(pepper: &[u8]) -> String {
    let network = budget::client()
        .map(budget::group)
        .map(|ip| ip.to_string())
        .unwrap_or_default();
    hex::encode(Sha256::digest(
        [pepper, b"\0rchat-sign-in-group1\0", network.as_bytes()].concat(),
    ))
}

/// The wrong codes counted for an account, in all and from one network.
struct Counts {
    all: Counter,
    net: Counter,
    grp: String,
}

impl Counts {
    async fn read(
        conn: &mut sqlx::AnyConnection,
        uid: i64,
        grp: String,
        t: i64,
    ) -> Result<Counts, ApiError> {
        let rows = sqlx::query("SELECT grp, hour_start, hour, day, day_count FROM second_factor_failures WHERE uid = $1 AND grp IN ($2, $3)")
            .bind(uid)
            .bind(&grp)
            .bind(ACCOUNT_ROW)
            .fetch_all(&mut *conn)
            .await?;
        let (mut all, mut net) = (None, None);
        for row in rows {
            let counter = Counter {
                hour_start: row.try_get(1)?,
                hour: u32::try_from(row.try_get::<i64, _>(2)?).unwrap_or(u32::MAX),
                day: row.try_get(3)?,
                day_count: u32::try_from(row.try_get::<i64, _>(4)?).unwrap_or(u32::MAX),
            };
            match row.try_get::<String, _>(0)?.as_str() {
                ACCOUNT_ROW => all = Some(counter),
                _ => net = Some(counter),
            }
        }
        Ok(Counts {
            all: Counter::at(all, t),
            net: Counter::at(net, t),
            grp,
        })
    }

    fn limit(&self) -> Limit {
        limit_of(self.all, self.net)
    }

    /// Counts one more wrong code. The third of a UTC day tells the account.
    async fn wrong(
        &mut self,
        conn: &mut sqlx::AnyConnection,
        uid: i64,
        username: &str,
        t: i64,
        told: &mut Vec<Written>,
    ) -> Result<(), ApiError> {
        self.all = self.all.bumped();
        self.net = self.net.bumped();
        for (grp, c) in [(ACCOUNT_ROW, self.all), (self.grp.as_str(), self.net)] {
            sqlx::query("INSERT INTO second_factor_failures(uid, grp, hour_start, hour, day, day_count) VALUES($1, $2, $3, $4, $5, $6) ON CONFLICT(uid, grp) DO UPDATE SET hour_start = excluded.hour_start, hour = excluded.hour, day = excluded.day, day_count = excluded.day_count")
                .bind(uid)
                .bind(grp)
                .bind(c.hour_start)
                .bind(i64::from(c.hour))
                .bind(c.day)
                .bind(i64::from(c.day_count))
                .execute(&mut *conn)
                .await?;
        }
        let limit = self.limit();
        if limit != Limit::Ok {
            instance_audit::record_in(
                conn,
                username,
                "second_factor.locked",
                None,
                json!({ "window": limit.name() }),
                t,
            )
            .await?;
        }
        if self.all.day_count == 3 {
            told.push(write(conn, username, Security::WrongCodes).await?);
        }
        Ok(())
    }
}

/// Sends what a committed sign-in step wrote.
fn send(state: &AppState, told: Vec<Written>) {
    for written in told {
        written.send(state);
    }
}

/// Forgets the wrong codes counted for the account `uid`: its password changed.
pub(crate) async fn forget_failures(
    conn: &mut sqlx::AnyConnection,
    uid: i64,
) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM second_factor_failures WHERE uid = $1")
        .bind(uid)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The account's row held for one sign-in step, while its password is `hash`.
async fn hold(
    tx: &mut sqlx::AnyConnection,
    uid: i64,
    hash: &str,
) -> Result<Option<User>, ApiError> {
    let row = sqlx::query("UPDATE users SET username = username WHERE uid = $1 AND password_hash = $2 AND suspended_at IS NULL RETURNING *")
        .bind(uid)
        .bind(hash)
        .fetch_optional(&mut *tx)
        .await?;
    Ok(row.map(|r| User::from_row(&r)).transpose()?)
}

fn methods(first: &First, user: &User, locked: bool) -> Vec<String> {
    let phrase =
        matches!(first, First::Password | First::Provider(_)) && user.recovery_pub.is_some();
    let codes: &[&str] = match (first, locked) {
        (_, true) => &[],
        (First::Password | First::Provider(_), false) => &["totp", "recovery_code"],
        (First::Phrase { .. }, false) => &["totp"],
    };
    codes
        .iter()
        .map(|m| m.to_string())
        .chain(phrase.then(|| "phrase".to_string()))
        .collect()
}

fn step_answer(
    username: &str,
    status: StatusCode,
    text: &str,
    locked: Option<u64>,
    made: &pending::Made,
    methods: Vec<String>,
    tries_left: i64,
) -> ApiError {
    ApiError::second_factor(
        status,
        text,
        locked,
        SecondFactorStep {
            username: Some(username.to_owned()),
            pending: made.handle.clone(),
            methods,
            expires_at: made.expires_at,
            tries_left,
            wrong: text == WRONG_CODE || text == Login::WrongPhrase.text(),
        },
    )
}

fn as_code(input: String) -> Result<AccountCode, ApiError> {
    match (
        totp::clean_code(&input).is_some(),
        rchat_identity::codes::clean_recovery(&input).is_some(),
    ) {
        (true, _) => Ok(AccountCode::Totp(input)),
        (false, true) => Ok(AccountCode::Recovery(input)),
        (false, false) => Err(ApiError::invalid(NOT_A_CODE, "code")),
    }
}

fn proof_of(code: &AccountCode) -> Proof {
    match code {
        AccountCode::Totp(_) => Proof::Totp,
        AccountCode::Recovery(_) => Proof::RecoveryCode,
    }
}

async fn sealer(state: &AppState) -> Result<Sealer, ApiError> {
    Sealer::of(&state.db)
        .await
        .map_err(|_| pending::missing_key())
}

/// Makes the step that waits for `user`'s second proof after `first`.
async fn make(
    sealer: &Sealer,
    conn: &mut sqlx::AnyConnection,
    user: &User,
    first: First,
    tries: i64,
    t: i64,
) -> Result<(pending::Made, First), ApiError> {
    let data = Zeroizing::new(
        serde_json::to_string(&Waiting {
            first,
            password: secret_key(&user.password_hash),
        })
        .map_err(ApiError::internal)?,
    );
    let made = pending::put(conn, sealer, Kind::SecondFactor, user.uid, &data, t, tries).await?;
    let Waiting { first, .. } = serde_json::from_str(&data).map_err(ApiError::internal)?;
    Ok((made, first))
}

/// The provider's exchange code was consumed. Only this new one-use handle can continue.
pub(crate) async fn after_provider(
    sealer: &Sealer,
    conn: &mut sqlx::AnyConnection,
    user: &User,
    login: super::provider::Login,
    t: i64,
) -> Result<ApiError, ApiError> {
    let (mut made, first) =
        make(sealer, conn, user, First::Provider(Box::new(login)), 0, t).await?;
    let First::Provider(login) = &first else {
        return Err(pending::expired());
    };
    login.bind(conn, &mut made).await?;
    Ok(ApiError::second_factor(
        StatusCode::UNAUTHORIZED,
        CODE_NEEDED,
        None,
        SecondFactorStep {
            username: Some(user.username.clone()),
            pending: made.handle,
            methods: methods(&first, user, false),
            expires_at: made.expires_at,
            tries_left: pending::TRIES,
            wrong: false,
        },
    ))
}

/// How a sign-in with the right password goes on.
pub(crate) struct Way {
    /// A code given with the password.
    pub code: Option<String>,
    /// The stored key of a live remembered device given with the password.
    pub remembered: Option<String>,
    /// Whether a code that signs in remembers this device.
    pub remember: bool,
}

/// After the right password of `user`, who has authenticator codes: a session when the way
/// proves the second kind (a remembered device or a right code), else the code step.
pub(crate) async fn after_password(
    state: &AppState,
    user: User,
    way: Way,
    t: i64,
) -> Result<Json<AuthResp>, ApiError> {
    let Way {
        code,
        remembered,
        remember,
    } = way;
    let code = code.map(as_code).transpose()?;
    let pepper = Zeroizing::new(db::pepper(&state.db).await?);
    let sealer = sealer(state).await?;
    let days = remember_days(state, remember).await;
    let mut tx = state.db.begin().await?;
    let Some(user) = hold(&mut tx, user.uid, &user.password_hash).await? else {
        return Err(crate::api::auth::invalid_credentials());
    };
    if let Some(key) = remembered
        && super::devices::used(&mut tx, user.uid, &key, t).await?
    {
        tx.commit().await?;
        return signed_in(state, user, SignIn::Password, None, t).await;
    }
    let mut counts = Counts::read(&mut tx, user.uid, group(&pepper), t).await?;
    let limit = counts.limit();
    if limit != Limit::Ok {
        let (made, first) = make(&sealer, &mut tx, &user, First::Password, 0, t).await?;
        tx.commit().await?;
        let wait = retry_after(limit, counts.net, t).unsigned_abs();
        return Err(step_answer(
            &user.username,
            StatusCode::LOCKED,
            LOCKED,
            Some(wait),
            &made,
            methods(&first, &user, true),
            pending::TRIES,
        ));
    }
    let Some(code) = code else {
        let (made, first) = make(&sealer, &mut tx, &user, First::Password, 0, t).await?;
        tx.commit().await?;
        return Err(step_answer(
            &user.username,
            StatusCode::UNAUTHORIZED,
            CODE_NEEDED,
            None,
            &made,
            methods(&first, &user, false),
            pending::TRIES,
        ));
    };
    let second = proof_of(&code);
    let mut told = Vec::new();
    match check_code_on(state, &mut tx, user.uid, &code, t).await? {
        Checked::Accepted => {
            used_recovery(&mut tx, &user, second, t, &mut told).await?;
            let device = remembered_now(&mut tx, &user, days, t, &mut told).await?;
            tx.commit().await?;
            send(state, told);
            let method = SignIn::TwoFactor {
                first: Proof::Pwd,
                second,
            };
            signed_in(state, user, method, device, t).await
        }
        Checked::Used => {
            let (made, first) = make(&sealer, &mut tx, &user, First::Password, 0, t).await?;
            tx.commit().await?;
            Err(step_answer(
                &user.username,
                StatusCode::UNAUTHORIZED,
                USED_TEXT,
                None,
                &made,
                methods(&first, &user, false),
                pending::TRIES,
            ))
        }
        Checked::Wrong => {
            counts
                .wrong(&mut tx, user.uid, &user.username, t, &mut told)
                .await?;
            let (made, first) = make(&sealer, &mut tx, &user, First::Password, 1, t).await?;
            tx.commit().await?;
            send(state, told);
            Err(step_answer(
                &user.username,
                StatusCode::UNAUTHORIZED,
                WRONG_CODE,
                None,
                &made,
                methods(&first, &user, false),
                pending::TRIES - 1,
            ))
        }
    }
}

/// After the right backup phrase of a recovery of `user`, who has authenticator codes: the code
/// step, which applies the new password `hash` once a code checks out.
pub(crate) async fn after_phrase(
    state: &AppState,
    user: &User,
    hash: String,
    kind: &str,
    t: i64,
) -> ApiError {
    let made = async {
        let sealer = sealer(state).await?;
        let mut tx = state.db.begin().await?;
        let first = First::Phrase {
            hash,
            kind: kind.to_string(),
        };
        let (made, first) = make(&sealer, &mut tx, user, first, 0, t).await?;
        tx.commit().await?;
        Ok::<_, ApiError>((made, first))
    }
    .await;
    match made {
        Ok((made, first)) => step_answer(
            &user.username,
            StatusCode::UNAUTHORIZED,
            CODE_NEEDED,
            None,
            &made,
            methods(&first, user, false),
            pending::TRIES,
        ),
        Err(e) => e,
    }
}

async fn used_recovery(
    conn: &mut sqlx::AnyConnection,
    user: &User,
    second: Proof,
    t: i64,
    told: &mut Vec<Written>,
) -> Result<(), ApiError> {
    if second != Proof::RecoveryCode {
        return Ok(());
    }
    let left: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM recovery_codes WHERE uid = $1 AND used_at IS NULL",
    )
    .bind(user.uid)
    .fetch_one(&mut *conn)
    .await?;
    instance_audit::record_in(
        conn,
        &user.username,
        "recovery_code.used",
        None,
        json!({ "left": left }),
        t,
    )
    .await?;
    told.push(write(conn, &user.username, Security::RecoveryCodeSignIn { left }).await?);
    Ok(())
}

// Read settings before taking the write connection. A cache miss inside the
// transaction could need the very connection that is held here.
async fn remember_days(state: &AppState, remember: bool) -> i64 {
    if remember {
        crate::api::Settings::cached(&state.db)
            .await
            .two_factor_remember_days
    } else {
        0
    }
}

/// A new remembered device of `uid` when the sign-in asked for one and the site allows it.
async fn remembered_now(
    conn: &mut sqlx::AnyConnection,
    user: &User,
    days: i64,
    t: i64,
    told: &mut Vec<Written>,
) -> Result<Option<String>, ApiError> {
    if days == 0 {
        return Ok(None);
    }
    let secret = super::devices::remember(conn, user.uid, days, t).await?;
    told.push(write(conn, &user.username, Security::NewDevice { days }).await?);
    Ok(Some(secret))
}

async fn signed_in(
    state: &AppState,
    user: User,
    method: SignIn<'_>,
    device: Option<String>,
    t: i64,
) -> Result<Json<AuthResp>, ApiError> {
    let token = issue_token_with(state, &user, t, method).await?;
    let me = me_payload(&state.db, &user, t).await?;
    Ok(Json(AuthResp {
        end_session: None,
        confirmation: None,
        token: crate::secret::Handed::new(token),
        user: me,
        trust: None,
        device: device.map(crate::secret::Handed::new),
    }))
}

/// Finishes the step `req.pending` with its second proof at `t`.
pub(crate) async fn finish_at(
    state: &AppState,
    req: SecondFactorReq,
    t: i64,
) -> Result<Json<AuthResp>, ApiError> {
    let SecondFactorReq {
        username,
        pending: handle,
        code,
        recovery_code,
        phrase,
        remember,
    } = req;
    let remember = remember.unwrap_or(false);
    let given = match (code, recovery_code, phrase) {
        (Some(code), None, None) => Given::Code(as_code(code)?),
        (None, Some(code), None) => Given::Code(AccountCode::Recovery(code)),
        (None, None, Some(phrase)) => Given::Phrase(phrase),
        _ => return Err(ApiError::invalid(ONE_PROOF, "code")),
    };
    let (uid, lookup) = {
        let mut conn = state.db.acquire().await?;
        pending::owner(&mut conn, Kind::SecondFactor, &handle, t).await?
    };
    let Some(account) = db::get_user(&state.db, &username).await? else {
        return Err(pending::expired());
    };
    if account.uid != uid {
        return Err(pending::expired());
    }
    let pepper = Zeroizing::new(db::pepper(&state.db).await?);
    let ring = db::ring(&state.db);
    let days = remember_days(state, remember).await;
    let provider_sealer = if lookup.is_some() {
        Some(sealer(state).await?)
    } else {
        None
    };
    let mut tx = state.db.begin().await?;
    // Match the provider exchange lock order before applying a possible profile update.
    if provider_sealer.is_some() {
        crate::sso::groups::lock_assignments(&mut tx).await?;
        crate::infrastructure::domains::providers::lock_selection(&mut tx).await?;
        db::lock_new_usernames(&mut tx).await?;
    }
    let Some(user) = hold(&mut tx, uid, &account.password_hash).await? else {
        return Err(pending::expired());
    };
    let taken = pending::take(&mut tx, &ring, Kind::SecondFactor, uid, &handle, t).await?;
    let waiting: Waiting = serde_json::from_str(&taken.data).map_err(|_| pending::expired())?;
    if let First::Provider(login) = &waiting.first {
        login.check_domain(state, &mut tx).await?;
    }
    if waiting.password != secret_key(&user.password_hash) || user.totp_at.is_none() {
        return Err(pending::expired());
    }
    let Waiting { first, password: _ } = waiting;
    let made = pending::Made {
        handle: handle.clone(),
        expires_at: taken.expires_at,
    };
    match given {
        Given::Phrase(PhraseProof { nonce, sig }) => {
            if matches!(first, First::Phrase { .. }) || user.recovery_pub.is_none() {
                return Err(pending::expired());
            }
            let key = user.recovery_pub.clone().unwrap_or_default();
            let fresh =
                crate::api::reauth::take_nonce_on(&mut tx, &user.username, &nonce, t).await?;
            let signed = fresh
                && crate::api::reauth::phrase_sig_ok(
                    &key,
                    PHRASE_PURPOSE,
                    &user.username,
                    &nonce,
                    &phrase_context(&handle),
                    &sig,
                );
            if !signed {
                let left = taken.keep(&mut tx).await?;
                tx.commit().await?;
                return Err(step_answer(
                    &user.username,
                    StatusCode::UNAUTHORIZED,
                    Login::WrongPhrase.text(),
                    None,
                    &made,
                    methods(&first, &user, false),
                    left,
                ));
            }
            let mut told = vec![write(&mut tx, &user.username, Security::PhraseSignIn).await?];
            if let First::Provider(login) = first {
                let result = login
                    .finish(
                        state,
                        tx,
                        user,
                        provider_sealer.as_ref().ok_or_else(pending::expired)?,
                        Proof::Phrase,
                        t,
                    )
                    .await?;
                send(state, told);
                return Ok(result);
            }
            let device = remembered_now(&mut tx, &user, days, t, &mut told).await?;
            tx.commit().await?;
            send(state, told);
            let method = SignIn::TwoFactor {
                first: Proof::Pwd,
                second: Proof::Phrase,
            };
            signed_in(state, user, method, device, t).await
        }
        Given::Code(code) => {
            if matches!(first, First::Phrase { .. }) && matches!(code, AccountCode::Recovery(_)) {
                taken.restore(&mut tx).await?;
                tx.commit().await?;
                return Err(ApiError::invalid(SAME_KIND, "code"));
            }
            let mut counts = Counts::read(&mut tx, uid, group(&pepper), t).await?;
            let limit = counts.limit();
            if limit != Limit::Ok {
                let tries = taken.tries;
                taken.restore(&mut tx).await?;
                tx.commit().await?;
                return Err(step_answer(
                    &user.username,
                    StatusCode::LOCKED,
                    LOCKED,
                    Some(retry_after(limit, counts.net, t).unsigned_abs()),
                    &made,
                    methods(&first, &user, true),
                    pending::TRIES - tries,
                ));
            }
            let second = proof_of(&code);
            let mut told = Vec::new();
            match check_code_on(state, &mut tx, uid, &code, t).await? {
                Checked::Accepted => {
                    used_recovery(&mut tx, &user, second, t, &mut told).await?;
                    match first {
                        First::Provider(login) => {
                            let result = login
                                .finish(
                                    state,
                                    tx,
                                    user,
                                    provider_sealer.as_ref().ok_or_else(pending::expired)?,
                                    second,
                                    t,
                                )
                                .await?;
                            send(state, told);
                            Ok(result)
                        }
                        First::Password => {
                            let device = remembered_now(&mut tx, &user, days, t, &mut told).await?;
                            tx.commit().await?;
                            send(state, told);
                            let method = SignIn::TwoFactor {
                                first: Proof::Pwd,
                                second,
                            };
                            signed_in(state, user, method, device, t).await
                        }
                        First::Phrase { hash, kind } => {
                            crate::api::recovery::apply_recovery(
                                state,
                                tx,
                                user,
                                hash,
                                &kind,
                                SignIn::TwoFactor {
                                    first: Proof::Phrase,
                                    second,
                                },
                                t,
                            )
                            .await
                        }
                    }
                }
                Checked::Used => {
                    let tries = taken.tries;
                    taken.restore(&mut tx).await?;
                    tx.commit().await?;
                    Err(step_answer(
                        &user.username,
                        StatusCode::UNAUTHORIZED,
                        USED_TEXT,
                        None,
                        &made,
                        methods(&first, &user, false),
                        pending::TRIES - tries,
                    ))
                }
                Checked::Wrong => {
                    counts
                        .wrong(&mut tx, uid, &user.username, t, &mut told)
                        .await?;
                    let left = taken.keep(&mut tx).await?;
                    tx.commit().await?;
                    send(state, told);
                    Err(step_answer(
                        &user.username,
                        StatusCode::UNAUTHORIZED,
                        WRONG_CODE,
                        None,
                        &made,
                        methods(&first, &user, false),
                        left,
                    ))
                }
            }
        }
    }
}

enum Given {
    Code(AccountCode),
    Phrase(PhraseProof),
}

/// Finish signing in with a second proof
///
/// Finishes a sign-in that answered 401 with `second_factor`: give exactly one of `code` (from
/// the authenticator app), `recovery_code`, or `phrase` (after the password or provider, when the step
/// lists it). A right proof answers like `POST /api/v1/auth/login` with a new session. Five wrong
/// proofs end the step. Wrong codes also count per account: 10 an hour and 20 a UTC day from one
/// network, 30 a day in all; past a cap codes are refused (423) until it ends, and the backup
/// phrase still works. Strict and general rate-limit buckets.
#[utoipa::path(post, path = "/api/v1/auth/second_factor", tag = "Auth", request_body = SecondFactorReq, responses((status = 200, description = "Signed in; a new session token and the account", body = AuthResp), (status = 400, description = "`Sign-in expired. Try again` (an unknown, used, ended or foreign step, or another username; reason field `pending`), `That is not a code`, `Use your authenticator app or your password with this` (a recovery code after the backup phrase), or not exactly one proof", body = ApiErrorBody), (status = 401, description = "`Wrong code`, `Wrong backup phrase`, or `That code was just used. Wait for the next one.`, with `second_factor` (the step, its `tries_left`)", body = ApiErrorBody), (status = 423, description = "`Too many wrong codes. Try again later` (reason `rate`, control `second_factor`, `retry_after`), with `second_factor` listing only `phrase` when it still works", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket", body = ApiErrorBody), (status = 503, description = "A missing key (control `ACCOUNT_SECRETS_KEY`), or the database is unavailable", body = ApiErrorBody)))]
pub(crate) async fn finish(
    State(state): State<AppState>,
    paid: crate::api::trust::SigninPaid,
    Json(req): Json<SecondFactorReq>,
) -> Result<Json<AuthResp>, ApiError> {
    let Json(signed) = finish_at(&state, req, state.clock.unix()).await?;
    Ok(Json(signed.with_trust(&state, &paid).await))
}

#[cfg(test)]
#[path = "sign_in_tests.rs"]
mod tests;
