use serde::{Deserialize, Serialize};

/// What kind of error it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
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
    // Cross-instance server admission and availability.
    ServersOutOff,
    AccountNotAllowed,
    HostNotAllowed,
    RemoteServerCap,
    ServersInOff,
    HostRefused,
    ServerClosed,
    ServerListsOnly,
    HostBanned,
    Banned,
    NameTakenHere,
    RemoteMemberCap,
    Encrypted,
    Unreachable,
    Halted,
    Busy,
}

/// Why a request was refused, for programs. An error without one is a denial about a server,
/// channel or message the caller can't open, an error that has no kind yet, or an answer of an
/// older server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Reason {
    /// The kind of error.
    pub kind: ReasonKind,
    /// The setting or limit that refused: a key of `GET /api/v1/settings`, or a limit's name
    /// such as `upload_max_mib`. For `confirm`, what to confirm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(example = "server_search"))]
    pub control: Option<String>,
    /// Effective numeric limit for the caller when an account limit is reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<u32>,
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct SecondFactorStep {
    /// Local account name after the first proof, including when the spelling used to sign in differs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(required = false))]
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

/// One value that is wrong in a config: where, as a dotted path into it, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Problem {
    /// The dotted path of the value, such as `questions.0.title`.
    pub path: String,
    /// Why, such as `too_long`, `unknown_channel` or `gives_permissions`.
    pub reason: String,
}

impl Reason {
    pub fn of(kind: ReasonKind) -> Reason {
        Reason {
            kind,
            control: None,
            value: None,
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

    pub fn by(kind: ReasonKind, control: &str) -> Reason {
        Reason {
            control: Some(control.to_string()),
            ..Reason::of(kind)
        }
    }
}

/// The JSON body of every error the API itself returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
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
    #[cfg_attr(feature = "schema", schema(required = false))]
    pub second_factor: Option<SecondFactorStep>,
    /// For a restricted account, the protections to set up first.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(required = false))]
    pub setup: Option<Vec<String>>,
}

/// The HTTP status and the structured refusal received from an instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub body: ApiErrorBody,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.body.error)
    }
}

impl std::error::Error for ApiError {}
