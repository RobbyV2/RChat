use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// An error answer: its status, its `error` text and, when it has one, its `reason`. Every
/// constructor gives a reason, except the gate's denials (`denied`, which takes the gate's
/// `Denial`) and answers whose shape a protocol fixes (`spec`). Tests read and build the fields
/// directly.
#[derive(Debug)]
pub struct ApiError(
    #[cfg(test)] pub StatusCode,
    #[cfg(not(test))] StatusCode,
    #[cfg(test)] pub String,
    #[cfg(not(test))] String,
    #[cfg(test)] pub Option<Box<Reason>>,
    #[cfg(not(test))] Option<Box<Reason>>,
);

/// What kind of error it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReasonKind {
    /// Turned off for this site. `control` is the setting.
    OffSite,
    /// Turned off for this account. `control` is the setting.
    OffAccount,
    /// Turned off in this server by its owner or staff. `control` is the server's setting.
    OffServer,
    /// Turned off in this channel by its managers or the server's. `control` is the feature.
    OffChannel,
    /// Turned off for this app by its author or the server's owner. `control` is the setting.
    OffApp,
    /// An app's own rule or action refused. `error` is the app's message.
    App,
    /// A limit of the caller is reached. `control` is the limit.
    Limit,
    /// The site or a shared resource is full right now. `control` is what is full.
    Capacity,
    /// A value in the request is wrong. `field` is the value's name.
    Invalid,
    /// Too many requests. Wait `retry_after` seconds when it is given.
    Rate,
    /// Someone else changed it, or the name is taken.
    Conflict,
    /// The session ended. Sign in again.
    SignIn,
    /// The subscription ended. Its control names the reason.
    Ended,
    /// The server can't do it right now. Try again, after `retry_after` seconds when it is
    /// given.
    Unavailable,
    /// A permission, a rank or a membership the caller lacks here. `control` is the
    /// permission's name (as in `GET /api/v1/perms`), or `rank`, `member` or `author`.
    Perm,
    /// A moderator or staff locked it: `control` is `ban`, `timeout`, `pause`, `profile` or
    /// `suspension`, and `until` is when the lock ends when it is known.
    Locked,
    /// Refused until the caller confirms. `control` is what to confirm and `channel` the
    /// channel it opens.
    Confirm,
    /// This site requires it, so it can't be turned off.
    Forced,
    /// This site has no encryption key that every copy of it holds.
    Keys,
    /// A service this needs is not running on this site. `control` is the setting that needs
    /// it.
    Service,
    /// A rule of the server's managers refused the message. The body's `rule_message` is the
    /// rule's own message, when it has one.
    Blocked,
    /// End-to-end encryption must catch up first. `control` says what: `stale_epoch` (the
    /// group is at `epoch`; read its log and seal again), `removal_pending` (the device
    /// `device` commits a removal first; send again after it lands), `peer_pending` or
    /// `peer_no_keypackage` (the other side's devices aren't in the group yet).
    Encryption,
    /// The request needs a trust token it didn't send, or the one it sent isn't accepted.
    /// `control` is the kind to solve for: `general` or `signin`. Solve for it and send the
    /// request again.
    TrustRequired,
}

/// Why a request was refused, for programs. An error without one is a denial about a server,
/// channel or message the caller can't open, an error that has no kind yet, or an answer of an
/// older server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Reason {
    /// The kind of error.
    pub kind: ReasonKind,
    /// The setting or limit that refused: a key of `GET /api/v1/settings`, or a limit's name
    /// such as `upload_max_mib`. For `confirm`, what to confirm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = "server_search")]
    pub control: Option<String>,
    /// Seconds to wait before trying again. The `Retry-After` header carries the same number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u64>,
    /// The name of the request value that is wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// When (unix seconds) a lock ends; 9223372036854775807 for one that stays until a
    /// moderator lifts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
    /// The channel a `confirm` refusal opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<i64>,
    /// For an `invalid` config, each value that is wrong in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problems: Option<Vec<Problem>>,
    /// For `encryption`, the device that commits first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// For `encryption`, the group's current epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<i64>,
    /// For an `invalid` value, what in it is wrong: for patterns too slow to check, the slowest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// For `blocked`, the rule's message: the body carries it beside `error`.
    #[serde(skip)]
    pub rule_message: Option<String>,
    /// For a sign-in that waits for its second proof: the body carries it beside `error`.
    #[serde(skip)]
    pub second_factor: Option<SecondFactorStep>,
    /// The overdue protections in setup order.
    #[serde(skip)]
    pub setup: Option<Vec<String>>,
}

/// A sign-in whose password (or backup phrase) was right and that waits for a second proof.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SecondFactorStep {
    /// Local account name after the first proof, including when the spelling used to sign in differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub username: Option<String>,
    /// The handle to finish with at `POST /api/v1/auth/second_factor`.
    pub pending: String,
    /// The proofs it takes: `totp`, `recovery_code`, `phrase`.
    pub methods: Vec<String>,
    /// When the step ends (unix seconds).
    pub expires_at: i64,
    /// Tries left before the step ends.
    pub tries_left: i64,
    /// Whether this answer refused a wrong proof: that still counts as a failed sign-in.
    #[serde(skip)]
    pub wrong: bool,
}

/// The mark on an answer that asks for a second proof after a right password, without a wrong
/// proof in it. It is no failed sign-in: the proof-of-work score reads this mark and counts
/// nothing.
#[derive(Clone, Copy, Debug)]
pub struct SecondFactorAsked;

/// One value that is wrong in a config: where, as a dotted path into it, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Problem {
    /// The dotted path of the value, such as `questions.0.title`.
    pub path: String,
    /// Why, such as `too_long`, `unknown_channel` or `gives_permissions`.
    pub reason: String,
}

/// What a refusal names as its control: a setting of the registry, or a fixed cap that is not
/// one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Setting(&'static rchat_settings::Setting),
    Cap(Cap),
}

/// The caps refusals name that are fixed, not settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    UploadsPerAccount,
    UploadBufferShare,
    PreviewImages,
    P2pIdentityRecords,
    P2pIdentityRecordBytes,
    P2pBackupIdentities,
    JsonMaxMib,
    GuestGrants,
    BulkDeleteJobs,
    BrandImageBytes,
    PollOptions,
    MessageReactions,
    ChannelPermRules,
    VoiceChannel,
    ServerPasswords,
    FriendRequestsOut,
    Blocks,
    ConfigShares,
    SfuCalls,
    SigninBodyKib,
    BulkChangesBodyKib,
    ApplicationApi,
}

impl Cap {
    pub fn name(self) -> &'static str {
        match self {
            Cap::UploadsPerAccount => "uploads_per_account",
            Cap::UploadBufferShare => "upload_buffer_share",
            Cap::PreviewImages => "preview_images",
            Cap::P2pIdentityRecords => "p2p_identity_records",
            Cap::P2pIdentityRecordBytes => "p2p_identity_record_bytes",
            Cap::P2pBackupIdentities => "p2p_backup_identities",
            Cap::JsonMaxMib => "json_max_mib",
            Cap::GuestGrants => "guest_grants",
            Cap::BulkDeleteJobs => "bulk_delete_jobs",
            Cap::BrandImageBytes => "brand_image_bytes",
            Cap::PollOptions => "poll_options",
            Cap::MessageReactions => "message_reactions",
            Cap::ChannelPermRules => "channel_perm_rules",
            Cap::VoiceChannel => "voice_channel",
            Cap::ServerPasswords => "server_passwords",
            Cap::FriendRequestsOut => "friend_requests_out",
            Cap::Blocks => "blocks",
            Cap::ConfigShares => "config_shares",
            Cap::SfuCalls => "sfu_calls",
            Cap::SigninBodyKib => "signin_body_kib",
            Cap::BulkChangesBodyKib => "bulk_changes_body_kib",
            Cap::ApplicationApi => "oauth_api",
        }
    }
}

impl Control {
    /// The name the refusal carries.
    pub fn name(self) -> String {
        match self {
            Control::Setting(setting) => setting.control(),
            Control::Cap(cap) => cap.name().to_string(),
        }
    }
}

impl<H: rchat_settings::Handle> From<&'static H> for Control {
    fn from(item: &'static H) -> Control {
        Control::Setting(item.setting())
    }
}

impl From<Cap> for Control {
    fn from(cap: Cap) -> Control {
        Control::Cap(cap)
    }
}

impl Reason {
    fn of(kind: ReasonKind) -> Reason {
        Reason {
            kind,
            control: None,
            retry_after: None,
            field: None,
            until: None,
            channel: None,
            problems: None,
            device: None,
            epoch: None,
            detail: None,
            rule_message: None,
            second_factor: None,
            setup: None,
        }
    }

    pub(super) fn by(kind: ReasonKind, control: &str) -> Reason {
        Reason {
            control: Some(control.to_string()),
            ..Reason::of(kind)
        }
    }

    fn named(kind: ReasonKind, control: Control) -> Reason {
        Reason::by(kind, &control.name())
    }
}

/// The JSON body of every error the API itself returns.
#[derive(Serialize, ToSchema)]
pub struct ApiErrorBody {
    /// A short, human-readable reason, e.g. `Server not found` or `Unauthorized`.
    pub error: String,
    /// What kind of error it is and which setting or limit caused it. Left out for denials about
    /// something you can't open and for answers whose shape a protocol fixes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    /// For a message a server rule blocked (`blocked`), the rule's own message, as the server's
    /// managers wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_message: Option<String>,
    /// For a sign-in that waits for a second proof: the step to finish it with.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub second_factor: Option<SecondFactorStep>,
    /// For a restricted account, the protections to set up first.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub setup: Option<Vec<String>>,
}

/// The answer to a message a server rule blocked.
pub const BLOCKED: &str = "Blocked by a server rule";
/// The answer to guard patterns too slow to check every message.
pub const TOO_SLOW: &str = "These patterns are too slow";

/// The 500 answer to a request the server failed on. Nothing of the cause is in it; the detail
/// goes to the server log only.
pub const SERVER_ERROR: &str = "Something went wrong";
/// The 503 answer to a request that waited too long for the database: no free connection
/// within `DATABASE_ACQUIRE_TIMEOUT_SECS`, a statement over `DATABASE_STATEMENT_TIMEOUT_SECS`,
/// or a lock. It says to retry after 1 second.
pub const SERVER_BUSY: &str = "Server busy, try again in a moment";

impl ApiError {
    /// A failure of the server itself (storage, encoding, a response that can't be built):
    /// logged with its cause and answered with the generic 500, so the cause never reaches a
    /// client.
    pub fn internal(cause: impl std::fmt::Display) -> ApiError {
        tracing::error!("request failed: {cause}");
        ApiError::because(
            StatusCode::INTERNAL_SERVER_ERROR,
            SERVER_ERROR,
            Reason::of(ReasonKind::Unavailable),
        )
    }

    /// A reason-less answer about something the caller can't open: only the gate makes the
    /// `Denial` it takes.
    pub fn denied(
        status: StatusCode,
        error: impl Into<String>,
        _: &crate::api::access::Denial,
    ) -> ApiError {
        ApiError(status, error.into(), None)
    }

    /// An answer whose body a protocol specification fixes (the OpenID back-channel logout),
    /// with no reason.
    pub fn spec(status: StatusCode, error: &'static str) -> ApiError {
        ApiError(status, error.to_string(), None)
    }

    /// Locked by `control` with another status than 403 (423 for a sign-in lock).
    pub fn locked_at(
        status: StatusCode,
        error: impl Into<String>,
        control: &str,
        until: Option<i64>,
    ) -> ApiError {
        let reason = Reason {
            until,
            ..Reason::by(ReasonKind::Locked, control)
        };
        ApiError::because(status, error, reason)
    }

    /// The server can't do it right now, with another status than 503 (408 for a stalled
    /// upload).
    /// A 503 because `control` (a setting this copy lacks) is missing here.
    pub fn unavailable_by(error: impl Into<String>, control: &str) -> ApiError {
        ApiError::because(
            StatusCode::SERVICE_UNAVAILABLE,
            error,
            Reason::by(ReasonKind::Unavailable, control),
        )
    }

    pub fn unavailable_at(status: StatusCode, error: impl Into<String>) -> ApiError {
        ApiError::because(status, error, Reason::of(ReasonKind::Unavailable))
    }

    /// A 500 that names what failed, when the text is part of the contract (stored data that
    /// can't be opened).
    pub fn server(error: &'static str) -> ApiError {
        ApiError::because(
            StatusCode::INTERNAL_SERVER_ERROR,
            error,
            Reason::of(ReasonKind::Unavailable),
        )
    }

    /// The refusal with another text. A denial has no reason and keeps the gate's text.
    pub fn retext(self, error: impl Into<String>) -> ApiError {
        match self.2 {
            Some(reason) => ApiError(self.0, error.into(), Some(reason)),
            None => self,
        }
    }

    pub fn status(&self) -> StatusCode {
        self.0
    }

    pub fn error(&self) -> &str {
        &self.1
    }

    pub fn reason(&self) -> Option<&Reason> {
        self.2.as_deref()
    }

    fn because(status: StatusCode, error: impl Into<String>, reason: Reason) -> ApiError {
        ApiError(status, error.into(), Some(Box::new(reason)))
    }

    /// Refused because the setting `control` is off for the whole site.
    pub fn off_site(
        status: StatusCode,
        error: impl Into<String>,
        control: impl Into<Control>,
    ) -> ApiError {
        ApiError::because(
            status,
            error,
            Reason::named(ReasonKind::OffSite, control.into()),
        )
    }

    /// A grant may not use this operation, independently of the account's own powers.
    pub(crate) fn insufficient_scope(scope: &str) -> ApiError {
        ApiError::because(
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            Reason::by(ReasonKind::OffAccount, &format!("scope:{scope}")),
        )
    }

    /// The account may only finish setup or end sessions.
    pub(crate) fn setup(text: &'static str, control: &str, keys: Vec<String>) -> ApiError {
        let mut reason = Reason::by(ReasonKind::OffAccount, control);
        reason.setup = Some(keys);
        ApiError::because(StatusCode::FORBIDDEN, text, reason)
    }

    /// Refused because the setting `control` leaves this account out.
    pub fn off_account(
        status: StatusCode,
        error: impl Into<String>,
        control: impl Into<Control>,
    ) -> ApiError {
        ApiError::because(
            status,
            error,
            Reason::named(ReasonKind::OffAccount, control.into()),
        )
    }

    /// Refused because the server's own setting `control` is off. Only for callers who can
    /// open that server.
    pub fn off_server(status: StatusCode, error: impl Into<String>, control: &str) -> ApiError {
        ApiError::because(status, error, Reason::by(ReasonKind::OffServer, control))
    }

    /// Refused because the feature `control` is turned off in this channel.
    pub fn off_channel(status: StatusCode, error: impl Into<String>, control: &str) -> ApiError {
        ApiError::because(status, error, Reason::by(ReasonKind::OffChannel, control))
    }

    /// Refused because the setting `control` is off for this app.
    pub fn off_app(status: StatusCode, error: impl Into<String>, control: &str) -> ApiError {
        ApiError::because(status, error, Reason::by(ReasonKind::OffApp, control))
    }

    /// Refused by an app's own rule. `error` is the app's message.
    pub fn app(status: StatusCode, error: impl Into<String>) -> ApiError {
        ApiError::because(status, error, Reason::of(ReasonKind::App))
    }

    /// The caller reached the limit `control`.
    pub fn limit(
        status: StatusCode,
        error: impl Into<String>,
        control: impl Into<Control>,
    ) -> ApiError {
        ApiError::because(
            status,
            error,
            Reason::named(ReasonKind::Limit, control.into()),
        )
    }

    /// `control` is full right now, for everyone.
    pub fn capacity(
        status: StatusCode,
        error: impl Into<String>,
        control: impl Into<Control>,
        retry_after: Option<u64>,
    ) -> ApiError {
        let reason = Reason {
            retry_after,
            ..Reason::named(ReasonKind::Capacity, control.into())
        };
        ApiError::because(status, error, reason)
    }

    /// 400: the request value `field` is wrong.
    /// A sign-in step answer: `status` and `error`, with `reason` of `kind` (`field`, or
    /// `control` and `retry_after` for a lock) and the step to go on with.
    pub fn second_factor(
        status: StatusCode,
        error: impl Into<String>,
        locked: Option<u64>,
        step: SecondFactorStep,
    ) -> ApiError {
        let reason = match locked {
            Some(wait) => Reason {
                control: Some("second_factor".to_string()),
                retry_after: Some(wait),
                second_factor: Some(step),
                ..Reason::of(ReasonKind::Rate)
            },
            None => Reason {
                field: Some("code".to_string()),
                second_factor: Some(step),
                ..Reason::of(ReasonKind::Invalid)
            },
        };
        ApiError::because(status, error, reason)
    }

    /// `invalid` with another status than 400 (401 for a wrong or just-used code).
    pub fn invalid_at(status: StatusCode, error: impl Into<String>, field: &str) -> ApiError {
        let reason = Reason {
            field: Some(field.to_string()),
            ..Reason::of(ReasonKind::Invalid)
        };
        ApiError::because(status, error, reason)
    }

    pub fn invalid(error: impl Into<String>, field: &str) -> ApiError {
        let reason = Reason {
            field: Some(field.to_string()),
            ..Reason::of(ReasonKind::Invalid)
        };
        ApiError::because(StatusCode::BAD_REQUEST, error, reason)
    }

    /// 400: a rule of the server's managers refused the message, with the rule's own message.
    pub fn blocked(rule_message: Option<String>) -> ApiError {
        let reason = Reason {
            rule_message,
            ..Reason::of(ReasonKind::Blocked)
        };
        ApiError::because(StatusCode::BAD_REQUEST, BLOCKED, reason)
    }

    /// 403: a rule of the server's managers refused the join.
    pub fn blocked_join() -> ApiError {
        ApiError::because(
            StatusCode::FORBIDDEN,
            BLOCKED,
            Reason::of(ReasonKind::Blocked),
        )
    }

    /// 400: the guard patterns in `field` are too slow to check every message, `slowest` the
    /// slowest of them.
    pub fn too_slow(field: &str, slowest: Option<String>) -> ApiError {
        let reason = Reason {
            field: Some(field.to_string()),
            detail: slowest,
            ..Reason::of(ReasonKind::Invalid)
        };
        ApiError::because(StatusCode::BAD_REQUEST, TOO_SLOW, reason)
    }

    /// 400: the config in the request value `field` has `problems`.
    pub fn problems(error: impl Into<String>, field: &str, problems: Vec<Problem>) -> ApiError {
        let reason = Reason {
            field: Some(field.to_string()),
            problems: Some(problems),
            ..Reason::of(ReasonKind::Invalid)
        };
        ApiError::because(StatusCode::BAD_REQUEST, error, reason)
    }

    /// An invalid value whose refusal also identifies the controlling feature.
    pub(super) fn invalid_control(
        error: impl Into<String>,
        field: &str,
        control: &str,
    ) -> ApiError {
        ApiError::because(
            StatusCode::BAD_REQUEST,
            error,
            Reason {
                field: Some(field.to_string()),
                ..Reason::by(ReasonKind::Invalid, control)
            },
        )
    }

    /// 429: the request needs a trust token of `kind` (`general` or `signin`), of at least
    /// `level` tries when it says. `X-Trust-Required` carries both.
    pub fn trust_required(kind: &str, level: Option<u64>) -> ApiError {
        let reason = Reason {
            retry_after: Some(300),
            detail: level.map(|n| format!("level={n}")),
            ..Reason::by(ReasonKind::TrustRequired, kind)
        };
        ApiError::because(
            StatusCode::TOO_MANY_REQUESTS,
            "This instance needs a newer version of the app",
            reason,
        )
    }

    /// 429: too many requests.
    pub fn rate(error: impl Into<String>, retry_after: Option<u64>) -> ApiError {
        let reason = Reason {
            retry_after,
            ..Reason::of(ReasonKind::Rate)
        };
        ApiError::because(StatusCode::TOO_MANY_REQUESTS, error, reason)
    }

    pub fn slowmode(wait: u64) -> ApiError {
        ApiError::because(
            StatusCode::TOO_MANY_REQUESTS,
            format!("Slow mode: wait {wait}s"),
            Reason {
                retry_after: Some(wait),
                ..Reason::by(ReasonKind::Rate, "slowmode")
            },
        )
    }

    /// A subscription ended because its source was removed or stopped publishing.
    pub fn ended(error: impl Into<String>, control: &str) -> ApiError {
        ApiError::because(
            StatusCode::CONFLICT,
            error,
            Reason::by(ReasonKind::Ended, control),
        )
    }

    /// Someone else changed it, or the name is taken.
    pub fn conflict(status: StatusCode, error: impl Into<String>) -> ApiError {
        ApiError::because(status, error, Reason::of(ReasonKind::Conflict))
    }

    /// 401: the session ended or was never there.
    pub fn sign_in(error: impl Into<String>) -> ApiError {
        ApiError::because(
            StatusCode::UNAUTHORIZED,
            error,
            Reason::of(ReasonKind::SignIn),
        )
    }

    /// 403: the caller lacks the permission, rank or membership `control`.
    pub fn perm(error: impl Into<String>, control: &str) -> ApiError {
        ApiError::because(
            StatusCode::FORBIDDEN,
            error,
            Reason::by(ReasonKind::Perm, control),
        )
    }

    /// 403: locked by `control` (a ban, a timeout, a pause or a suspension), until `until`
    /// when it is known.
    pub fn locked_by(error: impl Into<String>, control: &str, until: Option<i64>) -> ApiError {
        ApiError::locked_at(StatusCode::FORBIDDEN, error, control, until)
    }

    /// Refused until the caller confirms `control` for `channel`.
    pub fn confirm(
        status: StatusCode,
        error: impl Into<String>,
        control: &str,
        channel: i64,
    ) -> ApiError {
        let reason = Reason {
            channel: Some(channel),
            ..Reason::by(ReasonKind::Confirm, control)
        };
        ApiError::because(status, error, reason)
    }

    /// 503: the server can't do it right now.
    pub fn unavailable(error: impl Into<String>, retry_after: Option<u64>) -> ApiError {
        let reason = Reason {
            retry_after,
            ..Reason::of(ReasonKind::Unavailable)
        };
        ApiError::because(StatusCode::SERVICE_UNAVAILABLE, error, reason)
    }

    /// 403: this site requires it.
    pub fn forced(error: impl Into<String>) -> ApiError {
        ApiError::because(StatusCode::FORBIDDEN, error, Reason::of(ReasonKind::Forced))
    }

    /// 409: no encryption key that every copy of this site holds.
    pub fn keys(error: impl Into<String>) -> ApiError {
        ApiError::because(StatusCode::CONFLICT, error, Reason::of(ReasonKind::Keys))
    }

    /// 400: the setting `control` needs a service that is not running on this site.
    pub fn service(error: impl Into<String>, control: impl Into<Control>) -> ApiError {
        ApiError::because(
            StatusCode::BAD_REQUEST,
            error,
            Reason::named(ReasonKind::Service, control.into()),
        )
    }

    /// 409: end-to-end encryption must catch up first, as `control` says; `device` commits
    /// first, `epoch` is the group's.
    pub fn encryption(
        error: impl Into<String>,
        control: &str,
        device: Option<String>,
        epoch: Option<i64>,
    ) -> ApiError {
        let reason = Reason {
            device,
            epoch,
            ..Reason::by(ReasonKind::Encryption, control)
        };
        ApiError::because(StatusCode::CONFLICT, error, reason)
    }

    /// Whether the server failed, rather than the request being refused.
    pub fn failed(&self) -> bool {
        self.0.is_server_error()
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}

impl ApiError {
    /// The response of this error with `fields` beside `error` and `reason` in its body.
    pub fn with_fields(self, fields: serde_json::Map<String, serde_json::Value>) -> Response {
        let ApiError(status, error, reason) = self;
        let rule_message = reason.as_ref().and_then(|r| r.rule_message.clone());
        let setup = reason.as_ref().and_then(|r| r.setup.clone());
        let second_factor = reason.as_ref().and_then(|r| r.second_factor.clone());
        let body = serde_json::to_value(ApiErrorBody {
            error,
            reason: reason.map(|r| *r),
            rule_message,
            second_factor,
            setup,
        });
        match body {
            Ok(serde_json::Value::Object(mut body)) => {
                body.extend(fields);
                (status, axum::Json(serde_json::Value::Object(body))).into_response()
            }
            Ok(_) | Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let ApiError(status, error, reason) = self;
        let wait = reason.as_ref().and_then(|r| r.retry_after);
        let trust = reason
            .as_ref()
            .filter(|r| r.kind == ReasonKind::TrustRequired)
            .and_then(|r| {
                let kind = r.control.as_deref()?;
                Some(match &r.detail {
                    Some(level) => format!("{kind}; {level}"),
                    None => kind.to_string(),
                })
            });
        let reason = reason.map(|r| *r);
        let rule_message = reason.as_ref().and_then(|r| r.rule_message.clone());
        let setup = reason.as_ref().and_then(|r| r.setup.clone());
        let second_factor = reason.as_ref().and_then(|r| r.second_factor.clone());
        let asked = second_factor.as_ref().is_some_and(|step| !step.wrong);
        let insufficient_scope = status == StatusCode::FORBIDDEN && error == "insufficient_scope";
        let body = ApiErrorBody {
            error,
            reason,
            rule_message,
            second_factor,
            setup,
        };
        let mut res = (status, axum::Json(body)).into_response();
        if insufficient_scope {
            res.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                header::HeaderValue::from_static(r#"Bearer error="insufficient_scope""#),
            );
        }
        if asked {
            res.extensions_mut().insert(SecondFactorAsked);
        }
        if let Some(secs) = wait {
            res.headers_mut().insert(header::RETRY_AFTER, secs.into());
        }
        if let Some(value) = trust.and_then(|v| header::HeaderValue::from_str(&v).ok()) {
            res.headers_mut().insert("x-trust-required", value);
        }
        res
    }
}

/// Whether the database gave up waiting: for a connection, a lock or a statement.
fn timed_out(e: &sqlx::Error) -> bool {
    match e {
        sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed => true,
        sqlx::Error::Io(io) => io.kind() == std::io::ErrorKind::TimedOut,
        sqlx::Error::Database(db) => matches!(
            db.code().as_deref(),
            Some("57014" | "55P03" | "57P03" | "53300" | "5" | "6" | "261" | "262" | "517")
        ),
        _ => false,
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> ApiError {
        match timed_out(&e) {
            true => {
                tracing::warn!("the database did not answer in time: {e}");
                ApiError::unavailable(SERVER_BUSY, Some(1))
            }
            false => {
                tracing::error!("database error: {e}");
                ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    SERVER_ERROR.to_string(),
                    None,
                )
            }
        }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> ApiError {
        match e.downcast::<sqlx::Error>() {
            Ok(db) => db.into(),
            Err(e) => ApiError::internal(format_args!("{e:#}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{StatusCode, header};

    #[test]
    fn every_named_404_is_a_plain_denial_with_its_own_text() {
        use crate::api::access::{Missing, missing};
        let mut texts = std::collections::HashSet::new();
        for what in Missing::ALL {
            let denial = missing(what);
            assert_eq!(denial.status(), StatusCode::NOT_FOUND);
            assert_eq!(denial.error(), what.text());
            assert!(denial.reason().is_none());
            assert!(what.text().is_ascii() && !what.text().is_empty());
            assert!(texts.insert(what.text()), "{what:?}");
        }
    }

    #[test]
    fn every_credentials_401_has_its_own_plain_text() {
        use crate::api::access::{Login, refused_login};
        let mut texts = std::collections::HashSet::new();
        for why in Login::ALL {
            let refused = refused_login(why);
            assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(refused.error(), why.text());
            assert!(refused.reason().is_none());
            assert!(why.text().is_ascii() && texts.insert(why.text()), "{why:?}");
        }
    }

    #[test]
    fn a_denial_keeps_its_text_and_a_refusal_takes_another() {
        use super::ApiError;
        let denial = crate::api::access::not_found().retext("Unknown thing");
        assert_eq!(denial.error(), crate::api::access::NOT_FOUND);
        assert!(denial.reason().is_none());
        let slow = ApiError::rate("Slow down", Some(3)).retext("Too many lookups");
        assert_eq!(slow.error(), "Too many lookups");
        assert_eq!(slow.reason().and_then(|r| r.retry_after), Some(3));
    }

    #[test]
    fn controls_name_the_setting_key_or_the_limit_and_caps_are_not_settings() {
        use super::{Cap, Control};
        use rchat_settings::items as st;
        let name = |c: Control| c.name();
        assert_eq!(name((&st::FEATURE_CALLS).into()), "calls");
        assert_eq!(name((&st::UPLOAD_MAX_MIB).into()), "upload_max_mib");
        assert_eq!(
            name((&st::MESSAGE_SEARCH_CONCURRENT_LIMIT).into()),
            crate::api::search_limits::CONCURRENT
        );
        for cap in [
            Cap::UploadsPerAccount,
            Cap::UploadBufferShare,
            Cap::PreviewImages,
            Cap::P2pIdentityRecords,
            Cap::P2pIdentityRecordBytes,
            Cap::P2pBackupIdentities,
            Cap::JsonMaxMib,
            Cap::GuestGrants,
            Cap::BulkDeleteJobs,
            Cap::BrandImageBytes,
            Cap::SfuCalls,
            Cap::SigninBodyKib,
            Cap::BulkChangesBodyKib,
        ] {
            assert!(
                rchat_settings::ALL
                    .iter()
                    .all(|s| s.control() != cap.name()),
                "{} is a setting",
                cap.name()
            );
        }
    }
    use axum::response::IntoResponse;
    use serde_json::json;

    use super::{ApiError, Reason, ReasonKind, SERVER_BUSY, SERVER_ERROR};

    async fn sent(e: ApiError) -> (StatusCode, Option<String>, String) {
        let res = e.into_response();
        let wait = res
            .headers()
            .get(header::RETRY_AFTER)
            .map(|v| v.to_str().expect("header").to_string());
        let status = res.status();
        let body = axum::body::to_bytes(res.into_body(), 4096)
            .await
            .expect("body");
        (
            status,
            wait,
            String::from_utf8(body.to_vec()).expect("utf8"),
        )
    }

    #[tokio::test]
    async fn an_error_without_a_reason_has_only_the_error_field() {
        let plain = ApiError(StatusCode::NOT_FOUND, "Not found".to_string(), None);
        assert_eq!(
            sent(plain).await,
            (
                StatusCode::NOT_FOUND,
                None,
                r#"{"error":"Not found"}"#.to_string()
            )
        );
    }

    #[tokio::test]
    async fn server_failures_answer_without_their_cause() {
        let failed = ApiError::internal("PUT https://media.example.com/bucket/x: 403 Forbidden");
        assert_eq!(
            sent(failed).await,
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                None,
                json!({ "error": SERVER_ERROR, "reason": { "kind": "unavailable" } }).to_string()
            )
        );
        let mut files = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src"
        ))];
        let mut read = 0;
        while let Some(at) = files.pop() {
            if at.is_dir() {
                files.extend(
                    std::fs::read_dir(&at)
                        .expect("dir")
                        .map(|e| e.expect("entry").path()),
                );
                continue;
            }
            let text = std::fs::read_to_string(&at).expect("source");
            read += 1;
            assert!(
                !text.contains(concat!("INTERNAL_SERVER_ERROR, ", "e.to_string()")),
                "{}: a 500 that carries its cause",
                at.display()
            );
        }
        assert!(read > 50);
    }

    #[tokio::test]
    async fn a_reason_only_adds_a_field_after_the_error() {
        let refused = ApiError::off_site(
            StatusCode::NOT_FOUND,
            "Not found",
            &rchat_settings::items::SERVER_SEARCH,
        );
        assert_eq!(
            sent(refused).await,
            (
                StatusCode::NOT_FOUND,
                None,
                r#"{"error":"Not found","reason":{"kind":"off_site","control":"server_search"}}"#
                    .to_string()
            )
        );
        let full = ApiError::capacity(
            StatusCode::SERVICE_UNAVAILABLE,
            "Full",
            &rchat_settings::items::UPLOAD_BUFFER_MIB,
            Some(120),
        );
        assert_eq!(
            sent(full).await,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Some("120".to_string()),
                r#"{"error":"Full","reason":{"kind":"capacity","control":"upload_buffer_mib","retry_after":120}}"#
                    .to_string()
            )
        );
        let (_, wait, body) = sent(ApiError::rate("Slow down", Some(3))).await;
        assert_eq!(wait.as_deref(), Some("3"));
        assert_eq!(
            body,
            r#"{"error":"Slow down","reason":{"kind":"rate","retry_after":3}}"#
        );
        let (_, wait, _) = sent(ApiError::rate("Slow down", None)).await;
        assert_eq!(wait, None, "no header without a time");
    }

    #[test]
    fn every_kind_has_its_constructor() {
        let (not_found, forbidden) = (StatusCode::NOT_FOUND, StatusCode::FORBIDDEN);
        let made = [
            (
                ApiError::off_site(not_found, "a", &rchat_settings::items::FEATURE_CALLS),
                "off_site",
            ),
            (
                ApiError::off_account(not_found, "a", &rchat_settings::items::FEATURE_CALLS),
                "off_account",
            ),
            (ApiError::off_server(forbidden, "a", "calls"), "off_server"),
            (
                ApiError::off_channel(forbidden, "a", "calls"),
                "off_channel",
            ),
            (ApiError::off_app(forbidden, "a", "calls"), "off_app"),
            (ApiError::app(forbidden, "a"), "app"),
            (
                ApiError::limit(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "a",
                    &rchat_settings::items::FEATURE_CALLS,
                ),
                "limit",
            ),
            (
                ApiError::capacity(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "a",
                    &rchat_settings::items::FEATURE_CALLS,
                    None,
                ),
                "capacity",
            ),
            (ApiError::invalid("a", "name"), "invalid"),
            (ApiError::rate("a", None), "rate"),
            (ApiError::conflict(StatusCode::CONFLICT, "a"), "conflict"),
            (ApiError::sign_in("a"), "sign_in"),
            (ApiError::unavailable("a", None), "unavailable"),
            (ApiError::perm("a", "calls"), "perm"),
            (ApiError::locked_by("a", "calls", Some(9)), "locked"),
            (ApiError::confirm(forbidden, "a", "calls", 7), "confirm"),
            (ApiError::forced("a"), "forced"),
            (ApiError::keys("a"), "keys"),
            (
                ApiError::trust_required("general", None).retext("a"),
                "trust_required",
            ),
            (
                ApiError::service("a", &rchat_settings::items::FEATURE_CALLS),
                "service",
            ),
            (ApiError::ended("a", "calls"), "ended"),
            (
                ApiError::encryption("a", "calls", Some("d".to_string()), Some(3)),
                "encryption",
            ),
        ];
        let mut kinds = Vec::new();
        for (ApiError(status, error, reason), kind) in made {
            let reason = *reason.expect(kind);
            let wire = serde_json::to_value(&reason).expect("json");
            assert_eq!(wire["kind"], json!(kind));
            assert_eq!(error, "a");
            let controlled = matches!(
                reason.kind,
                ReasonKind::OffSite
                    | ReasonKind::OffAccount
                    | ReasonKind::OffServer
                    | ReasonKind::OffChannel
                    | ReasonKind::OffApp
                    | ReasonKind::Limit
                    | ReasonKind::Capacity
                    | ReasonKind::Confirm
                    | ReasonKind::Perm
                    | ReasonKind::Locked
                    | ReasonKind::Ended
                    | ReasonKind::Service
                    | ReasonKind::Encryption
            );
            assert_eq!(
                reason.control.as_deref(),
                match reason.kind {
                    ReasonKind::TrustRequired => Some("general"),
                    _ => controlled.then_some("calls"),
                },
                "{kind}"
            );
            assert_eq!(
                reason.channel,
                (reason.kind == ReasonKind::Confirm).then_some(7),
                "{kind}"
            );
            assert_eq!(
                reason.field.as_deref(),
                (reason.kind == ReasonKind::Invalid).then_some("name"),
                "{kind}"
            );
            assert_eq!(
                reason.until,
                (reason.kind == ReasonKind::Locked).then_some(9),
                "{kind}"
            );
            let fixed = match reason.kind {
                ReasonKind::Invalid | ReasonKind::Service => Some(StatusCode::BAD_REQUEST),
                ReasonKind::Rate | ReasonKind::TrustRequired => Some(StatusCode::TOO_MANY_REQUESTS),
                ReasonKind::SignIn => Some(StatusCode::UNAUTHORIZED),
                ReasonKind::Unavailable => Some(StatusCode::SERVICE_UNAVAILABLE),
                ReasonKind::Perm | ReasonKind::Locked => Some(StatusCode::FORBIDDEN),
                ReasonKind::Forced => Some(StatusCode::FORBIDDEN),
                ReasonKind::Keys | ReasonKind::Ended | ReasonKind::Encryption => {
                    Some(StatusCode::CONFLICT)
                }
                ReasonKind::OffSite
                | ReasonKind::OffAccount
                | ReasonKind::OffServer
                | ReasonKind::OffChannel
                | ReasonKind::OffApp
                | ReasonKind::App
                | ReasonKind::Limit
                | ReasonKind::Capacity
                | ReasonKind::Conflict
                | ReasonKind::Confirm
                | ReasonKind::Blocked => None,
            };
            if let Some(fixed) = fixed {
                assert_eq!(status, fixed, "{kind}");
            }
            let back: Reason = serde_json::from_value(wire).expect("reads back");
            assert_eq!(back, reason);
            kinds.push(kind);
        }
        kinds.sort();
        kinds.dedup();
        assert_eq!(kinds.len(), 22);
    }

    #[test]
    fn rate_limits_and_limits_say_their_kind() {
        use crate::api::budget::{SLOW_DOWN, slow_down};
        let ApiError(status, error, reason) = slow_down();
        assert_eq!(
            (status, error.as_str()),
            (StatusCode::TOO_MANY_REQUESTS, SLOW_DOWN)
        );
        assert_eq!(
            serde_json::to_value(reason).expect("json"),
            json!({"kind": "rate"})
        );
        let ApiError(status, error, reason) = crate::api::media::json_over(2 * 1024 * 1024);
        assert_eq!(
            (status, error.as_str()),
            (StatusCode::PAYLOAD_TOO_LARGE, "JSON exceeds 2MB limit")
        );
        assert_eq!(
            serde_json::to_value(reason).expect("json"),
            json!({"kind": "limit", "control": "json_max_mib"})
        );
    }

    #[derive(Debug)]
    struct Coded(&'static str);

    impl std::fmt::Display for Coded {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "relation secret_table: code {}", self.0)
        }
    }

    impl std::error::Error for Coded {}

    impl sqlx::error::DatabaseError for Coded {
        fn message(&self) -> &str {
            "relation secret_table"
        }

        fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some(self.0.into())
        }

        fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
            self
        }

        fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
            self
        }

        fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
            self
        }

        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
    }

    fn coded(code: &'static str) -> sqlx::Error {
        sqlx::Error::Database(Box::new(Coded(code)))
    }

    #[test]
    fn database_errors_answer_without_their_text() {
        let failed = [
            sqlx::Error::Protocol("relation secret_table".to_string()),
            sqlx::Error::RowNotFound,
            sqlx::Error::ColumnNotFound("secret_table".to_string()),
            coded("23505"),
            coded("42P01"),
            coded("1"),
        ];
        for e in failed {
            let shown = e.to_string();
            let ApiError(status, error, reason) = e.into();
            assert_eq!(
                (status, error.as_str(), reason),
                (StatusCode::INTERNAL_SERVER_ERROR, SERVER_ERROR, None),
                "{shown}"
            );
        }
        let waited = [
            sqlx::Error::PoolTimedOut,
            sqlx::Error::PoolClosed,
            sqlx::Error::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "secret")),
            coded("57014"),
            coded("55P03"),
            coded("5"),
            coded("517"),
        ];
        for e in waited {
            let shown = e.to_string();
            let ApiError(status, error, reason) = e.into();
            assert_eq!(
                (status, error.as_str()),
                (StatusCode::SERVICE_UNAVAILABLE, SERVER_BUSY),
                "{shown}"
            );
            let reason = *reason.expect("a reason");
            assert_eq!(reason.kind, ReasonKind::Unavailable);
            assert_eq!(
                (reason.control, reason.field, reason.retry_after),
                (None, None, Some(1))
            );
        }
        let wrapped: ApiError = anyhow::Error::from(coded("42P01")).into();
        assert_eq!(wrapped.1, SERVER_ERROR);
        let wrapped: ApiError = anyhow::Error::from(sqlx::Error::PoolTimedOut).into();
        assert_eq!(wrapped.0, StatusCode::SERVICE_UNAVAILABLE);
        let other: ApiError = anyhow::anyhow!("key file /etc/secret is bad").into();
        assert_eq!(
            (other.0, other.1.as_str()),
            (StatusCode::INTERNAL_SERVER_ERROR, SERVER_ERROR)
        );
        for text in [SERVER_ERROR, SERVER_BUSY] {
            assert!(text.is_ascii() && !text.contains("secret"));
        }
        assert!(ApiError::from(sqlx::Error::PoolTimedOut).failed());
        assert!(ApiError::from(sqlx::Error::RowNotFound).failed());
        assert!(!ApiError(StatusCode::NOT_FOUND, String::new(), None).failed());
    }
}
