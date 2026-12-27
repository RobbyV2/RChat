#![forbid(unsafe_code)]

pub mod account;
pub mod api;
pub mod clean;
pub mod command;
pub mod files;
pub mod instance;
pub mod output;
pub mod seal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Exit {
    Ok = 0,
    Error = 1,
    Usage = 2,
    Missing = 3,
    SignIn = 4,
    Refused = 5,
    Busy = 6,
    Conflict = 7,
    Unreachable = 8,
    Server = 9,
    Cancelled = 10,
    Disabled = 11,
    NeedsApp = 12,
    Partial = 13,
    UnknownOutcome = 14,
    Limit = 15,
}

pub fn exit_for(status: u16, reason: Option<&str>) -> Exit {
    if status == 404 {
        return Exit::Missing;
    }
    if (200..300).contains(&status) {
        return Exit::Ok;
    }
    match reason {
        Some("off_site" | "off_account" | "off_server") => Exit::Disabled,
        Some("limit") => Exit::Limit,
        Some("capacity" | "rate") => Exit::Busy,
        Some("invalid") => Exit::Usage,
        Some("conflict") => Exit::Conflict,
        Some("sign_in") => Exit::SignIn,
        Some("unavailable") => Exit::Server,
        _ => match status {
            400 | 422 => Exit::Usage,
            401 => Exit::SignIn,
            403 => Exit::Refused,
            409 => Exit::Conflict,
            429 => Exit::Busy,
            500..=599 => Exit::Server,
            _ => Exit::Error,
        },
    }
}
