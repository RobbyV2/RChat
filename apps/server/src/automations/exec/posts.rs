//! Posts, replies, thread starts, reactions and pins, each made as the automation for its owner
//! through the owner's access to the channel. Posts render their templates with inert values
//! and keep their effect key and cause on the post's own transaction, so a replay never posts
//! twice and a post a moderator deleted never comes back.

use rchat_automation::eval::Id;
use rchat_automation::model::{ActionKind, Components, Embed, Place};
use rchat_automation::onboarding::Gate;
use rchat_automation::template::{self, Vars};
use rchat_perms::Mask;
use sqlx::{AnyConnection, Row};

use super::moderation::seat;
use super::{Acted, Run, Skip, event_key};
use crate::api::access::member_views;
use crate::api::access::perms::Perm;
use crate::api::auto_posts::{self, Pings, Post};
use crate::api::notices::{self, NewNotice, NoticeKind};
use crate::api::rich_embeds::RichEmbed;
use crate::api::{ApiError, valid_color};
use crate::automations::cards::Slot;
use crate::automations::chain::Chain;
use crate::automations::press::FeedbackSpan;
use crate::automations::{author_key, queue};
use crate::db::{AvatarKind, User, get_user};

/// The most emojis one `react` adds.
const REACTIONS_MAX: usize = 3;

/// The decision that a message goes out as an automation for one action of a run: its name and
/// picture, the key of its effect and the cause it carries. Only the executor makes one.
pub struct AutoPost {
    id: i64,
    server: String,
    name: String,
    avatar: String,
    pub(crate) key: String,
    chain: Chain,
    components: Components,
    giveaway: Option<rchat_automation::model::Kit>,
    pub(crate) gathered: Option<(Slot, String)>,
}

impl AutoPost {
    fn of(run: &Run<'_>, aid: &str, components: &Components) -> AutoPost {
        let avatar = match run.automation.avatar.as_deref() {
            Some(c) if valid_color(c) => c.to_lowercase(),
            Some(_) | None => "identicon".into(),
        };
        AutoPost {
            id: run.acts.id(),
            server: run.server.to_string(),
            name: run.acts.name().to_string(),
            avatar,
            key: key_of(run, aid),
            chain: run.chain.clone(),
            components: components.clone(),
            giveaway: if run
                .automation
                .actions
                .iter()
                .any(|a| a.aid == aid && matches!(a.kind, ActionKind::PostGiveaway))
            {
                run.automation.kit.clone()
            } else {
                None
            },
            gathered: None,
        }
    }

    /// The buttons and menus the post carries.
    pub fn components(&self) -> &Components {
        &self.components
    }

    pub fn author(&self) -> String {
        author_key(self.id)
    }

    /// The automation that posts.
    pub fn id(&self) -> i64 {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The stored picture: a color, or `identicon`.
    pub fn avatar(&self) -> &str {
        &self.avatar
    }

    /// The account-like stand-in the post is written as: its author key, never a real account.
    pub fn poster(&self) -> User {
        let (kind, color) = match self.avatar.as_str() {
            "identicon" => (AvatarKind::Identicon, None),
            c => (AvatarKind::Color, Some(c.to_string())),
        };
        User::stand_in(self.author(), self.name.clone(), "!automation", kind, color)
    }

    /// Writes, on the post's own transaction, its effect key and the cause it carries: the
    /// automations of its chain and the member the run answered to. False when a run before
    /// this one made the post already.
    pub async fn record(
        &self,
        conn: &mut AnyConnection,
        message: i64,
        at: i64,
    ) -> sqlx::Result<bool> {
        if queue::effect(&mut *conn, &self.key, at).await?.is_none() {
            return Ok(false);
        }
        if let Some((slot, entry)) = &self.gathered
            && !slot.attach(conn, message, entry, at).await?
        {
            return Ok(false);
        }
        let cause = serde_json::to_string(self.chain.cause.ids()).unwrap_or_else(|_| "[]".into());
        let components = match self.components.is_empty() {
            true => None,
            false => serde_json::to_string(&self.components).ok(),
        };
        sqlx::query(
            "INSERT INTO automation_posts(message_id, server, cause, answers, components) VALUES($1, $2, $3, $4, $5)",
        )
        .bind(message)
        .bind(&self.server)
        .bind(cause)
        .bind(&self.chain.answers)
        .bind(components)
        .execute(&mut *conn)
        .await?;
        if let Some(kit) = &self.giveaway {
            super::giveaway::start(conn, message, at, self.id, &self.server, &self.chain, kit)
                .await?;
        }
        Ok(true)
    }
}

/// The cause a post of an automation carries, for a run on it (`access::author`): `None` for a
/// post that isn't an automation's; `Some(None)` for one no member's act led to.
pub async fn caused(
    conn: &mut AnyConnection,
    message: i64,
) -> sqlx::Result<Option<Option<String>>> {
    let row = sqlx::query("SELECT answers FROM automation_posts WHERE message_id = $1")
        .bind(message)
        .fetch_optional(conn)
        .await?;
    row.map(|r| r.try_get(0)).transpose()
}

fn key_of(run: &Run<'_>, aid: &str) -> String {
    queue::effect_key(run.acts.id(), &event_key(run.job).unwrap_or_default(), aid)
}

async fn already(run: &Run<'_>, aid: &str) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("SELECT 1 FROM automation_effects WHERE key = $1")
            .bind(key_of(run, aid))
            .fetch_optional(&run.state.db)
            .await?
            .is_some(),
    )
}

/// The owner as the access gate reads a member: their account without site powers.
pub(super) async fn owner(run: &Run<'_>) -> sqlx::Result<Option<User>> {
    Ok(get_user(&run.state.db, &run.owner.name)
        .await?
        .map(|u| u.plain()))
}

/// Whether the run's owner has Manage messages in `channel` of the run's server, with their
/// access to it.
pub(super) async fn moderates_in(run: &Run<'_>, channel: i64) -> Result<bool, ApiError> {
    let Some(user) = owner(run).await? else {
        return Ok(false);
    };
    moderates(&run.state.db, &user, run.server, channel).await
}

/// Whether `user` has Manage messages in `channel` of `server`, with their access to it: a channel
/// they can't open, or one of another server, is `false`.
pub(crate) async fn moderates(
    db: &crate::db::Db,
    user: &User,
    server: &str,
    channel: i64,
) -> Result<bool, ApiError> {
    let resolved = match crate::api::access::resolve_channel(
        db,
        channel,
        Some(user),
        &crate::api::access::Proof::none(),
    )
    .await
    {
        Ok(resolved) => resolved,
        Err(e) if e.failed() => return Err(e),
        Err(_) => return Ok(false),
    };
    if resolved.server().name() != server {
        return Ok(false);
    }
    resolved.moderates_messages(db).await
}

pub(super) fn num(id: &Option<Id>) -> Option<i64> {
    match id {
        Some(Id::Num(n)) => Some(*n),
        Some(Id::Str(_)) | None => None,
    }
}

/// The event's channel, or the channel the action names.
pub(super) fn channel_of(run: &Run<'_>, place: &Place) -> Option<i64> {
    match place {
        Place::Here => num(&run.ev.and_then(|e| e.channel.clone())),
        Place::Channel(id) => num(&Some(id.clone())),
    }
}

/// What an error of the posting path came to: a channel the owner can't open or send in is
/// skipped, the rest failed.
pub(super) fn refused(e: ApiError) -> Result<Acted, ApiError> {
    match e.status().as_u16() {
        404 => Ok(Acted::Skipped(Skip::Unseen)),
        403 => Ok(Acted::Skipped(Skip::CantSend)),
        _ if e.failed() => Err(e),
        _ => Ok(Acted::Failed(e.error().to_string())),
    }
}

/// Carries out posting action `i`.
pub(super) async fn act(run: &Run<'_>, i: usize, kind: &ActionKind) -> Result<Acted, ApiError> {
    let aid = run.automation.actions.get(i).map_or("", |a| a.aid.as_str());
    match kind {
        ActionKind::SendMessage {
            channel,
            text,
            embed,
            components,
            ping,
        } => {
            let Some(channel) = channel_of(run, channel) else {
                return Ok(Acted::Skipped(Skip::Gone));
            };
            let to = Into {
                channel,
                thread: None,
                reply: None,
            };
            let parts = Parts {
                text,
                embed: embed.as_ref(),
                components,
            };
            Box::pin(post(run, aid, to, parts, *ping)).await
        }
        ActionKind::Reply { text, ping } => match message_of(run).await? {
            Some(m) => {
                let to = Into {
                    channel: m.channel,
                    thread: m.root,
                    reply: Some(m.id),
                };
                Box::pin(post(run, aid, to, Parts::text(text), *ping)).await
            }
            None => Ok(Acted::Skipped(Skip::Gone)),
        },
        ActionKind::StartThread { name } => match message_of(run).await? {
            Some(m) if m.root.is_none() => {
                let to = Into {
                    channel: m.channel,
                    thread: Some(m.id),
                    reply: None,
                };
                Box::pin(post(run, aid, to, Parts::text(name), false)).await
            }
            Some(_) | None => Ok(Acted::Skipped(Skip::Gone)),
        },
        ActionKind::React { emojis } => Box::pin(react(run, emojis)).await,
        ActionKind::Pin => Box::pin(pin(run)).await,
        ActionKind::Notify { text } => Box::pin(notify(run, aid, text)).await,
        ActionKind::Repost => Box::pin(super::kits::repost(run, aid)).await,
        ActionKind::OpenTicket => Box::pin(super::kits::open_ticket(run, i, aid)).await,
        ActionKind::Sticky => Box::pin(super::kits::sticky(run, aid)).await,
        ActionKind::PostPanel { channel, text } => {
            Box::pin(super::kits::post_panel(run, aid, channel, text)).await
        }
        ActionKind::Log { channel, content } => {
            Box::pin(super::kits::card_post(run, aid, channel, *content, None)).await
        }
        ActionKind::Alert { channel, text } => {
            let metadata = rchat_automation::model::LogContent::Metadata;
            Box::pin(super::kits::card_post(
                run,
                aid,
                channel,
                metadata,
                Some(text),
            ))
            .await
        }
        ActionKind::Report { reason, note } => Box::pin(report(run, aid, reason, note)).await,
        ActionKind::Block { .. }
        | ActionKind::DeleteMessage
        | ActionKind::Timeout { .. }
        | ActionKind::Kick
        | ActionKind::Ban { .. }
        | ActionKind::Hold { .. }
        | ActionKind::Quarantine { .. }
        | ActionKind::StripRoles
        | ActionKind::AddRole { .. }
        | ActionKind::RemoveRole { .. }
        | ActionKind::ToggleRole { .. }
        | ActionKind::CounterAdd { .. }
        | ActionKind::CounterSet { .. }
        | ActionKind::LockChannel { .. }
        | ActionKind::UnlockChannel { .. }
        | ActionKind::Slowmode { .. }
        | ActionKind::PauseJoins { .. }
        | ActionKind::RequireApproval { .. }
        | ActionKind::RenameChannel { .. }
        | ActionKind::DeleteOlder { .. }
        | ActionKind::WebhookOut { .. }
        | ActionKind::CreateRoom
        | ActionKind::PostGiveaway => Ok(Acted::Skipped(Skip::NotBuilt)),
    }
}

async fn report(run: &Run<'_>, aid: &str, reason: &str, note: &str) -> Result<Acted, ApiError> {
    use crate::api::reports::{self, Automated, Trigger};
    let Some(ev) = run.ev else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    // Encrypted content has no plaintext the automation can vouch for. A guard's
    // queued action must also never include the old text of a refused edit.
    let target = if run.phase != super::Phase::Queued
        && ev.message.is_some()
        && !ev.content.as_ref().is_some_and(|c| c.encrypted)
    {
        let Some(message) = message_of(run).await? else {
            return Ok(Acted::Skipped(Skip::Gone));
        };
        Trigger::Message(message.id)
    } else if let Some(member) = &ev.member {
        Trigger::Member {
            name: &member.name,
            blocked: None,
        }
    } else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let channel = num(&ev.channel);
    let vars = vars_of(run, channel.unwrap_or(0), false).await?;
    let rendered = template::render(note, &vars);
    let request = Automated {
        by: &run.acts,
        server: run.server,
        channel,
        target,
        event_at: ev.at,
        entry: super::cards_entry(run),
        effect: Some(&key_of(run, aid)),
        reason,
        note: &rendered,
    };
    match reports::automated(run.state, request).await {
        Ok(true) => Ok(Acted::Done),
        Ok(false) => Ok(Acted::Skipped(Skip::Already)),
        Err(error) => refused(error),
    }
}

/// Where a post goes: a channel, the thread of a root message in it, and the message it
/// replies to.
pub(super) struct Into {
    pub(super) channel: i64,
    pub(super) thread: Option<i64>,
    pub(super) reply: Option<i64>,
}

/// The event's message as a post reads it: its channel and, for a thread reply, its root.
struct Triggering {
    id: i64,
    channel: i64,
    root: Option<i64>,
}

async fn message_of(run: &Run<'_>) -> sqlx::Result<Option<Triggering>> {
    let Some(id) = num(&run.ev.and_then(|e| e.message.clone())) else {
        return Ok(None);
    };
    let row = sqlx::query("SELECT m.channel_id, m.thread_root_id FROM messages m JOIN channels c ON c.id = m.channel_id WHERE m.id = $1 AND c.server = $2 AND m.kind IN ('user', 'poll') AND m.expires_at IS NULL")
        .bind(id)
        .bind(run.server)
        .fetch_optional(&run.state.db)
        .await?;
    row.map(|r| {
        Ok(Triggering {
            id,
            channel: r.try_get(0)?,
            root: r.try_get(1)?,
        })
    })
    .transpose()
}

/// Whether the owner, and in a run a member's act set off that member too, may ping
/// `@everyone`, `@here` and roles that aren't mentionable.
async fn mass_pings(run: &Run<'_>) -> sqlx::Result<bool> {
    const EVERYONE: Mask = Perm::MentionEveryone as Mask;
    if run.owner.bits & EVERYONE == 0 {
        return Ok(false);
    }
    let Some(name) = &run.chain.answers else {
        return Ok(true);
    };
    let mut conn = run.state.db.acquire().await?;
    let them = seat(&mut conn, run.server, name).await?;
    Ok(match them.gate {
        Some(gate) => rchat_automation::access::acting(them.standing.bits, gate) & EVERYONE != 0,
        None => false,
    })
}

/// The values a template of the run is rendered with. `{member.mention}` pings only with
/// `ping` and a username that is no role's name.
pub(super) async fn vars_of(run: &Run<'_>, channel: i64, ping: bool) -> sqlx::Result<Vars> {
    let db = &run.state.db;
    let member = run.ev.and_then(|e| e.member.as_ref());
    let name = member.map(|m| m.name.clone()).unwrap_or_default();
    let display = member
        .and_then(|m| m.display.clone())
        .unwrap_or_else(|| name.clone());
    let server: String = sqlx::query("SELECT display_name FROM servers WHERE name = $1")
        .bind(run.server)
        .fetch_one(db)
        .await?
        .try_get(0)?;
    let count: i64 = sqlx::query("SELECT COUNT(*) FROM members WHERE server = $1 AND gate = $2")
        .bind(run.server)
        .bind(i64::from(u8::from(Gate::In)))
        .fetch_one(db)
        .await?
        .try_get(0)?;
    let role = !name.is_empty()
        && sqlx::query("SELECT 1 FROM roles WHERE server = $1 AND lower(trim(name)) = $2")
            .bind(run.server)
            .bind(name.to_lowercase())
            .fetch_optional(db)
            .await?
            .is_some();
    let mut values = std::collections::BTreeMap::new();
    values.insert("server".to_string(), server);
    values.insert("count".to_string(), count.to_string());
    if let Some(ev) = run.ev
        && let Some(value) = ev.counter_value
    {
        values.insert("value".into(), value.to_string());
        if ev.counter.as_deref() == Some("xp") {
            values.insert(
                "level".into(),
                rchat_automation::levels::level(value).to_string(),
            );
        }
    }
    let at = run.ev.map_or(run.at, |ev| ev.at);
    if let Some((date, time)) = template::calendar(&run.automation.tz, at) {
        values.insert("date".into(), date);
        values.insert("time".into(), time);
    }
    // Keep the links on the account's instance. Channel zero means a private reply
    // to a member who can't see the source channel, so omit both links.
    if channel > 0 {
        const PATH_NAME: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
            .remove(b'-')
            .remove(b'.')
            .remove(b'_');
        let name = percent_encoding::utf8_percent_encode(run.server, PATH_NAME);
        let source = run.ev.and_then(|ev| num(&ev.channel));
        let path = format!("/s/{name}/{}/", source.unwrap_or(channel));
        if source.is_some()
            && let Some(message) = run.ev.and_then(|ev| num(&ev.message))
        {
            values.insert("message.link".into(), format!("{path}{message}/"));
        }
        values.insert("channel".into(), path);
    }
    if let Some(ev) = run.ev {
        let mut conn = db.acquire().await?;
        values.extend(super::super::commands::vars(&mut conn, &run.automation.trigger, ev).await?);
    }
    if let Some(n) = run
        .ev
        .and_then(|e| e.content.as_ref())
        .and_then(|c| run.ev.and_then(|e| e.emoji.as_ref()).map(|e| (c, e)))
        .and_then(|(c, e)| c.reactions.get(e))
    {
        values.insert("reaction.count".to_string(), n.to_string());
    }
    Ok(Vars {
        name,
        display,
        values,
        ping: ping && !role,
    })
}

/// The embed with its text fields rendered, in the webhook shape.
fn embed_of(embed: &Embed, vars: &Vars) -> Option<RichEmbed> {
    let mut e = embed.clone();
    let render = |t: &mut String| *t = template::render(t, vars);
    if let Some(t) = e.title.as_mut() {
        render(t);
    }
    if let Some(t) = e.description.as_mut() {
        render(t);
    }
    for f in &mut e.fields {
        render(&mut f.name);
        render(&mut f.value);
    }
    if let Some(f) = e.footer.as_mut() {
        render(&mut f.text);
    }
    serde_json::to_value(e)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
}

/// Sends the event's member a notice only they see, in the event's channel when they view it.
async fn notify(run: &Run<'_>, aid: &str, text: &str) -> Result<Acted, ApiError> {
    let Some(member) =
        super::moderation::member_of(run).filter(|m| super::moderation::member_name(m))
    else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let db = &run.state.db;
    let shown = match num(&run.ev.and_then(|e| e.channel.clone())) {
        Some(ch) => member_views(db, run.server, ch, &member)
            .await?
            .then_some(ch),
        None => None,
    };
    let vars = vars_of(run, shown.unwrap_or(0), false).await?;
    let said = template::render_spans(text, &vars);
    if said.text.trim().is_empty() {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    let mut tx = db.begin().await?;
    if queue::effect(&mut tx, &key_of(run, aid), run.at)
        .await?
        .is_none()
    {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let spans = said
        .spans
        .into_iter()
        .map(|span| FeedbackSpan {
            start: u32::try_from(span.start).unwrap_or(u32::MAX),
            end: u32::try_from(span.end).unwrap_or(u32::MAX),
            arg: span.arg,
        })
        .collect::<Vec<_>>();
    let key = event_key(run.job).filter(|k| crate::automations::commands::answering(k));
    let notice = notices::insert_rendered(
        &mut tx,
        &NewNotice {
            username: &member,
            server: Some(run.server),
            channel_id: shown,
            kind: NoticeKind::Automation,
            text: &said.text,
            jump: None,
        },
        &spans,
        key.as_deref(),
    )
    .await?;
    tx.commit().await?;
    // The synchronous caller reads its own durable replies and marks them seen.
    // Delivering those over the socket too would show each reply twice.
    if key.is_none() {
        notices::announce(run.state, &member, notice);
    }
    Ok(Acted::Done)
}

/// What a post says: its text, card and components.
pub(super) struct Parts<'a> {
    pub(super) text: &'a str,
    pub(super) embed: Option<&'a Embed>,
    pub(super) components: &'a Components,
}

impl<'a> Parts<'a> {
    pub(super) fn text(text: &'a str) -> Parts<'a> {
        const NONE: &Components = &Vec::new();
        Parts {
            text,
            embed: None,
            components: NONE,
        }
    }
}

pub(super) async fn post(
    run: &Run<'_>,
    aid: &str,
    to: Into,
    parts: Parts<'_>,
    ping: bool,
) -> Result<Acted, ApiError> {
    post_in(run, aid, to, parts, ping, None).await
}

pub(super) async fn post_in(
    run: &Run<'_>,
    aid: &str,
    to: Into,
    parts: Parts<'_>,
    ping: bool,
    slot: Option<Slot>,
) -> Result<Acted, ApiError> {
    let Parts {
        text,
        embed,
        components,
    } = parts;
    if already(run, aid).await? {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let Some(owner) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let vars = vars_of(run, to.channel, ping).await?;
    let embeds = embed.and_then(|e| embed_of(e, &vars)).into_iter().collect();
    let mass = ping && mass_pings(run).await?;
    let mut as_post = AutoPost::of(run, aid, components);
    let mut text = template::render(text, &vars);
    if let Some(slot) = slot {
        as_post.gathered = Some((slot, super::cards_entry(run)));
        text = rchat_automation::budget::Gatherer::render(
            "",
            1,
            &text,
            slot.summary,
            run.state.limits.message_max_chars,
        );
    }
    let posted = auto_posts::post(
        run.state,
        Post {
            as_post: &as_post,
            owner: &owner,
            channel: to.channel,
            thread: to.thread,
            reply: to.reply,
            text,
            embeds,
            pings: Pings {
                users: ping,
                roles: ping,
                everyone: mass,
            },
        },
    )
    .await;
    match posted {
        Ok(_) => Ok(Acted::Done),
        Err(e) => refused(e),
    }
}

async fn react(run: &Run<'_>, emojis: &[String]) -> Result<Acted, ApiError> {
    let Some(id) = num(&run.ev.and_then(|e| e.message.clone())) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let Some(owner) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let mut added = 0;
    for emoji in emojis.iter().take(REACTIONS_MAX) {
        let Some(emoji) = crate::api::reactions::canonical_emoji(emoji) else {
            continue;
        };
        match crate::api::reactions::react_as(run.state, &owner, Some(run), id, emoji).await {
            Ok(crate::api::reactions::Reacted::Added) => added += 1,
            Ok(crate::api::reactions::Reacted::Already | crate::api::reactions::Reacted::Full) => {}
            Err(e) => return refused(e),
        }
    }
    Ok(match added {
        0 => Acted::Skipped(Skip::Already),
        _ => Acted::Done,
    })
}

/// Pins the event's message: what pinning needs of the owner and, in a run a member's act set
/// off, of that member too.
async fn pin(run: &Run<'_>) -> Result<Acted, ApiError> {
    let Some(id) = num(&run.ev.and_then(|e| e.message.clone())) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let Some(owner) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if let Some(name) = &run.chain.answers {
        let Some(them) = get_user(&run.state.db, name).await? else {
            return Ok(Acted::CantAct(name.clone()));
        };
        if !crate::api::pins::may_pin(run.state, &them.plain(), id).await? {
            return Ok(Acted::CantAct(name.clone()));
        }
    }
    let by = author_key(run.acts.id());
    let actor = crate::api::audit::Actor::automation(&run.acts);
    match crate::api::pins::pin_as(run.state, &owner, &by, id, Some(actor)).await {
        Ok(true) => Ok(Acted::Done),
        Ok(false) => Ok(Acted::Skipped(Skip::Already)),
        Err(e) => refused(e),
    }
}
