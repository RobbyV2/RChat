//! The account's security notices: what happened to its sign-in and its codes, told to the
//! account alone. A sign-in with the backup phrase or a recovery code also alerts every live
//! connection of the account at once.

use sqlx::AnyConnection;

use crate::api::ApiError;
use crate::api::notices::{self, NewNotice, Notice, NoticeKind};
use crate::api::sessions::RequestClient;
use crate::state::AppState;
use crate::ws::WsEvent;

pub use rchat_wire::Alert;

/// Something to tell the account about its security.
pub(crate) enum Security {
    CodesOn,
    CodesOff,
    AdminTwoFactorReset,
    SiteAdminChanged(bool),
    AdminPasswordReset,
    AdminSignOut,
    NewRecoveryCodes,
    PersonalToken {
        name: String,
        never: bool,
        rotated: bool,
    },
    /// A recovery code confirmed a change; `left` unused.
    RecoveryCodeUsed {
        left: i64,
    },
    /// A sign-in that used the backup phrase.
    PhraseSignIn,
    /// A sign-in that used a recovery code; `left` unused.
    RecoveryCodeSignIn {
        left: i64,
    },
    /// The third wrong code of a day after the right password.
    WrongCodes,
    /// This device skips the code for `days`.
    NewDevice {
        days: i64,
    },
}

impl Security {
    fn text(&self, label: &str) -> String {
        match self {
            Security::CodesOn => {
                "Two-factor was turned on. Keep your recovery codes somewhere safe.".to_string()
            }
            Security::AdminTwoFactorReset => "A site admin reset your two-factor.".to_string(),
            Security::SiteAdminChanged(true) => "You can now manage this site.".to_string(),
            Security::SiteAdminChanged(false) => "You're no longer a site admin here.".to_string(),
            Security::AdminPasswordReset => "Another site admin reset your password.".to_string(),
            Security::AdminSignOut => "Another site admin signed you out.".to_string(),
            Security::PersonalToken {
                name,
                never,
                rotated,
            } => {
                let action = if *rotated { "rotated" } else { "created" };
                let expiry = if *never { " It never expires." } else { "" };
                format!(
                    "Personal token \"{name}\" was {action}.{expiry} If this wasn't you, revoke it in Settings."
                )
            }
            Security::CodesOff => "Two-factor was turned off.".to_string(),
            Security::NewRecoveryCodes => {
                "New recovery codes were made. The old ones stopped working.".to_string()
            }
            Security::RecoveryCodeUsed { left } => {
                format!("A recovery code was used. {left} left.")
            }
            Security::PhraseSignIn => format!(
                "Someone signed in with your backup phrase on {label}. If it wasn't you, change your password."
            ),
            Security::RecoveryCodeSignIn { left } => format!(
                "A recovery code was used to sign in on {label}. {left} left. If it wasn't you, change your password."
            ),
            Security::WrongCodes => {
                "Someone entered your password but not the right code. Change your password."
                    .to_string()
            }
            Security::NewDevice { days } => {
                format!("You can skip the sign-in code on {label} for {days} days.")
            }
        }
    }

    fn alert(&self) -> Option<Alert> {
        match self {
            Security::AdminTwoFactorReset => Some(Alert::AdminTwoFactorReset),
            Security::PhraseSignIn => Some(Alert::PhraseSignIn),
            Security::RecoveryCodeSignIn { left: _ } => Some(Alert::RecoveryCodeSignIn),
            Security::CodesOn
            | Security::SiteAdminChanged(_)
            | Security::AdminPasswordReset
            | Security::AdminSignOut
            | Security::CodesOff
            | Security::NewRecoveryCodes
            | Security::PersonalToken { .. }
            | Security::RecoveryCodeUsed { left: _ }
            | Security::WrongCodes
            | Security::NewDevice { days: _ } => None,
        }
    }
}

/// A security notice written in a transaction, sent once it is committed.
#[must_use = "send it after the commit"]
pub(crate) struct Written {
    username: String,
    notice: Notice,
    alert: Option<Alert>,
}

/// Writes `event` as a security notice of `username` on `conn`.
pub(crate) async fn write(
    conn: &mut AnyConnection,
    username: &str,
    event: Security,
) -> Result<Written, ApiError> {
    let text = event.text(&RequestClient::label());
    let notice = notices::insert(
        conn,
        &NewNotice {
            username,
            server: None,
            channel_id: None,
            kind: NoticeKind::Security,
            text: &text,
            jump: None,
        },
    )
    .await?;
    Ok(Written {
        username: username.to_string(),
        notice,
        alert: event.alert(),
    })
}

impl Written {
    /// Sends the committed notice to the account's connections, with its alert.
    pub(crate) fn send(self, state: &AppState) {
        let Written {
            username,
            notice,
            alert,
        } = self;
        notices::announce(state, &username, notice);
        if let Some(kind) = alert {
            state
                .hub
                .broadcast(WsEvent::SecurityNotice { username, kind });
        }
    }
}

/// `write` and `send` in a transaction of its own.
pub(crate) async fn tell(
    state: &AppState,
    username: &str,
    event: Security,
) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    let written = write(&mut tx, username, event).await?;
    tx.commit().await?;
    written.send(state);
    Ok(())
}
