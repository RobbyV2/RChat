use serde::{Deserialize, Serialize};

pub const DAY: i64 = 86400;
pub const MEDIA_TTL_SECS: i64 = DAY;
/// Shortest custom time a server can keep its files, in seconds (1 hour).
pub const CUSTOM_MIN: i64 = 3600;
/// Longest custom time, in seconds (365 days).
pub const CUSTOM_MAX: i64 = 365 * DAY;

/// How a server keeps uploaded files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum ExpiryMode {
    /// The instance's time (`limits.media_retention_secs`, 1 day).
    Default,
    /// `seconds` after upload.
    Custom,
    /// Kept until removed, when the instance allows it (`upload_expiry_max_days` is 0).
    Never,
}

/// A server's choice for how long uploaded files stay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct UploadExpiry {
    /// `default`, `custom` or `never`.
    pub mode: ExpiryMode,
    /// Seconds after upload for `custom`, 3600 (1 hour) to 31536000 (365 days); `null`
    /// otherwise.
    #[serde(default)]
    pub seconds: Option<i64>,
}

impl UploadExpiry {
    pub const DEFAULT: UploadExpiry = UploadExpiry {
        mode: ExpiryMode::Default,
        seconds: None,
    };

    /// From `servers.upload_expiry`: `NULL` the instance default, 0 never, else seconds.
    pub fn from_stored(value: Option<i64>) -> UploadExpiry {
        match value {
            None => UploadExpiry::DEFAULT,
            Some(0) => UploadExpiry {
                mode: ExpiryMode::Never,
                seconds: None,
            },
            Some(s) => UploadExpiry {
                mode: ExpiryMode::Custom,
                seconds: Some(s),
            },
        }
    }

    pub fn stored(self) -> Option<i64> {
        let UploadExpiry { mode, seconds } = self;
        match mode {
            ExpiryMode::Default => None,
            ExpiryMode::Never => Some(0),
            ExpiryMode::Custom => seconds,
        }
    }

    /// The `media.ttl` of a file posted in a server with this choice, under the instance cap
    /// (`cap_days`, 0 for none): `None` for the instance default, `Some(0)` kept until removed,
    /// else seconds after upload.
    pub fn ttl(self, cap_days: i64) -> Option<i64> {
        let cap = cap_days.max(0) * DAY;
        let UploadExpiry { mode, seconds } = self;
        match mode {
            ExpiryMode::Default => None,
            ExpiryMode::Never if cap > 0 => Some(cap),
            ExpiryMode::Never => Some(0),
            ExpiryMode::Custom => seconds.map(|s| match cap > 0 && s > cap {
                true => cap,
                false => s,
            }),
        }
    }

    /// Seconds a file stays under this choice with no cap, to compare two choices: the largest
    /// number when it is kept until removed.
    pub fn span(self) -> i64 {
        match self.ttl(0) {
            None => MEDIA_TTL_SECS,
            Some(0) => i64::MAX,
            Some(s) => s,
        }
    }

    /// Seconds a new file stays, `None` when it is kept until removed.
    pub fn lifetime(self, cap_days: i64) -> Option<i64> {
        match self.ttl(cap_days) {
            None => Some(MEDIA_TTL_SECS),
            Some(0) => None,
            Some(s) => Some(s),
        }
    }
}

/// When a file uploaded at `uploaded_at` with `media.ttl` value `ttl` goes, `None` if kept.
pub fn deadline(uploaded_at: i64, ttl: Option<i64>) -> Option<i64> {
    match ttl {
        None => Some(uploaded_at + MEDIA_TTL_SECS),
        Some(0) => None,
        Some(s) => Some(uploaded_at + s),
    }
}

/// Whether a `media.ttl` keeps a file longer than the instance default.
pub fn extends(ttl: Option<i64>) -> bool {
    match ttl {
        None => false,
        Some(0) => true,
        Some(s) => s > MEDIA_TTL_SECS,
    }
}

/// What is wrong with `choice` under the instance cap `cap_days` (0 for none), if anything.
pub fn refusal(choice: UploadExpiry, cap_days: i64) -> Result<(), String> {
    let UploadExpiry { mode, seconds } = choice;
    match (mode, seconds) {
        (ExpiryMode::Custom, Some(s)) if (CUSTOM_MIN..=CUSTOM_MAX).contains(&s) => {}
        (ExpiryMode::Custom, _) => return Err("Choose a time from 1 hour to 365 days".to_string()),
        (ExpiryMode::Default | ExpiryMode::Never, None) => {}
        (ExpiryMode::Default | ExpiryMode::Never, Some(_)) => {
            return Err("Only a custom expiry takes seconds".to_string());
        }
    }
    match cap_days > 0 && (mode == ExpiryMode::Never || seconds.is_some_and(|s| s > cap_days * DAY))
    {
        true => {
            let days = match cap_days {
                1 => "1 day".to_string(),
                n => format!("{n} days"),
            };
            Err(format!("This instance keeps files at most {days}"))
        }
        false => Ok(()),
    }
}
