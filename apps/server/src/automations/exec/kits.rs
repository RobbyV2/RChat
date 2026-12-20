//! The starboard, sticky and ticket kits. A starboard reposts a message of its source channels into its
//! channel once enough members reacted with its emoji, as a post of the automation that names the
//! count and links the message; later counts edit that post, at most every `STAR_EDIT_EVERY`
//! seconds. Messages of the starboard channel, automations' posts, end-to-end encrypted messages
//! and messages the owner can't read are never reposted. A sticky posts its text again at the
//! bottom of its channel once `every` messages came after its last post and `min_seconds` passed,
//! at most every `STICKY_EVERY` seconds a channel, and deletes the post before.

use rchat_automation::counters;
use rchat_automation::eval::Id;
use rchat_automation::model::{Action, ActionKind, Amount, Kit};
use sqlx::Row;

use super::posts::{Into, Parts, num, owner, post, refused};
use super::{Acted, Run, Skip};
use crate::api::ApiError;
use crate::api::access::grants::{self, Managing};
use crate::api::access::resolve_server;
use crate::api::access::{Proof, resolve_message};
use crate::api::messages::begin_message_write;
use crate::api::seal::{store_parts, stored_parts};
use crate::api::servers::{NewChannel, add_channel};
use crate::api::tickets::rule;
use crate::automations::marks::{self, Record, Restore, Undo};
use crate::automations::produce;
use crate::automations::queue;
use crate::automations::queue::Cause;
use crate::crypt::body::Opened;
use crate::db::ChannelKind;
use crate::ws::{Updated, WsEvent};
use rchat_content::follows::Writer;

/// How often a starboard post's count changes, in seconds.
pub const STAR_EDIT_EVERY: i64 = 10;
/// How often a sticky posts again in one channel, in seconds.
pub const STICKY_EVERY: i64 = 30;

/// Reserve the SQLite writer or lock the Postgres server before reading a counter. The row,
/// its replay keys and the jobs caused by a crossing are committed together.
pub(super) async fn act(run: &Run<'_>, action: &Action) -> Result<Acted, ApiError> {
    if matches!(action.kind, ActionKind::PostGiveaway) {
        return Box::pin(super::giveaway::post(run, &action.aid)).await;
    }
    if let ActionKind::WebhookOut { hook } = &action.kind {
        let Id::Num(id) = hook else {
            return Ok(Acted::Skipped(Skip::Gone));
        };
        let key = queue::effect_key(
            run.acts.id(),
            &super::event_key(run.job).unwrap_or_else(|| run.job.id.to_string()),
            &action.aid,
        );
        return crate::api::webhooks::automation::enqueue(run, *id, &key).await;
    }
    let (name, who, set) = match &action.kind {
        ActionKind::CounterAdd { name, target, .. } => (name, target, None),
        ActionKind::CounterSet {
            name,
            value,
            target,
        } => (name, target, Some(*value)),
        _ => return Ok(Acted::Skipped(Skip::NotBuilt)),
    };
    let Some(ev) = run.ev else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let Some(target) = counters::target(who, ev) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let key = queue::effect_key(run.acts.id(), &run.job.id.to_string(), &action.aid);
    let mut tx = crate::db::begin_write(&run.state.db).await?;
    crate::db::lock_server(&mut tx, run.server).await?;
    let row = sqlx::query("SELECT value, window_hits, recent_jobs FROM automation_counters WHERE server = $1 AND name = $2 AND target = $3")
        .bind(run.server).bind(name).bind(target).fetch_optional(&mut *tx).await?;
    let (stored, mut hits, mut jobs): (i64, Vec<i64>, Vec<String>) = match row {
        Some(row) => (
            row.try_get(0)?,
            serde_json::from_str(&row.try_get::<String, _>(1)?).unwrap_or_default(),
            serde_json::from_str(&row.try_get::<String, _>(2)?).unwrap_or_default(),
        ),
        None => Default::default(),
    };
    if jobs.contains(&key) {
        return Ok(Acted::Skipped(Skip::Already));
    }
    let before = counters::current(name, stored, &hits, run.at);
    let next = match action.kind {
        ActionKind::CounterAdd { amount, .. } => before.saturating_add(match amount {
            Amount::Fixed(n) => n,
            Amount::Random { min, max } => rand::random_range(min..=max),
        }),
        _ => set.unwrap_or_default(),
    };
    let value = counters::change(name, &mut hits, run.at, next, set.is_some());
    jobs.push(key.clone());
    jobs.drain(..jobs.len().saturating_sub(counters::RECENT_JOBS));
    sqlx::query("INSERT INTO automation_counters(server, name, target, value, window_hits, recent_jobs, updated_at) VALUES($1, $2, $3, $4, $5, $6, $7) ON CONFLICT(server, name, target) DO UPDATE SET value = EXCLUDED.value, window_hits = EXCLUDED.window_hits, recent_jobs = EXCLUDED.recent_jobs, updated_at = EXCLUDED.updated_at")
        .bind(run.server)
        .bind(name)
        .bind(target)
        .bind(value)
        .bind(serde_json::json!(hits).to_string())
        .bind(serde_json::json!(jobs).to_string())
        .bind(run.at)
        .execute(&mut *tx)
        .await?;
    if value > before {
        let event = produce::Event::new("counter_reached", key)
            .about(target)
            .counter_reached(name, before, value)
            .with(|e| {
                e.channel = ev.channel.clone();
                e.category = ev.category.clone();
            });
        produce::event(&mut tx, run.state, run.server, &event).await?;
    }
    tx.commit().await?;
    Ok(Acted::Done)
}

/// The link to message `id` of `channel` in `server`, on the instance's public address when it
/// has one.
fn link(run: &Run<'_>, channel: i64, id: i64) -> String {
    let base = run
        .state
        .instance
        .public_url
        .as_ref()
        .map(|u| u.as_str().trim_end_matches('/').to_string())
        .unwrap_or_default();
    format!("{base}/s/{}/{channel}/{id}/", run.server)
}

/// Reposts the event's message to the starboard once it has enough of its emoji.
pub(super) async fn repost(run: &Run<'_>, aid: &str) -> Result<Acted, ApiError> {
    let Some(Kit::Starboard {
        emoji,
        threshold,
        channel,
        self_star,
    }) = &run.automation.kit
    else {
        return Ok(Acted::Skipped(Skip::NotBuilt));
    };
    let Some(board) = num(&Some(channel.clone())) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let Some(Id::Num(source)) = run.ev.and_then(|e| e.message.clone()) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let db = &run.state.db;
    let Some(row) = sqlx::query("SELECT m.channel_id, m.author, m.thread_root_id, EXISTS(SELECT 1 FROM e2ee_bodies e WHERE e.message_id = m.id) FROM messages m JOIN channels c ON c.id = m.channel_id WHERE m.id = $1 AND c.server = $2")
        .bind(source)
        .bind(run.server)
        .fetch_optional(db)
        .await?
    else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let (from, author, root): (i64, String, Option<i64>) =
        (row.try_get(0)?, row.try_get(1)?, row.try_get(2)?);
    let sealed = row.try_get::<bool, _>(3).unwrap_or(false)
        || row.try_get::<i64, _>(3).is_ok_and(|n| n != 0);
    if from == board || author.starts_with("@auto:") || sealed || root.is_some() {
        return Ok(Acted::Skipped(Skip::Trigger));
    }
    let Some(user) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if resolve_message(db, source, Some(&user), &Proof::none())
        .await
        .is_err()
    {
        return Ok(Acted::Skipped(Skip::Unseen));
    }
    let count: i64 = sqlx::query("SELECT COUNT(*) FROM reactions WHERE message_id = $1 AND emoji = $2 AND ($3 OR username <> $4)")
        .bind(source)
        .bind(emoji)
        .bind(*self_star)
        .bind(&author)
        .fetch_one(db)
        .await?
        .try_get(0)?;
    let href = link(run, from, source);
    let text = format!("{emoji} {count} {href}");
    let poster = format!("@auto:{}", run.acts.id());
    match reposted(run, board, &poster, &href).await? {
        None if count < i64::from(*threshold) => Ok(Acted::Skipped(Skip::Conditions)),
        None => {
            let to = Into {
                channel: board,
                thread: None,
                reply: None,
            };
            Box::pin(post(run, aid, to, Parts::text(&text), false)).await
        }
        Some((_, was)) if was == text => Ok(Acted::Skipped(Skip::Already)),
        Some((id, _)) => Box::pin(recount(run, board, id, &text)).await,
    }
}

/// How many of the automation's newest posts in its starboard channel it looks through for the
/// repost of a message.
const LOOK_BACK: i64 = 200;

/// The automation's post in `board` that reposted the message at `href`, with its text, among its
/// newest `LOOK_BACK` posts there, read as stored (sealed or not).
async fn reposted(
    run: &Run<'_>,
    board: i64,
    poster: &str,
    href: &str,
) -> Result<Option<(i64, String)>, ApiError> {
    let db = &run.state.db;
    let ids: Vec<i64> = sqlx::query(
        "SELECT id FROM messages WHERE channel_id = $1 AND author = $2 ORDER BY id DESC LIMIT $3",
    )
    .bind(board)
    .bind(poster)
    .bind(LOOK_BACK)
    .fetch_all(db)
    .await?
    .iter()
    .map(|r| r.try_get(0))
    .collect::<sqlx::Result<_>>()?;
    let ring = crate::db::ring(db);
    let mut conn = db.acquire().await?;
    let tail = format!(" {href}");
    for id in ids {
        if let Some((_, _, Opened { parts, unreadable })) =
            stored_parts(ring.clone(), &mut conn, id).await?
            && !unreadable
            && parts.content.ends_with(&tail)
        {
            return Ok(Some((id, parts.content)));
        }
    }
    Ok(None)
}

/// Puts `text` in the starboard post `id`, at most every `STAR_EDIT_EVERY` seconds, stored as the
/// channel stores its messages.
async fn recount(run: &Run<'_>, board: i64, id: i64, text: &str) -> Result<Acted, ApiError> {
    let db = &run.state.db;
    let at = run.state.clock.unix();
    let mut conn = db.acquire().await?;
    let key = format!("star:{id}:{}", at.div_euclid(STAR_EDIT_EVERY));
    if super::super::queue::effect(&mut conn, &key, at)
        .await?
        .is_none()
    {
        return Ok(Acted::Skipped(Skip::Rate));
    }
    drop(conn);
    let (mut tx, _, writer) =
        begin_message_write(db, Some(board), None, Writer::Member, false).await?;
    let Some((
        _,
        author,
        Opened {
            mut parts,
            unreadable,
        },
    )) = stored_parts(crate::db::ring(db), &mut tx, id).await?
    else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    if unreadable {
        return Ok(Acted::Skipped(Skip::Gone));
    }
    parts.content = text.to_string();
    store_parts(&mut tx, writer.as_ref(), id, &author, &parts).await?;
    sqlx::query("UPDATE messages SET edited_at = $1 WHERE id = $2")
        .bind(at)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    run.state.hub.broadcast(WsEvent::MessageUpdated {
        server: Some(run.server.to_string()),
        channel_id: Some(board),
        update: Updated::stub(id, None, Some(at)),
        dm_users: Vec::new(),
    });
    Ok(Acted::Done)
}

/// Posts the sticky's text again at the bottom of its channel when enough came after it.
pub(super) async fn sticky(run: &Run<'_>, aid: &str) -> Result<Acted, ApiError> {
    let Some(Kit::Sticky {
        channel,
        text,
        every,
        min_seconds,
    }) = &run.automation.kit
    else {
        return Ok(Acted::Skipped(Skip::NotBuilt));
    };
    let Some(ch) = num(&Some(channel.clone())) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let poster = format!("@auto:{}", run.acts.id());
    let db = &run.state.db;
    let last = sqlx::query("SELECT id, created_at FROM messages WHERE channel_id = $1 AND author = $2 AND thread_root_id IS NULL ORDER BY id DESC LIMIT 1")
        .bind(ch)
        .bind(&poster)
        .fetch_optional(db)
        .await?;
    let (after, since) = match &last {
        Some(r) => (r.try_get::<i64, _>(0)?, r.try_get::<i64, _>(1)?),
        None => (0, 0),
    };
    let came: i64 = sqlx::query("SELECT COUNT(*) FROM messages WHERE channel_id = $1 AND id > $2 AND thread_root_id IS NULL AND author <> $3")
        .bind(ch)
        .bind(after)
        .bind(&poster)
        .fetch_one(db)
        .await?
        .try_get(0)?;
    let at = run.state.clock.unix();
    if last.is_some() && (came < i64::from(*every) || at - since < i64::from(*min_seconds)) {
        return Ok(Acted::Skipped(Skip::Conditions));
    }
    let mut conn = db.acquire().await?;
    let key = format!("sticky:{ch}:{}", at.div_euclid(STICKY_EVERY));
    if super::super::queue::effect(&mut conn, &key, at)
        .await?
        .is_none()
    {
        return Ok(Acted::Skipped(Skip::Rate));
    }
    drop(conn);
    let to = Into {
        channel: ch,
        thread: None,
        reply: None,
    };
    let acted = Box::pin(post(run, aid, to, Parts::text(text), false)).await?;
    if !matches!(acted, Acted::Done) || last.is_none() {
        return Ok(acted);
    }
    let gone = sqlx::query("DELETE FROM messages WHERE id = $1 AND author = $2")
        .bind(after)
        .bind(&poster)
        .execute(db)
        .await?
        .rows_affected();
    if gone > 0 {
        run.state.hub.broadcast(WsEvent::MessageDeleted {
            at: crate::ws::At {
                server: Some(run.server.to_string()),
                channel_id: Some(ch),
                dm_id: None,
                dm_users: None,
            },
            id: after,
            thread_root_id: None,
            notice: Some(false),
        });
    }
    Ok(Acted::Done)
}

/// Posts a log card (or an alert's, `alert` its text) in `channel` as the automation: what the
/// event was, to or by whom and where (`card::card`), with the message's text quoted only for a
/// `log` with `content: text` (which a trigger that lists its channels one by one allows) and a
/// message that isn't encrypted. The post renders the alert's text as a template once; the card
/// stays as written.
pub(super) async fn card_post(
    run: &Run<'_>,
    aid: &str,
    channel: &rchat_automation::eval::Id,
    content: rchat_automation::model::LogContent,
    alert: Option<&str>,
) -> Result<Acted, ApiError> {
    let Some(ev) = run.ev else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let Some(ch) = num(&Some(channel.clone())) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let at: Option<String> = match num(&ev.channel) {
        Some(id) => sqlx::query("SELECT name FROM channels WHERE id = $1")
            .bind(id)
            .fetch_optional(&run.state.db)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?,
        None => None,
    };
    let quoted = match content {
        rchat_automation::model::LogContent::Text => ev
            .content
            .as_ref()
            .filter(|c| !c.encrypted)
            .and_then(|c| c.text.as_deref()),
        rchat_automation::model::LogContent::Metadata => None,
    };
    let card = rchat_automation::card::card(ev, at.as_deref(), quoted)
        .replace('{', "{{")
        .replace('}', "}}");
    let body = match alert {
        Some(text) => format!("{text}\n\n{card}"),
        None => card,
    };
    let to = Into {
        channel: ch,
        thread: None,
        reply: None,
    };
    let target = ev.member.as_ref().map_or_else(
        || num(&ev.channel).map_or_else(|| "server".to_string(), |id| format!("#{id}")),
        |member| member.name.clone(),
    );
    let components = if alert.is_none()
        || (run.automation.safety()
            && crate::api::onboarding::waiting::snapshot(
                &mut *run.state.db.acquire().await?,
                run.server,
                &target,
            )
            .await?
            .is_none())
    {
        Vec::new()
    } else {
        rchat_automation::card::moderation_components(ev)
    };
    let slot = super::super::cards::reserve(
        run.state,
        &run.acts,
        run.server,
        &format!("channel:{ch}"),
        &target,
        ev.at,
    )
    .await?;
    run.acts.gathered(slot);
    let parts = Parts {
        text: &body,
        embed: None,
        components: &components,
    };
    Box::pin(super::posts::post_in(
        run,
        aid,
        to,
        parts,
        false,
        Some(slot),
    ))
    .await
}

/// Posts the role panel of action `aid` in `channel`, its buttons or menu from the kit, as the
/// automation, then takes away the panel posts it made there before.
pub(super) async fn post_panel(
    run: &Run<'_>,
    aid: &str,
    channel: &rchat_automation::eval::Id,
    text: &str,
) -> Result<Acted, ApiError> {
    let Some(components) = rchat_automation::panel::components_for(run.automation, aid) else {
        return Ok(Acted::Skipped(Skip::NotBuilt));
    };
    let Some(ch) = num(&Some(channel.clone())) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let poster = format!("@auto:{}", run.acts.id());
    let db = &run.state.db;
    let before: Vec<i64> = sqlx::query("SELECT m.id FROM messages m JOIN automation_posts p ON p.message_id = m.id WHERE m.channel_id = $1 AND m.author = $2 AND p.components IS NOT NULL")
        .bind(ch)
        .bind(&poster)
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect::<sqlx::Result<_>>()?;
    let to = Into {
        channel: ch,
        thread: None,
        reply: None,
    };
    let parts = Parts {
        text,
        embed: None,
        components: &components,
    };
    let acted = Box::pin(post(run, aid, to, parts, false)).await?;
    if !matches!(acted, Acted::Done) {
        return Ok(acted);
    }
    for id in before {
        let gone = sqlx::query("DELETE FROM messages WHERE id = $1 AND author = $2")
            .bind(id)
            .bind(&poster)
            .execute(db)
            .await?
            .rows_affected();
        if gone > 0 {
            run.state.hub.broadcast(WsEvent::MessageDeleted {
                at: crate::ws::At {
                    server: Some(run.server.to_string()),
                    channel_id: Some(ch),
                    dm_id: None,
                    dm_users: None,
                },
                id,
                thread_root_id: None,
                notice: Some(false),
            });
        }
    }
    Ok(Acted::Done)
}

/// Opens a ticket for the member who pressed the ticket panel: a restricted text channel in the
/// kit's category, made as the automation through the channel creation path, that the member
/// and the kit's staff roles view, with the kit's intro posted in it. At most
/// `max_open_per_member` open tickets per member and panel (within `TICKETS_OPEN_PER_MEMBER`),
/// and `TICKETS_OPEN_PER_SERVER` per server, counted with the number reserved under the server's
/// lock.
pub(super) async fn open_ticket(run: &Run<'_>, i: usize, aid: &str) -> Result<Acted, ApiError> {
    let Some(Kit::Tickets {
        category,
        staff_roles,
        name,
        max_open_per_member,
        intro,
        close_after_days: _,
    }) = &run.automation.kit
    else {
        return Ok(Acted::Skipped(Skip::NotBuilt));
    };
    let Some(opener) = super::moderation::member_of(run) else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let db = &run.state.db;
    let limits = &run.state.limits;
    let placed = match super::channels::placed::<grants::ManageChannels>(run, i).await? {
        Ok(placed) => placed,
        Err(acted) => return Ok(acted),
    };
    let Some(user) = owner(run).await? else {
        return Ok(Acted::Skipped(Skip::Gone));
    };
    let access = match resolve_server(db, run.server, Some(&user), &Proof::none()).await {
        Ok(access) => access,
        Err(e) => return refused(e),
    };
    let Some(manage) = Managing::automated(&access, &placed) else {
        return Ok(Acted::Skipped(Skip::Unseen));
    };
    let at = run.state.clock.unix();
    let per_member = i64::from(*max_open_per_member).min(limits.tickets_open_per_member);
    let mut tx = db.begin().await?;
    crate::db::lock_server(&mut tx, run.server).await?;
    let mine: i64 = sqlx::query("SELECT COUNT(*) FROM tickets WHERE server = $1 AND opener = $2 AND automation_id = $3 AND status = 'open'")
        .bind(run.server)
        .bind(&opener)
        .bind(run.acts.id())
        .fetch_one(&mut *tx)
        .await?
        .try_get(0)?;
    let open: i64 =
        sqlx::query("SELECT COUNT(*) FROM tickets WHERE server = $1 AND status = 'open'")
            .bind(run.server)
            .fetch_one(&mut *tx)
            .await?
            .try_get(0)?;
    if mine >= per_member || open >= limits.tickets_open_per_server {
        return Ok(Acted::Skipped(Skip::Cap));
    }
    let reserved = sqlx::query("INSERT INTO tickets(server, automation_id, number, opener, opened_at) SELECT $1, $2, COALESCE(MAX(number), 0) + 1, $3, $4 FROM tickets WHERE server = $1 ON CONFLICT DO NOTHING RETURNING id, number")
        .bind(run.server)
        .bind(run.acts.id())
        .bind(&opener)
        .bind(at)
        .fetch_optional(&mut *tx)
        .await?
        .map(|row| Ok::<_, sqlx::Error>((row.try_get::<i64, _>(0)?, row.try_get::<i64, _>(1)?)))
        .transpose()?;
    tx.commit().await?;
    let Some((ticket, number)) = reserved else {
        return Ok(Acted::Failed("No ticket number was free".into()));
    };
    let new = NewChannel {
        name: name.replace("{count}", &format!("{number:04}")),
        kind: ChannelKind::Text,
        restrict_view: true,
        user_limit: 0,
        text_only: false,
        category_id: num(&Some(category.clone())),
    };
    let channel = match add_channel(run.state, &manage, new).await {
        Ok(channel) => channel,
        Err(e) => {
            sqlx::query("DELETE FROM tickets WHERE id = $1")
                .bind(ticket)
                .execute(db)
                .await?;
            return refused(e);
        }
    };
    let mut tx = db.begin().await?;
    let actor = manage.actor().clone();
    rule(
        &mut tx,
        run.server,
        &actor,
        channel.id,
        &format!("u:{opener}"),
        true,
    )
    .await?;
    for role in staff_roles {
        if let Some(role) = num(&Some(role.clone())) {
            rule(
                &mut tx,
                run.server,
                &actor,
                channel.id,
                &format!("r:{role}"),
                true,
            )
            .await?;
        }
    }
    sqlx::query("UPDATE tickets SET channel_id = $1 WHERE id = $2")
        .bind(channel.id)
        .bind(ticket)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    run.state.hub.broadcast(WsEvent::ChannelPermsChanged {
        server: run.server.to_string(),
        channel_id: channel.id,
    });
    let to = Into {
        channel: channel.id,
        thread: None,
        reply: None,
    };
    Box::pin(post(run, aid, to, Parts::text(intro), true)).await
}

/// The automation a ticket channel's ticket belongs to, as an undo record names it, with how many
/// days its kit keeps a closed ticket.
async fn ticket_automation(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    channel: i64,
) -> sqlx::Result<Option<(i64, String, String, u32)>> {
    let row = sqlx::query("SELECT a.id, a.name, a.owner, a.body FROM tickets t JOIN automations a ON a.id = t.automation_id WHERE t.channel_id = $1 AND t.server = $2")
        .bind(channel)
        .bind(server)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let (id, name, owner, body): (i64, String, Option<String>, String) = (
        row.try_get(0)?,
        row.try_get(1)?,
        row.try_get(2)?,
        row.try_get(3)?,
    );
    let days = match serde_json::from_str::<rchat_automation::model::Automation>(&body)
        .ok()
        .and_then(|a| a.kit)
    {
        Some(Kit::Tickets {
            close_after_days, ..
        }) => close_after_days,
        _ => 0,
    };
    Ok(owner.map(|owner| (id, name, owner, days)))
}

/// Queues the deletion of closed ticket channel `channel` after its kit's `close_after_days`
/// (none for 0), on the caller's transaction; the marker it places is the deletion's own until a
/// reopen takes it. Answers when it is due.
pub(crate) async fn schedule_delete(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    channel: i64,
    at: i64,
) -> sqlx::Result<Option<i64>> {
    let Some((automation, name, owner, days)) =
        ticket_automation(&mut *conn, server, channel).await?
    else {
        return Ok(None);
    };
    if days == 0 {
        return Ok(None);
    }
    let due = at + i64::from(days) * 86_400;
    let record = Record {
        undo: Restore::Ticket { channel },
        aid: String::new(),
        automation,
        name,
        owner,
        answers: None,
    };
    let undo = Undo::new(server, automation, record, Cause::none(), due);
    marks::touch(
        &mut *conn,
        &Restore::Ticket { channel }.key(server),
        Some(&undo),
    )
    .await?;
    Ok(Some(due))
}

/// Keeps ticket channel `channel`: its queued deletion finds its marker gone.
pub(crate) async fn keep(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    channel: i64,
) -> sqlx::Result<()> {
    marks::touch(conn, &Restore::Ticket { channel }.key(server), None).await
}
