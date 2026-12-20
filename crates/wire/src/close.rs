/// Close codes of realtime connections closed for a limit: the user opened more than
/// `CONNS_PER_USER` at once (this, the oldest, was closed; reconnect only when used again), or
/// opened too many in a short time (retry later, like a 429).
pub const CLOSE_TOO_MANY: (u16, &str) = (4008, "Too many open connections for this account");
pub const CLOSE_TOO_OFTEN: (u16, &str) = (4029, "Too many connection attempts, try again later");
/// Close codes of realtime connections from an address with too many open (as guests), and
/// of connections that sent no `auth` frame in time.
pub const CLOSE_TOO_MANY_ADDR: (u16, &str) = (
    4029,
    "Too many open connections from this address, try again later",
);
/// Close code of guest connections past the guest connections of the whole instance.
pub const CLOSE_TOO_MANY_GUESTS: (u16, &str) = (
    4029,
    "Too many guest connections right now, try again later",
);
pub const CLOSE_NO_AUTH: (u16, &str) = (4001, "No auth frame in time");
/// Close code of a realtime connection whose session must change its temporary password
/// first.
pub const CLOSE_PASSWORD_CHANGE: (u16, &str) = (4403, "password_change");
