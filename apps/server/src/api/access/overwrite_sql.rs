//! Channel permissions evaluated inside SQL, for statements that must read the channels, their
//! rules and the viewer's roles in one go. Every expression is about the `channels` row named
//! `c` and reads each rule the way `PermRow::evaluated` does.

use crate::api::SettingsExt as _;
use rchat_perms::masks::{BASE, HISTORY, SEND_GROUP, VIEW};
use rchat_perms::{Mask, eval};

use super::joining::{Joined, ROOM_SQL, Room};
use super::perms::EVERYONE;
use crate::api::Settings;
use crate::api::features::Feature;

/// The signed-in viewer of a statement: the SQL expression of their lowercase username, with
/// which stored gates make a member wait under the site's settings.
pub struct SqlViewer<'a> {
    name: &'a str,
    provider: bool,
    waiting: &'static str,
    /// What a waiting member views, as SQL about the `channels` row `c`, where it is known;
    /// else whether servers show waiting rooms at all.
    seen: Result<String, bool>,
}

impl<'a> SqlViewer<'a> {
    /// The viewer of a statement about one server, whose gate there is `joined` and who is
    /// limited to `room` while they wait.
    pub(super) fn member(name: &'a str, joined: Joined, room: Option<&Room>) -> SqlViewer<'a> {
        SqlViewer {
            name,
            provider: false,
            waiting: match joined.waits() {
                true => "(0, 1, 2, 3)",
                false => "(-1)",
            },
            seen: match room {
                Some(room) => Ok(room.sql()),
                None => Err(false),
            },
        }
    }

    pub fn with_provider(mut self, met: bool) -> Self {
        self.provider = met;
        self
    }

    /// The viewer of a statement over many servers.
    pub fn of(name: &'a str, settings: &Settings) -> SqlViewer<'a> {
        SqlViewer {
            name,
            provider: false,
            waiting: Joined::waiting_sql(settings),
            seen: Err(settings.on(Feature::ServerOnboarding)),
        }
    }
}

/// The flag column a rule stored with flags only answers `bit` from.
fn flag(bit: Mask) -> Option<&'static str> {
    match bit {
        VIEW => Some("can_view"),
        HISTORY => Some("can_read_history"),
        b if b & SEND_GROUP != 0 => Some("can_send"),
        _ => None,
    }
}

const FLAGS_ONLY: &str = "ow.allow = 0 AND ow.deny = 0";

fn allows(bit: Mask) -> String {
    let derived = match flag(bit) {
        Some(col) => format!("ow.{col} <> 0"),
        None => "1 = 0".to_string(),
    };
    format!("(CASE WHEN {FLAGS_ONLY} THEN {derived} ELSE (ow.allow & {bit}) <> 0 END)")
}

fn denies(bit: Mask) -> String {
    let derived = match flag(bit) {
        Some(col) => format!("ow.{col} = 0"),
        None => "1 = 0".to_string(),
    };
    format!("(CASE WHEN {FLAGS_ONLY} THEN {derived} ELSE (ow.deny & {bit}) <> 0 END)")
}

fn any(rule: &str) -> String {
    format!("EXISTS(SELECT 1 FROM channel_perms ow WHERE ow.channel_id = c.id AND {rule})")
}

fn restrict(bit: Mask) -> &'static str {
    match bit {
        VIEW => "c.restrict_view = 0 AND ",
        b if b & SEND_GROUP != 0 => "c.restrict_send = 0 AND ",
        _ => "",
    }
}

fn everyone_bits() -> String {
    format!(
        "(SELECT COALESCE(ows.everyone_perms, {}) FROM servers ows WHERE ows.name = c.server)",
        eval::DEFAULT_EVERYONE
    )
}

fn stage(bit: Mask, base: &str) -> String {
    let everyone = format!("ow.subject = '{EVERYONE}' AND ");
    format!(
        "({}({} OR ({base} AND NOT {})))",
        restrict(bit),
        any(&format!("{everyone}{}", allows(bit))),
        any(&format!("{everyone}{}", denies(bit))),
    )
}

/// Whether the channel gives `bit` to everyone before any role or member rule, as SQL.
pub fn everyone_stage_sql(bit: Mask) -> String {
    stage(bit, &format!("({} & {bit}) <> 0", everyone_bits()))
}

/// Whether some role or member rule of the channel denies `bit`, as SQL.
pub fn denied_to_some_sql(bit: Mask) -> String {
    any(&format!("ow.subject <> '{EVERYONE}' AND {}", denies(bit)))
}

/// Whether not everyone in the server views the channel, as SQL.
pub fn private_sql() -> String {
    format!(
        "(NOT {} OR {})",
        everyone_stage_sql(VIEW),
        denied_to_some_sql(VIEW)
    )
}

/// Whether the account `viewer` holds `bit` in the channel, as SQL. For someone who does not
/// manage channels: the caller lets managers pass. `None` is a guest. Bits other than View
/// still need View, which the caller tests. A member who waits to be let in reads what a guest
/// would, or their server's waiting room; a statement over many servers shows them, and anyone
/// who is not a member, nothing of a server with a waiting room.
pub fn overwrite_sql(bit: Mask, viewer: Option<&SqlViewer<'_>>) -> String {
    let Some(SqlViewer {
        name,
        provider,
        waiting,
        seen,
    }) = viewer
    else {
        return everyone_stage_sql(bit);
    };
    debug_assert!(bit & BASE != 0);
    let own = format!("ow.subject = 'u:' || {name}");
    let overrides = format!("NOT ({FLAGS_ONLY}) AND ow.mode = 'override'");
    let union = format!(
        "(({own} AND NOT ({overrides})) OR ow.subject IN (SELECT 'r:' || CAST(owu.role_id AS TEXT) FROM user_roles owu WHERE owu.server = c.server AND owu.username = {name}))"
    );
    let active = match *provider {
        true => "1=1".to_string(),
        false => format!(
            "(owr.requires_totp=0 OR EXISTS (SELECT 1 FROM users owa WHERE owa.username={name} AND owa.totp_at IS NOT NULL))"
        ),
    };
    let grants = format!(
        "(({own} AND NOT ({overrides})) OR ow.subject IN (SELECT 'r:' || CAST(owu.role_id AS TEXT) FROM user_roles owu JOIN roles owr ON owr.id=owu.role_id WHERE owu.server=c.server AND owu.username={name} AND {active}))"
    );
    let base = format!(
        "(({} & {bit}) <> 0 OR EXISTS(SELECT 1 FROM user_roles owu JOIN roles owr ON owr.id = owu.role_id WHERE owu.server = c.server AND owu.username = {name} AND (owr.perms & {bit}) <> 0 AND {active}))",
        everyone_bits()
    );
    let (allow, deny) = (allows(bit), denies(bit));
    let waits = format!(
        "EXISTS(SELECT 1 FROM members gm WHERE gm.server = c.server AND gm.username = {name} AND gm.gate IN {waiting})"
    );
    let waiting_sees = match seen {
        Ok(room) => room.clone(),
        Err(true) => format!("NOT {ROOM_SQL} AND {}", everyone_stage_sql(bit)),
        Err(false) => everyone_stage_sql(bit),
    };
    let visits = match seen {
        Err(true) => format!(
            "NOT EXISTS(SELECT 1 FROM members vm WHERE vm.server = c.server AND vm.username = {name}) AND {ROOM_SQL}"
        ),
        Ok(_) | Err(false) => "1 = 0".to_string(),
    };
    format!(
        "(CASE WHEN {waits} THEN CASE WHEN {waiting_sees} THEN 1 ELSE 0 END WHEN {visits} THEN 0 WHEN {} THEN 1 WHEN {} THEN 0 WHEN {} THEN 1 WHEN {} THEN 0 WHEN {} THEN 1 ELSE 0 END = 1)",
        any(&format!("{own} AND {overrides} AND {allow}")),
        any(&format!("{own} AND {overrides} AND {deny}")),
        any(&format!("{grants} AND {allow}")),
        any(&format!("{union} AND {deny}")),
        stage(bit, &base),
    )
}
