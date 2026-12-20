//! Messages an automation posts as itself: through its owner's access to the channel and their
//! right to send there, without slow mode or the per-account message rate, which the
//! automation's own buckets stand in for.

use crate::api::SettingsExt as _;
use crate::api::access::{Proof, resolve_channel};
use crate::api::messages::{PostSource, Quoted, SendReq, insert_message, partial_quote, replied};
use crate::api::pings::{
    GroupRights, PingScope, RoleRights, UserMentions, group_mentions_as, ping_message_for,
    store_group_pings,
};
use crate::api::rich_embeds::{Cards, RichEmbed};
use crate::api::text::Text;
use crate::api::{ApiError, Settings, embeds};
use crate::automations::exec::AutoPost;
use crate::db::User;
use crate::state::AppState;
use crate::ws::WsEvent;
use rchat_settings::features::Gifs;
use sqlx::Row;

/// Who a post may ping: `@username`s, roles anyone may mention, and `@everyone`, `@here` and
/// the other roles.
pub(crate) struct Pings {
    pub users: bool,
    pub roles: bool,
    pub everyone: bool,
}

/// A post of an automation for its owner (`owner`, without site powers).
pub(crate) struct Post<'a> {
    pub as_post: &'a AutoPost,
    pub owner: &'a User,
    pub channel: i64,
    /// The root message of the thread it goes into.
    pub thread: Option<i64>,
    pub reply: Option<i64>,
    pub text: String,
    pub embeds: Vec<RichEmbed>,
    pub pings: Pings,
}

/// The message `reply` names, when it is a message of the channel a post may quote: the
/// thread's root or a reply in it for a thread post, a top-level one otherwise.
async fn quote_of(
    state: &AppState,
    channel: i64,
    thread: Option<i64>,
    reply: i64,
    mention: bool,
) -> Result<Option<Quoted>, ApiError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT author, thread_root_id FROM messages m WHERE m.id = $1 AND m.channel_id = $2 AND m.kind IN ('user', 'poll') AND {}",
        crate::db::LIVE_MESSAGE
    )))
        .bind(reply)
        .bind(channel)
        .fetch_optional(&state.db)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let (author, root): (String, Option<i64>) = (row.try_get(0)?, row.try_get(1)?);
    let here = match thread {
        Some(t) => reply == t || root == Some(t),
        None => root.is_none(),
    };
    Ok(here.then_some(Quoted {
        id: reply,
        mention,
        author,
    }))
}

/// Posts `post`. The owner must open the channel and may send in it now, slow mode aside.
pub(crate) async fn post(state: &AppState, post: Post<'_>) -> Result<(), ApiError> {
    let Post {
        as_post,
        owner,
        channel: id,
        thread,
        reply,
        text,
        embeds: list,
        pings,
    } = post;
    let db = &state.db;
    let settings = Settings::cached(db).await;
    let channel = resolve_channel(db, id, Some(owner), &Proof::none()).await?;
    channel.automation_send(db).await?;
    let switches = channel.switches(&settings);
    let screened = Text::screened(&settings, text)?;
    let cards = Cards::hook(list, &settings, &switches)?;
    let quote = match reply {
        Some(r) => quote_of(state, id, thread, r, pings.users).await?,
        None => None,
    };
    let server = channel.server().name().to_string();
    let groups = match thread {
        Some(_) => Vec::new(),
        None => {
            group_mentions_as(
                db,
                &server,
                screened.as_str(),
                GroupRights {
                    everyone: switches.part().filter(|_| pings.everyone),
                    any_role: pings.everyone,
                    roles: match pings.roles {
                        true => RoleRights::Mentionable,
                        false => RoleRights::Nothing,
                    },
                },
                state.limits.message_role_mentions_max,
            )
            .await?
        }
    };
    let users = match pings.users {
        true => UserMentions::All,
        false => UserMentions::Only(Vec::new()),
    };
    let sent = crate::automations::guard::Sent {
        server: &server,
        channel: id,
        writer: crate::automations::guard::Writer::Automation(as_post.id()),
        shape: crate::automations::guard::Shape {
            reply: quote.is_some(),
            thread: thread.is_some(),
            groups: crate::api::messages::group_tokens(&groups),
            ..Default::default()
        },
        edit: None,
    };
    let text =
        Text::guarded(Box::pin(crate::automations::guard::message(state, sent, screened)).await?);
    let poster = as_post.poster();
    let content = text.as_str().to_string();
    if append(state, as_post, &server, id, &content).await? {
        return Ok(());
    }
    let message = Box::pin(insert_message(
        state,
        Some(id),
        None,
        thread,
        &poster,
        text,
        SendReq::text(content.clone(), None),
        quote.as_ref(),
        groups,
        PostSource::Automation(as_post),
        cards,
        false,
        None,
        &switches,
    ))
    .await;
    let message = match message {
        Ok(message) => message,
        Err(e)
            if e.error() == "Posted already"
                && append(state, as_post, &server, id, &content).await? =>
        {
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    if !message.no_previews {
        embeds::spawn_unfurl(
            state,
            Some(server.clone()),
            Some(id),
            None,
            None,
            (message.id, &message.content),
            switches.part::<Gifs>(),
        );
    }
    store_group_pings(state, &channel, &message).await;
    state.hub.broadcast(WsEvent::Message {
        at: crate::ws::At {
            server: Some(server),
            channel_id: Some(id),
            dm_id: None,
            dm_users: None,
        },
        message: Box::new(partial_quote(message.clone())),
    });
    ping_message_for(
        state,
        PingScope::Channel(&channel),
        &message,
        &poster,
        replied(&quote),
        &users,
    )
    .await;
    super::push::message(state, &message).await;
    Ok(())
}

/// Keep the card and its effect on the same transaction. Its author and destination
/// must be the ones that won the slot; the caller checked the owner's send rights.
async fn append(
    state: &AppState,
    post: &AutoPost,
    server: &str,
    channel: i64,
    item: &str,
) -> Result<bool, ApiError> {
    use super::seal::{EditStamp, edit_parts, stored_parts};
    use crate::crypt::body::Scope;
    use crate::ws::Updated;
    use rchat_automation::budget::Gatherer;
    let Some((slot, entry)) = &post.gathered else {
        return Ok(false);
    };
    if sqlx::query("SELECT id FROM automation_cards WHERE id=$1 AND message_id IS NOT NULL")
        .bind(slot.id)
        .fetch_optional(&state.db)
        .await?
        .is_none()
    {
        return Ok(false);
    }
    let at = state.clock.unix();
    let (mut tx, _, writer) = super::messages::begin_message_write(
        &state.db,
        Some(channel),
        None,
        rchat_content::follows::Writer::Member,
        false,
    )
    .await?;
    if crate::automations::queue::effect(&mut tx, &post.key, at)
        .await?
        .is_none()
    {
        return Ok(true);
    }
    let added = slot.add(&mut tx, entry, at).await?;
    let Some(message) = added.message else {
        return Ok(false);
    };
    // A gathered card can contain several targets. Its first moderation component
    // would otherwise continue to act on only the first event while the body shows
    // more than one. Remove controls once the card has gathered a second entry.
    if added.count > 1 {
        sqlx::query("UPDATE automation_posts SET components = NULL WHERE message_id = $1")
            .bind(message)
            .execute(&mut *tx)
            .await?;
    }
    let Some((Some(Scope::Channel(ch)), author, mut opened)) =
        stored_parts(crate::db::ring(&state.db), &mut tx, message).await?
    else {
        return Err(super::access::not_found());
    };
    if author != post.author() || ch != channel || opened.unreadable {
        return Err(super::access::not_found());
    }
    opened.parts.content = Gatherer::render(
        &opened.parts.content,
        added.count,
        item,
        slot.summary,
        state.limits.message_max_chars,
    );
    edit_parts(
        &mut tx,
        writer.as_ref(),
        message,
        &author,
        &opened.parts,
        EditStamp {
            at,
            no_previews: true,
            links_changed: true,
        },
    )
    .await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::MessageUpdated {
        server: Some(server.to_owned()),
        channel_id: Some(channel),
        update: Updated::stub(message, None, Some(at)),
        dm_users: Vec::new(),
    });
    Ok(true)
}
