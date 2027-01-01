//! A member's way into a server with onboarding: what they agree to and answer when they join and
//! later, what is still missing, and their admission.

pub(crate) mod guide;
pub(crate) mod proof;

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, State};
use rchat_automation::model::Id;
use rchat_automation::onboarding::{
    self as onb, Answers, Application, Facts, Gate, Hold, HoldKind, Missing, Onboarding,
};
use rchat_settings::features::ServerOnboarding as Switch;
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::problem;
use crate::api::access::switches::On;
use crate::api::access::{Proof, ServerAccess, plain_member_perms_in, resolve_server};
use crate::api::features::Feature;
use crate::api::servers::announce_join;
use crate::api::system_messages::{SystemKind, post_system};
use crate::api::{ApiError, ApiErrorBody, Authed, Settings};
use crate::crypt::copies;
use crate::db::{Db, lock_server};
use crate::state::AppState;
use crate::ws::WsEvent;

/// What a joiner sends for a server with onboarding when they join.
#[derive(Clone, Debug, Default, Deserialize, ToSchema)]
#[serde(default)]
pub struct JoinOnboarding {
    /// The version of the rules the joiner agreed to; an older one counts as not agreed.
    pub rules_version: Option<u32>,
    /// The ids of the picked choices, by question id.
    #[schema(value_type = HashMap<String, Vec<String>>)]
    pub answers: Answers,
    /// The answers to the application, by prompt id.
    #[schema(value_type = HashMap<String, String>)]
    pub application: Application,
}

/// How a membership starts: asked for what the server's onboarding needs, with what the joiner
/// sent, or made for them (staff and single sign-on groups), which asks for nothing.
#[derive(Clone, Copy)]
pub(crate) enum Joining<'a> {
    Asked(Option<&'a JoinOnboarding>),
    Managed,
}

pub use rchat_wire::GateState;

/// A member who isn't let in yet: where they stand and what is left.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct MemberGate {
    /// Where the member stands.
    pub state: GateState,
    /// What is left, in the order it is shown: objects with a `kind` (`held` with `hold`, `by`
    /// and `at`; `account_age` and `member_time` with `ready_at`; `backup_phrase`; `sso`; `totp`; `pow`
    /// with `work`; `rules` with `version`; `questions` and `application` with `ids`;
    /// `approval`).
    #[schema(value_type = Vec<Object>)]
    pub missing: Vec<Missing>,
}

/// The caller's own onboarding in a server.
#[derive(Clone, Debug, PartialEq, Serialize, ToSchema)]
pub struct MyOnboarding {
    /// Where the caller stands.
    pub state: GateState,
    /// What is left, in the order it is shown (see `MemberGate.missing`); empty once they are in.
    #[schema(value_type = Vec<Object>)]
    pub missing: Vec<Missing>,
    /// The version of the rules they agreed to.
    pub rules_version: Option<u32>,
    /// The version of the rules they are asked to agree to, while they are behind it (shown as
    /// a banner to members who are in).
    pub rules_due: Option<u32>,
    /// Their picks, by question id.
    #[schema(value_type = HashMap<String, Vec<String>>)]
    pub answers: Answers,
    /// Their application, by prompt id.
    #[schema(value_type = HashMap<String, String>)]
    pub application: Application,
    /// Which channels to show in the sidebar.
    #[schema(required = false)]
    pub mode: guide::ChannelMode,
    /// Default and answer channels, with the caller's own additions and removals applied.
    #[schema(required = false)]
    pub picked: Vec<i64>,
    /// When the caller first opened the welcome screen, in Unix seconds.
    #[schema(required = false)]
    pub welcome_seen_at: Option<i64>,
    /// Whether this new member is due their first welcome.
    #[schema(required = false)]
    pub welcome_due: bool,
    /// Completed to-do ids from the current server guide, in guide order.
    #[schema(required = false)]
    pub todos: Vec<String>,
    /// Roles their answers gave in this call.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roles_added: Vec<i64>,
    /// Roles onboarding took back in this call because the answers no longer give them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roles_removed: Vec<i64>,
}

/// What a server keeps of a member's onboarding.
#[derive(Clone, Debug, Default)]
pub(super) struct Kept {
    pub(super) rules_version: Option<u32>,
    pub(super) answers: Answers,
    pub(super) granted: Vec<i64>,
    pub(super) application: Application,
    pub(super) approved: bool,
    pub(super) approval_required: bool,
    pub(super) hold: Option<Hold>,
    pub(super) grandfathered: bool,
    mode: guide::ChannelMode,
    welcome_seen_at: Option<i64>,
    todos: Vec<String>,
    pow_at: Option<i64>,
}

impl Kept {
    /// What a member who has no row yet counts as: one who was there before onboarding.
    pub(super) fn present() -> Kept {
        Kept {
            grandfathered: true,
            ..Kept::default()
        }
    }
}

fn hold_kind(word: &str) -> HoldKind {
    match word {
        "automation" => HoldKind::Automation,
        "approval_window" => HoldKind::ApprovalWindow,
        _ => HoldKind::Moderator,
    }
}

fn parsed<T: serde::de::DeserializeOwned>(text: Option<String>) -> Option<T> {
    text.and_then(|t| serde_json::from_str(&t).ok())
}

/// What a member wrote, as kept in `member_onboarding.sealed` while the server seals.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Written {
    answers: Answers,
    application: Application,
}

pub(super) async fn kept(
    db: &Db,
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
) -> Result<Option<Kept>, ApiError> {
    let Some(r) = sqlx::query("SELECT rules_version, answers, granted, application, approved_at, approval_required, hold_kind, held_by, held_at, grandfathered, sealed, channel_mode, welcome_seen_at, todos, pow_at FROM member_onboarding WHERE server = $1 AND username = $2")
        .bind(server)
        .bind(username)
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(None);
    };
    let hold = r
        .try_get::<Option<String>, _>(6)?
        .map(|kind| -> sqlx::Result<Hold> {
            Ok(Hold {
                kind: hold_kind(&kind),
                by: r.try_get(7)?,
                at: r.try_get::<Option<i64>, _>(8)?.unwrap_or(0),
            })
        })
        .transpose()?;
    let record: Option<Vec<u8>> = r.try_get(10)?;
    let written = match &record {
        Some(record) => {
            let opener =
                copies::Opener::on(crate::db::ring(db), conn, Some(record.as_slice())).await?;
            opener
                .text(
                    copies::ONBOARDING,
                    &copies::server_bio_binding(server, username),
                    record,
                )
                .and_then(|t| serde_json::from_str::<Written>(&t).ok())
                .unwrap_or_default()
        }
        None => Written {
            answers: parsed(r.try_get(1)?).unwrap_or_default(),
            application: parsed(r.try_get(3)?).unwrap_or_default(),
        },
    };
    Ok(Some(Kept {
        rules_version: r
            .try_get::<Option<i64>, _>(0)?
            .and_then(|v| u32::try_from(v).ok()),
        answers: written.answers,
        granted: parsed(r.try_get(2)?).unwrap_or_default(),
        application: written.application,
        approved: r.try_get::<Option<i64>, _>(4)?.is_some(),
        approval_required: r.try_get::<i64, _>(5)? != 0,
        hold,
        grandfathered: r.try_get::<i64, _>(9)? != 0,
        mode: match r.try_get::<String, _>(11)?.as_str() {
            "picked" => guide::ChannelMode::Picked,
            _ => guide::ChannelMode::All,
        },
        welcome_seen_at: r.try_get(12)?,
        todos: parsed(r.try_get(13)?).unwrap_or_default(),
        pow_at: r.try_get(14)?,
    }))
}

/// The server's onboarding while it is on, with its owner.
pub(super) async fn config_of(
    conn: &mut AnyConnection,
    server: &str,
) -> sqlx::Result<Option<(Onboarding, Option<String>)>> {
    let Some(r) = sqlx::query(
        "SELECT config, owner FROM server_onboarding WHERE server = $1 AND enabled <> 0",
    )
    .bind(server)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    Ok(
        serde_json::from_str::<Onboarding>(&r.try_get::<String, _>(0)?)
            .ok()
            .map(|c| (c, r.try_get(1).ok().flatten())),
    )
}

pub(super) async fn stored_gate(
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
) -> sqlx::Result<Gate> {
    let stored: Option<i64> =
        sqlx::query("SELECT gate FROM members WHERE server = $1 AND username = $2")
            .bind(server)
            .bind(username)
            .fetch_optional(&mut *conn)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?;
    Ok(stored
        .and_then(|g| u8::try_from(g).ok())
        .and_then(|g| Gate::try_from(g).ok())
        .unwrap_or(Gate::Held))
}

/// What the instance knows about `username` in `server` for `missing`.
pub(super) async fn facts(
    db: &Db,
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    gate: Gate,
    kept: Option<&Kept>,
    now: i64,
) -> sqlx::Result<Facts> {
    let r = sqlx::query("SELECT u.created_at, CASE WHEN u.recovery_pub IS NULL THEN 0 ELSE 1 END, CASE WHEN EXISTS(SELECT 1 FROM sso_links l WHERE l.username = u.username) THEN 1 ELSE 0 END, m.joined_at, u.totp_at FROM users u JOIN members m ON m.username = u.username AND m.server = $1 WHERE u.username = $2")
        .bind(server)
        .bind(username)
        .fetch_optional(&mut *conn)
        .await?;
    let (created, phrase, sso, joined, totp) = match r {
        Some(r) => (
            r.try_get::<i64, _>(0)?,
            r.try_get::<i64, _>(1)? != 0,
            r.try_get::<i64, _>(2)? != 0,
            r.try_get::<i64, _>(3)?,
            r.try_get::<Option<i64>, _>(4)?.is_some(),
        ),
        None => (now, false, false, now, false),
    };
    let blank = Kept {
        grandfathered: true,
        ..Kept::default()
    };
    let kept = kept.unwrap_or(&blank);
    let pow = crate::api::trust::settings::PowSettings::for_join(db, conn).await?;
    let days = i64::from(pow.exempt_account_days);
    Ok(Facts {
        now,
        gate,
        account_created_at: created,
        joined_at: joined,
        has_phrase: phrase,
        has_sso: sso,
        has_totp: totp,
        pow_at: kept.pow_at,
        pow_enabled: pow.core.enabled,
        pow_exempt: (days > 0 && now - created >= days * 86_400) || (pow.exempt_sso && sso),
        pow_work_min: pow.core.work_general,
        pow_work_max: pow.core.work_max,
        rules_version: kept.rules_version,
        answered: onb::answered(&kept.answers),
        application_filled: kept.application.keys().cloned().collect(),
        approved: kept.approved,
        approval_required: kept.approval_required,
        managed: false,
        grandfathered: kept.grandfathered,
        hold: kept.hold.clone(),
    })
}

fn bad_answers(problems: Vec<rchat_automation::validate::Problem>) -> ApiError {
    ApiError::problems(
        "Fix the answers",
        "answers",
        problems
            .into_iter()
            .map(|p| problem(&p.path, p.reason))
            .collect(),
    )
}

/// What a joiner sent, as the config takes it.
fn checked(c: &Onboarding, sent: &JoinOnboarding) -> Result<(Answers, Application), ApiError> {
    let answers = onb::check_answers(c, &sent.answers).map_err(bad_answers)?;
    let application = onb::check_application(c, &sent.application).map_err(bad_answers)?;
    Ok((answers, application))
}

/// Gives and takes back the roles the answers give, as far as the config's owner may give them
/// now. Answers the roles given and taken and what onboarding holds given afterwards.
async fn apply_roles(
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    c: &Onboarding,
    owner: Option<&str>,
    answers: &Answers,
    before: &[i64],
) -> Result<(Vec<i64>, Vec<i64>, Vec<i64>), ApiError> {
    let before_ids: Vec<Id> = before.iter().map(|id| Id::Num(*id)).collect();
    let (give, take) = onb::role_change(c, answers, &before_ids);
    if !give.is_empty() || !take.is_empty() {
        crate::fed::rooms::require_mutable(conn, server).await?;
    }
    let owner_bits = match owner {
        Some(owner) => plain_member_perms_in(&mut *conn, server, owner).await?,
        None => 0,
    } as rchat_perms::Mask;
    let mut granted: Vec<i64> = before.to_vec();
    let mut added = Vec::new();
    for role in give {
        let Id::Num(id) = role else {
            continue;
        };
        let bits: Option<i64> =
            sqlx::query("SELECT perms FROM roles WHERE id = $1 AND server = $2")
                .bind(id)
                .bind(server)
                .fetch_optional(&mut *conn)
                .await?
                .map(|r| r.try_get(0))
                .transpose()?;
        let Some(bits) = bits else {
            continue;
        };
        if onb::grantable(c, &Id::Num(id), bits as rchat_perms::Mask, owner_bits).is_some() {
            continue;
        }
        let inserted = sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(server)
            .bind(username)
            .bind(id)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if inserted > 0 {
            crate::automations::members::role(conn, server, username, id, true, None).await?;
            granted.push(id);
            added.push(id);
        }
    }
    let mut removed = Vec::new();
    for role in take {
        let Id::Num(id) = role else {
            continue;
        };
        let gone = sqlx::query(
            "DELETE FROM user_roles WHERE server = $1 AND username = $2 AND role_id = $3",
        )
        .bind(server)
        .bind(username)
        .bind(id)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        if gone > 0 {
            crate::automations::members::role(conn, server, username, id, false, None).await?;
        }
        granted.retain(|g| *g != id);
        removed.push(id);
    }
    Ok((added, removed, granted))
}

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string())
}

/// Writes what `username` agreed to and answered in `server`. The answers and application follow
/// what seals the server at this write: a record in `sealed` with the plain columns empty, or the
/// plain columns.
async fn write_kept(
    db: &Db,
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    kept: &Kept,
    now: i64,
) -> Result<(), ApiError> {
    let sealer = crate::api::seal::copy_sealer_of(
        &crate::db::ring(db),
        conn,
        crate::api::seal::Source::Server(server),
    )
    .await?;
    let written = Written {
        answers: kept.answers.clone(),
        application: kept.application.clone(),
    };
    let (answers, application, record) = match &sealer {
        Some(sealer) => (
            "{}".to_string(),
            "{}".to_string(),
            Some(sealer.seal(
                copies::ONBOARDING,
                &copies::server_bio_binding(server, username),
                json(&written).as_bytes(),
            )),
        ),
        None => (json(&written.answers), json(&written.application), None),
    };
    sqlx::query("INSERT INTO member_onboarding(server, username, rules_version, rules_at, answers, granted, application, sealed, grandfathered, created_at) VALUES($1, $2, $3, CASE WHEN $3 IS NULL THEN NULL ELSE $7 END, $4, $5, $6, $8, $9, $7) ON CONFLICT(server, username) DO UPDATE SET rules_version = excluded.rules_version, rules_at = CASE WHEN excluded.rules_version = member_onboarding.rules_version THEN member_onboarding.rules_at ELSE excluded.rules_at END, answers = excluded.answers, granted = excluded.granted, application = excluded.application, sealed = excluded.sealed, left_at = NULL")
        .bind(server)
        .bind(username)
        .bind(kept.rules_version.map(i64::from))
        .bind(answers)
        .bind(json(&kept.granted))
        .bind(application)
        .bind(now)
        .bind(record)
        .bind(i64::from(kept.grandfathered))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(super) async fn set_gate(
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    gate: Gate,
    now: i64,
) -> sqlx::Result<()> {
    let was: Option<i64> =
        sqlx::query("SELECT gate FROM members WHERE server = $1 AND username = $2")
            .bind(server)
            .bind(username)
            .fetch_optional(&mut *conn)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?;
    let to = i64::from(u8::from(gate));
    match (was, gate) {
        (Some(was), Gate::In) if was != to => {
            crate::automations::members::admitted(conn, server, username).await?;
        }
        (Some(was), _) if was != to => {
            crate::automations::members::rights(conn, server, username).await?;
        }
        (_, _) => {}
    }
    sqlx::query("UPDATE members SET gate = $3 WHERE server = $1 AND username = $2")
        .bind(server)
        .bind(username)
        .bind(i64::from(u8::from(gate)))
        .execute(&mut *conn)
        .await?;
    if gate == Gate::In {
        sqlx::query("UPDATE member_onboarding SET admitted_at = $3 WHERE server = $1 AND username = $2 AND admitted_at IS NULL")
            .bind(server)
            .bind(username)
            .bind(now)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// How a new membership starts, on the join's transaction right after the member row went in:
/// a kept hold applies again, a server with onboarding on asks for what it needs, and anything
/// else lets the member in. Stores the gate; the join posts its notice only when it is `In`.
pub(crate) async fn enter(
    db: &Db,
    conn: &mut AnyConnection,
    settings: &Settings,
    server: &str,
    username: &str,
    joining: Joining<'_>,
    now: i64,
) -> Result<Gate, ApiError> {
    let before = kept(db, &mut *conn, server, username).await?;
    sqlx::query("UPDATE member_notes SET left_at = NULL WHERE server = $1 AND username = $2 AND left_at IS NOT NULL")
        .bind(server).bind(username).execute(&mut *conn).await?;
    sqlx::query("UPDATE member_onboarding SET left_at = NULL WHERE server = $1 AND username = $2")
        .bind(server)
        .bind(username)
        .execute(&mut *conn)
        .await?;
    if before.as_ref().is_some_and(|k| k.hold.is_some()) {
        set_gate(&mut *conn, server, username, Gate::Held, now).await?;
        return Ok(Gate::Held);
    }
    let config = match (settings.on(Feature::ServerOnboarding), joining) {
        (true, Joining::Asked(sent)) => config_of(&mut *conn, server)
            .await?
            .map(|config| (config, sent)),
        (false, _) | (true, Joining::Managed) => None,
    };
    let Some(((c, owner), sent)) = config else {
        return Ok(Gate::In);
    };
    let start_picked = before.is_none() && !c.default_channels.is_empty();
    let mut kept = before.unwrap_or_default();
    kept.grandfathered = false;
    if let Some(sent) = sent {
        let (answers, application) = checked(&c, sent)?;
        if sent.rules_version == Some(c.rules.version) {
            kept.rules_version = sent.rules_version;
        }
        if !answers.is_empty() {
            kept.answers = answers;
        }
        if !application.is_empty() {
            kept.application = application;
        }
    }
    let (_, _, granted) = apply_roles(
        &mut *conn,
        server,
        username,
        &c,
        owner.as_deref(),
        &kept.answers,
        &kept.granted,
    )
    .await?;
    kept.granted = granted;
    write_kept(db, &mut *conn, server, username, &kept, now).await?;
    sqlx::query(
        "UPDATE member_onboarding SET grandfathered = 0, channel_mode = CASE WHEN $3 = 1 THEN 'picked' ELSE channel_mode END WHERE server = $1 AND username = $2",
    )
    .bind(server)
    .bind(username)
    .bind(i64::from(start_picked))
    .execute(&mut *conn)
    .await?;
    let latched = sqlx::query("UPDATE member_onboarding SET approval_required = 1 WHERE server = $1 AND username = $2 AND EXISTS(SELECT 1 FROM servers s WHERE s.name = $1 AND s.raid_until > $3)")
        .bind(server)
        .bind(username)
        .bind(now)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    kept.approval_required = kept.approval_required || latched > 0;
    let facts = facts(
        db,
        &mut *conn,
        server,
        username,
        Gate::Pending,
        Some(&kept),
        now,
    )
    .await?;
    let gate = match onb::missing(&c, &facts).is_empty() {
        true => Gate::In,
        false => Gate::Pending,
    };
    set_gate(&mut *conn, server, username, gate, now).await?;
    Ok(gate)
}

/// What `username` still has to do in `server` with the gate they hold now; nothing for a
/// member the gate lets act.
pub(crate) async fn gate_of(
    db: &Db,
    access: &ServerAccess,
    username: &str,
    now: i64,
) -> Result<Option<MemberGate>, ApiError> {
    let gate = access.joined().gate();
    if gate == Gate::In {
        return Ok(None);
    }
    let mut conn = db.acquire().await?;
    let server = access.name();
    let kept = kept(db, &mut conn, server, username).await?;
    let config = config_of(&mut conn, server).await?.map(|(c, _)| c);
    let facts = facts(db, &mut conn, server, username, gate, kept.as_ref(), now).await?;
    Ok(Some(MemberGate {
        state: gate.into(),
        missing: onb::missing(&config.unwrap_or_default(), &facts),
    }))
}

/// Tells the member's sockets where they stand in `server` now.
pub(crate) fn announce_gate(state: &AppState, server: &str, username: &str, gate: &MemberGate) {
    state.hub.broadcast(WsEvent::MemberGate {
        server: server.to_string(),
        username: username.to_string(),
        state: gate.state,
        missing: gate
            .missing
            .iter()
            .map(|m| {
                serde_json::to_value(m)
                    .ok()
                    .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
                    .unwrap_or_default()
            })
            .collect(),
    });
}

/// What changed for a member, once the change is stored.
struct Moved {
    from: Gate,
    to: Gate,
    notice: Option<i64>,
    state: MyOnboarding,
}

/// Recomputes `username`'s gate in `server` on `conn` after `change` wrote what they did, and
/// stores the result: a member who meets everything is let in (with the join notice when they
/// were pending) and a rules lock ends once they agree. A hold never ends here.
async fn recompute(
    db: &Db,
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    c: &Onboarding,
    now: i64,
) -> Result<Moved, ApiError> {
    let from = stored_gate(&mut *conn, server, username).await?;
    let kept = kept(db, &mut *conn, server, username).await?;
    let facts = facts(db, &mut *conn, server, username, from, kept.as_ref(), now).await?;
    let to = onb::recompute(c, &facts);
    let notice = match (from, to) {
        (Gate::Pending, Gate::In) => {
            set_gate(&mut *conn, server, username, to, now).await?;
            post_system(&mut *conn, server, username, SystemKind::Join, now).await?
        }
        (Gate::RulesLock, Gate::In) => {
            set_gate(&mut *conn, server, username, to, now).await?;
            None
        }
        (_, _) => None,
    };
    let after = Facts { gate: to, ..facts };
    let due = onb::rules_due(c, &after);
    let kept = kept.unwrap_or_else(Kept::present);
    Ok(Moved {
        from,
        to,
        notice,
        state: MyOnboarding {
            state: to.into(),
            missing: match to {
                Gate::In => Vec::new(),
                _ => onb::missing(c, &after),
            },
            rules_version: kept.rules_version,
            rules_due: due,
            mode: kept.mode,
            picked: guide::picked(conn, server, username, c, &kept.answers).await?,
            welcome_seen_at: kept.welcome_seen_at,
            welcome_due: guide::welcome_due(c, to, &kept),
            todos: guide::completed(conn, username, c, &kept).await?,
            answers: kept.answers,
            application: kept.application,
            roles_added: Vec::new(),
            roles_removed: Vec::new(),
        },
    })
}

/// Announces a stored change: the join of a member let in, and their new state to them.
async fn announce(
    state: &AppState,
    access: &ServerAccess,
    username: &str,
    moved: &Moved,
) -> Result<(), ApiError> {
    let server = access.name();
    if moved.from == Gate::Pending && moved.to == Gate::In {
        announce_join(
            state,
            server,
            access.lite().creator.as_deref(),
            username,
            moved.notice,
        )
        .await?;
    }
    announce_gate(
        state,
        server,
        username,
        &MemberGate {
            state: moved.state.state,
            missing: moved.state.missing.clone(),
        },
    );
    if moved.from != moved.to {
        super::waiting::announce_count(state, server).await;
    }
    Ok(())
}

/// The caller as a member of a server whose onboarding is on, with the config.
async fn member_in(
    state: &AppState,
    user: &crate::db::User,
    name: &str,
) -> Result<(ServerAccess, Onboarding), ApiError> {
    let db = &state.db;
    let access = resolve_server(db, name, Some(user), &Proof::none()).await?;
    access.require_member()?;
    let switches = access.switches(&Settings::cached(db).await);
    let _on: On<'_, Switch> = switches.on::<Switch>()?;
    let mut conn = db.acquire().await?;
    let config = config_of(&mut conn, access.name())
        .await?
        .map(|(c, _)| c)
        .unwrap_or_default();
    Ok((access, config))
}

/// Body of `POST /servers/{name}/onboarding/rules`.
#[derive(Deserialize, ToSchema)]
pub struct AgreeReq {
    /// The version of the rules the member read.
    pub version: u32,
}

/// Agree to a server's rules
///
/// Records that the caller agreed to the server's rules at `version`, the current version, and
/// lets them in when nothing else is left (or ends their rules lock). Answers `409 The rules
/// changed` for any other version; read the onboarding again. Members only. Answers 404 while the
/// site has server onboarding off. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/onboarding/rules", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = AgreeReq,
    responses((status = 200, description = "Where the caller stands now", body = MyOnboarding),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Not a member", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 409, description = "`The rules changed`", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn agree_rules(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<AgreeReq>,
) -> Result<Json<MyOnboarding>, ApiError> {
    let db = &state.db;
    let (access, c) = member_in(&state, &user, &name).await?;
    if req.version != c.rules.version {
        return Err(ApiError::conflict(
            axum::http::StatusCode::CONFLICT,
            "The rules changed",
        ));
    }
    let server = access.name();
    let now = state.clock.unix();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let mut kept = kept(db, &mut tx, server, &user.username)
        .await?
        .unwrap_or_else(Kept::present);
    kept.rules_version = Some(req.version);
    write_kept(db, &mut tx, server, &user.username, &kept, now).await?;
    let moved = recompute(db, &mut tx, server, &user.username, &c, now).await?;
    tx.commit().await?;
    announce(&state, &access, &user.username, &moved).await?;
    Ok(Json(moved.state))
}

/// Body of `PUT /servers/{name}/onboarding/answers`.
#[derive(Deserialize, ToSchema)]
pub struct AnswersReq {
    /// The ids of the picked choices, by question id. Replaces the earlier picks.
    #[schema(value_type = HashMap<String, Vec<String>>)]
    pub answers: Answers,
    /// The answers to the application, by prompt id; left as they were when absent.
    #[serde(default)]
    #[schema(value_type = Option<HashMap<String, String>>)]
    pub application: Option<Application>,
}

/// Answer a server's questions
///
/// Replaces the caller's picks (and the application when given), gives the roles the new picks
/// give and takes back the roles onboarding gave for picks no longer made (never a role given
/// another way). A role that has since gained permissions beyond Mention everyone, and isn't
/// marked as one onboarding may give, is not given. Lets the caller in when nothing else is
/// left. Unknown questions or choices, or two picks for a one-choice question, come back in
/// `reason.problems`. Members only. Answers 404 while the site has server onboarding off.
/// General rate-limit bucket.
#[utoipa::path(put, path = "/api/v1/servers/{name}/onboarding/answers", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = AnswersReq,
    responses((status = 200, description = "Where the caller stands now, with the roles given and taken", body = MyOnboarding),
              (status = 400, description = "Problems with the answers, listed in `reason.problems`", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Not a member", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn put_answers(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<AnswersReq>,
) -> Result<Json<MyOnboarding>, ApiError> {
    let db = &state.db;
    let (access, _) = member_in(&state, &user, &name).await?;
    let server = access.name();
    let now = state.clock.unix();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let c = config_of(&mut tx, server)
        .await?
        .map(|(c, _)| c)
        .unwrap_or_default();
    let answers = onb::check_answers(&c, &req.answers).map_err(bad_answers)?;
    let application = req
        .application
        .as_ref()
        .map(|a| onb::check_application(&c, a).map_err(bad_answers))
        .transpose()?;
    let owner: Option<String> =
        sqlx::query("SELECT owner FROM server_onboarding WHERE server = $1")
            .bind(server)
            .fetch_optional(&mut *tx)
            .await?
            .and_then(|r| r.try_get(0).ok().flatten());
    let mut kept = kept(db, &mut tx, server, &user.username)
        .await?
        .unwrap_or_else(Kept::present);
    let (added, removed, granted) = apply_roles(
        &mut tx,
        server,
        &user.username,
        &c,
        owner.as_deref(),
        &answers,
        &kept.granted,
    )
    .await?;
    kept.answers = answers;
    kept.granted = granted;
    if let Some(application) = application {
        kept.application = application;
    }
    write_kept(db, &mut tx, server, &user.username, &kept, now).await?;
    let mut moved = recompute(db, &mut tx, server, &user.username, &c, now).await?;
    tx.commit().await?;
    if !added.is_empty() || !removed.is_empty() {
        crate::api::servers::announce_member_roles(&state, server, &user.username).await;
    }
    announce(&state, &access, &user.username, &moved).await?;
    moved.state.roles_added = added;
    moved.state.roles_removed = removed;
    Ok(Json(moved.state))
}

/// Check again whether you can join
///
/// Recomputes what the caller still has to do in the server, for example after setting a backup
/// phrase or once a waiting time has passed, and lets them in when nothing is left. A hold stays
/// until a moderator lets them in. Members only. Answers 404 while the site has server
/// onboarding off. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/servers/{name}/onboarding/check", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    responses((status = 200, description = "Where the caller stands now", body = MyOnboarding),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Not a member", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn check_onboarding(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<MyOnboarding>, ApiError> {
    let db = &state.db;
    let (access, c) = member_in(&state, &user, &name).await?;
    let server = access.name();
    let now = state.clock.unix();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let moved = recompute(db, &mut tx, server, &user.username, &c, now).await?;
    tx.commit().await?;
    if moved.from != moved.to {
        announce(&state, &access, &user.username, &moved).await?;
    }
    Ok(Json(moved.state))
}

/// The caller's own onboarding in a server they are a member of.
pub(crate) async fn mine(
    db: &Db,
    access: &ServerAccess,
    c: &Onboarding,
    username: &str,
    now: i64,
) -> Result<MyOnboarding, ApiError> {
    let mut conn = db.acquire().await?;
    let gate = access.joined().gate();
    let kept = kept(db, &mut conn, access.name(), username).await?;
    let facts = facts(
        db,
        &mut conn,
        access.name(),
        username,
        gate,
        kept.as_ref(),
        now,
    )
    .await?;
    let kept = kept.unwrap_or_else(Kept::present);
    Ok(MyOnboarding {
        state: gate.into(),
        missing: match gate {
            Gate::In => Vec::new(),
            _ => onb::missing(c, &facts),
        },
        rules_version: kept.rules_version,
        rules_due: onb::rules_due(c, &facts),
        mode: kept.mode,
        picked: guide::picked(&mut conn, access.name(), username, c, &kept.answers).await?,
        welcome_seen_at: kept.welcome_seen_at,
        welcome_due: guide::welcome_due(c, gate, &kept),
        todos: guide::completed(&mut conn, username, c, &kept).await?,
        answers: kept.answers,
        application: kept.application,
        roles_added: Vec::new(),
        roles_removed: Vec::new(),
    })
}

/// Continue past members who still owe answers so they cannot block later arrivals.
#[derive(Default)]
pub struct AdmissionSweep {
    after: Option<(i64, String, String)>,
}

impl AdmissionSweep {
    pub async fn admit_due(&mut self, state: &AppState) -> sqlx::Result<usize> {
        self.page(state, 500).await
    }

    async fn page(&mut self, state: &AppState, limit: usize) -> sqlx::Result<usize> {
        if !Settings::cached(&state.db)
            .await
            .on(Feature::ServerOnboarding)
        {
            self.after = None;
            return Ok(0);
        }
        let (joined_at, server, username) = match &self.after {
            Some((at, server, username)) => (*at, server.as_str(), username.as_str()),
            None => (0, "", ""),
        };
        let mut rows: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT m.joined_at, m.server, m.username
             FROM members m JOIN server_onboarding so ON so.server = m.server
             WHERE m.gate = 1 AND so.enabled <> 0
               AND ($1 = 1 OR (m.joined_at, m.server, m.username) > ($2, $3, $4))
             ORDER BY m.joined_at, m.server, m.username LIMIT $5",
        )
        .bind(i64::from(self.after.is_none()))
        .bind(joined_at)
        .bind(server)
        .bind(username)
        .bind(limit as i64 + 1)
        .fetch_all(&state.db)
        .await?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        self.after = if more { rows.last().cloned() } else { None };
        let mut admitted = 0;
        for (_, server, username) in &rows {
            match admit_if_due(state, server, username).await {
                Ok(true) => admitted += 1,
                Ok(false) => {}
                Err(e) => tracing::warn!("onboarding sweep for {server}: {e:?}"),
            }
        }
        Ok(admitted)
    }
}

async fn admit_if_due(state: &AppState, server: &str, username: &str) -> Result<bool, ApiError> {
    let db = &state.db;
    let now = state.clock.unix();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    let Some((c, _)) = config_of(&mut tx, server).await? else {
        return Ok(false);
    };
    let moved = recompute(db, &mut tx, server, username, &c, now).await?;
    tx.commit().await?;
    if moved.from == moved.to {
        return Ok(false);
    }
    let creator: Option<String> = sqlx::query("SELECT creator FROM servers WHERE name = $1")
        .bind(server)
        .fetch_optional(&state.db)
        .await?
        .and_then(|r| r.try_get(0).ok().flatten());
    announce_join(state, server, creator.as_deref(), username, moved.notice).await?;
    announce_gate(
        state,
        server,
        username,
        &MemberGate {
            state: moved.state.state,
            missing: moved.state.missing,
        },
    );
    super::waiting::announce_count(state, server).await;
    Ok(true)
}

#[cfg(test)]
mod tests;

/// Locks the members of the server of `access` who are behind `rules_version` until they agree:
/// members the caller ranks above, never staff (admins and holders of Manage admins, Kick or
/// Delete server). A thousand members a transaction. Answers how many it locked.
pub(crate) async fn lock_behind(
    state: &AppState,
    access: &ServerAccess,
    rules_version: i64,
) -> Result<usize, ApiError> {
    const BATCH: i64 = 1000;
    let db = &state.db;
    let server = access.name();
    let now = state.clock.unix();
    let mut after = String::new();
    let mut locked = 0;
    loop {
        let rows = sqlx::query("SELECT m.username, m.is_admin FROM members m LEFT JOIN member_onboarding o ON o.server = m.server AND o.username = m.username WHERE m.server = $1 AND m.gate = 0 AND m.username > $2 AND (o.rules_version IS NULL OR o.rules_version < $3) ORDER BY m.username LIMIT $4")
            .bind(server)
            .bind(&after)
            .bind(rules_version)
            .bind(BATCH)
            .fetch_all(db)
            .await?;
        let Some(last) = rows.last() else {
            return Ok(locked);
        };
        after = last.try_get(0)?;
        let mut chosen = Vec::new();
        for r in &rows {
            let (name, is_admin): (String, i64) = (r.try_get(0)?, r.try_get(1)?);
            let bits = crate::api::access::plain_member_perms(db, server, &name).await?;
            if onb::may_lock(is_admin != 0, bits as rchat_perms::Mask)
                && access.moderates(db, &name).await?
            {
                chosen.push(name);
            }
        }
        let mut tx = db.begin().await?;
        lock_server(&mut tx, server).await?;
        for name in &chosen {
            if stored_gate(&mut tx, server, name).await? == Gate::In {
                set_gate(&mut tx, server, name, Gate::RulesLock, now).await?;
            }
        }
        tx.commit().await?;
        for name in &chosen {
            announce_gate(
                state,
                server,
                name,
                &MemberGate {
                    state: GateState::Rules,
                    missing: vec![Missing::Rules {
                        version: u32::try_from(rules_version).unwrap_or(u32::MAX),
                    }],
                },
            );
        }
        locked += chosen.len();
        if (rows.len() as i64) < BATCH {
            return Ok(locked);
        }
    }
}
