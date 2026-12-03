use std::time::Duration;

use axum::http::StatusCode;
use rchat_content::follows::State as FollowState;
use rchat_settings::features as fs;
use sqlx::{AnyConnection, Row};

use super::delivery;
use super::subscriptions::{RowData, Selection};
use crate::api::access::switches::{On, Switches};
use crate::api::access::{
    Proof, ResolvedChannel, ResolvedMessage, resolve_message, webhook_channel,
};
use crate::api::messages::{
    PostSource, Quotes, SendReq, insert_message, load_broadcast, load_message,
};
use crate::api::rich_embeds::Cards;
use crate::api::{
    ApiError, MediaRef, Message, Settings, allowed, polls, profiles, text::Text, webhooks,
};
use crate::crypt::body::{Opened, Writer};
use crate::db::job_queue::{FOLLOW, Pool};
use crate::db::{Db, User};
use crate::state::AppState;
use crate::ws::{Updated, WsEvent};

/// Only a job that currently holds the shared delivery lease can write a followed message.
struct Claimed {
    id: i64,
    hook: i64,
    source: i64,
    lease: i64,
    attempts: i64,
}

impl Claimed {
    async fn read(db: &Db, id: i64, lease: i64) -> sqlx::Result<Option<Self>> {
        let row = sqlx::query(
            "SELECT hook_id,source_id,attempts FROM follow_jobs WHERE id=$1 AND claimed_at=$2",
        )
        .bind(id)
        .bind(lease)
        .fetch_optional(db)
        .await?;
        row.map(|r| {
            Ok(Self {
                id,
                hook: r.try_get(0)?,
                source: r.try_get(1)?,
                lease,
                attempts: r.try_get(2)?,
            })
        })
        .transpose()
    }

    /// A write can enqueue another edit after this worker has read the source. Clear the
    /// current lease and run again, or delete the job if nobody requested more work.
    async fn finish(&self, db: &Db, at: i64, failure: Option<&str>) -> Result<(), ApiError> {
        let mut tx = db.begin().await?;
        let deleted =
            sqlx::query("DELETE FROM follow_jobs WHERE id=$1 AND claimed_at=$2 AND again=0")
                .bind(self.id)
                .bind(self.lease)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        let changed = if deleted == 1 {
            true
        } else {
            sqlx::query("UPDATE follow_jobs SET again=0,claimed_at=0,next_at=$3,attempts=0 WHERE id=$1 AND claimed_at=$2")
                .bind(self.id).bind(self.lease).bind(at).execute(&mut *tx).await?.rows_affected()==1
        };
        if let Some(error) = failure.filter(|_| changed) {
            sqlx::query("UPDATE channel_follows SET last_error=$1 WHERE hook_id=$2")
                .bind(error)
                .bind(self.hook)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn defer(&self, db: &Db, due: i64, attempts: i64) -> sqlx::Result<()> {
        sqlx::query("UPDATE follow_jobs SET claimed_at=0,next_at=$3,attempts=$4 WHERE id=$1 AND claimed_at=$2")
            .bind(self.id).bind(self.lease).bind(due).bind(attempts).execute(db).await?;
        Ok(())
    }
}

/// The source message as the follow owner may read it, a live receiving channel, and the
/// currently claimed delivery. The producer supplies no member, frame or hook token.
pub(in crate::api) struct FollowSend<'a> {
    claim: &'a Claimed,
    owner: &'a User,
    source: &'a ResolvedMessage,
    dest: &'a ResolvedChannel,
    _intake: On<'a, fs::FollowIn>,
    pub(in crate::api) persona: webhooks::HookPost,
    message: &'a Message,
    published: i64,
    snapshot: Option<(On<'a, fs::Polls>, String)>,
    file: Option<super::files::CopiedFile<'a>>,
    gifs: bool,
}

impl FollowSend<'_> {
    pub(in crate::api) fn has_rich_copy(&self) -> bool {
        self.snapshot.is_some() || self.file.is_some()
    }

    pub(in crate::api) fn file(&self) -> Option<&MediaRef> {
        self.file.as_ref().map(super::files::CopiedFile::media)
    }

    /// Recheck source, destination, owner, publication and lease in the destination write.
    /// If a second process completed the same job first, dropping this transaction also
    /// drops the message it just inserted.
    pub(in crate::api) async fn record(
        &self,
        conn: &mut AnyConnection,
        id: i64,
        at: i64,
        writer: Option<&Writer>,
        no_previews: bool,
    ) -> Result<(), ApiError> {
        let source = self.source.channel().expect("channel publication");
        delivery::locked_switches(conn, source.id(), self.dest.id()).await?;
        let file = self.file();
        let rows=sqlx::query("INSERT INTO follow_copies(server,hook_id,message_id,source_id,source_server_name,source_channel_name,published_at,synced_edit,created_at,media_id,media_size,media_mime,media_spoiler)
            SELECT f.server,f.hook_id,$1,p.message_id,$2,$3,p.published_at,$4,$5,$11,$12,$13,$14 FROM follow_jobs j
            JOIN channel_follows f ON f.hook_id=j.hook_id JOIN webhooks h ON h.id=f.hook_id
            JOIN published_messages p ON p.message_id=j.source_id AND p.channel_id=f.source_channel_id
            WHERE j.id=$6 AND j.claimed_at=$7 AND h.channel_id=$8 AND h.creator=$9 AND f.ended_at IS NULL AND p.published_at=$10
            ON CONFLICT(hook_id,source_id) DO NOTHING")
            .bind(id).bind(&source.server().lite().display_name).bind(source.name())
            .bind(self.message.edited_at.unwrap_or(0)).bind(at).bind(self.claim.id)
            .bind(self.claim.lease).bind(self.dest.id()).bind(&self.owner.username).bind(self.published)
            .bind(file.map(|m| m.id.clone())).bind(file.and_then(|m| m.size)).bind(file.and_then(|m| m.mime.clone()))
            .bind(file.map_or(0, |m| i64::from(m.spoiler)))
            .execute(&mut *conn).await?.rows_affected();
        if rows != 1 {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                "The follow changed.",
            ));
        }
        if let Some((on, data)) = &self.snapshot {
            polls::store_snapshot(on, conn, id, data, writer).await?;
        }
        crate::api::messages::copy_previews(conn, self.claim.source, id, no_previews, self.gifs)
            .await?;
        self.delivered(conn, at).await
    }

    async fn delivered(&self, conn: &mut AnyConnection, at: i64) -> Result<(), ApiError> {
        let source = self.source.channel().expect("channel publication");
        sqlx::query("UPDATE channel_follows SET last_delivered_at=$1,last_error=NULL,source_server_name=$3,source_channel_name=$4 WHERE hook_id=$2")
            .bind(at).bind(self.claim.hook).bind(&source.server().lite().display_name).bind(source.name()).execute(conn).await?;
        Ok(())
    }

    async fn update(
        &self,
        state: &AppState,
        copy: i64,
        text: Text,
        cards: Cards,
        at: i64,
        switches: &Switches,
    ) -> Result<bool, ApiError> {
        let db = &state.db;
        let (mut tx, text_only, writer) = crate::api::messages::begin_message_write(
            db,
            Some(self.dest.id()),
            None,
            rchat_content::follows::Writer::Follow,
            self.has_rich_copy() || !cards.is_empty(),
        )
        .await?;
        let source = self.source.channel().expect("channel publication");
        delivery::locked_switches(&mut tx, source.id(), self.dest.id()).await?;
        let marked=sqlx::query("UPDATE follow_copies SET synced_edit=$1 WHERE hook_id=$2 AND source_id=$3 AND message_id=$4
            AND EXISTS (SELECT 1 FROM follow_jobs j JOIN channel_follows f ON f.hook_id=j.hook_id JOIN webhooks h ON h.id=f.hook_id
                        WHERE j.id=$5 AND j.claimed_at=$6 AND f.ended_at IS NULL AND h.channel_id=$7 AND h.creator=$8)")
            .bind(self.message.edited_at.unwrap_or(0)).bind(self.claim.hook).bind(self.claim.source).bind(copy).bind(self.claim.id)
            .bind(self.claim.lease).bind(self.dest.id()).bind(&self.owner.username).execute(&mut *tx).await?.rows_affected();
        if marked != 1 {
            return Ok(false);
        }
        let Some((
            _,
            author,
            Opened {
                mut parts,
                unreadable: false,
            },
        )) = crate::api::seal::stored_parts(crate::db::ring(db), &mut tx, copy).await?
        else {
            return Ok(false);
        };
        parts.content = text.into_parts().content;
        parts.embeds = cards.stored_form();
        crate::api::seal::store_parts(&mut tx, writer.as_ref(), copy, &author, &parts).await?;
        let no_previews = text_only
            || self.message.no_previews
            || self.message.embeds_hidden
            || switches.part::<fs::AssetPreviews>().is_none();
        sqlx::query("UPDATE messages SET edited_at=$2,no_previews=$3 WHERE id=$1")
            .bind(copy)
            .bind(at)
            .bind(i64::from(no_previews))
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM message_embeds WHERE message_id=$1")
            .bind(copy)
            .execute(&mut *tx)
            .await?;
        crate::api::messages::copy_previews(
            &mut tx,
            self.claim.source,
            copy,
            no_previews,
            self.gifs,
        )
        .await?;
        self.delivered(&mut tx, at).await?;
        tx.commit().await?;
        state.hub.broadcast(WsEvent::MessageUpdated {
            server: Some(self.dest.server().name().to_owned()),
            channel_id: Some(self.dest.id()),
            update: Updated::stub(copy, None, Some(at)),
            dm_users: Vec::new(),
        });
        Ok(true)
    }
}

enum Outcome {
    Done(bool),
    Wait(Duration),
}

async fn sync(state: &AppState, job: &Claimed, at: i64) -> Result<Outcome, ApiError> {
    let db = &state.db;
    let settings = Settings::cached(db).await;
    let Some(row) = RowData::read_page(db, Selection::Id, job.hook, 0)
        .await?
        .pop()
    else {
        return Ok(Outcome::Done(false));
    };
    if row.with_owner(&settings, rchat_content::follows::OwnerSees::Yes) != FollowState::Live {
        return Ok(Outcome::Done(false));
    }
    let Some(owner) = row.owner(db).await? else {
        return Ok(Outcome::Done(false));
    };
    let Some(source) =
        allowed(resolve_message(db, job.source, Some(&owner), &Proof::none()).await)?
    else {
        return Ok(Outcome::Done(false));
    };
    let Some(channel) = source.channel().filter(|c| Some(c.id()) == row.source) else {
        return Ok(Outcome::Done(false));
    };
    let Some(message) = load_message(db, source.key().id(), Quotes::Skip).await? else {
        return Ok(Outcome::Done(false));
    };
    let Some(published) = message.published_at else {
        return Ok(Outcome::Done(false));
    };
    if message.unreadable {
        return Err(ApiError::unavailable(
            "The original message could not be opened.",
            None,
        ));
    }
    let link: Option<Option<i64>> = sqlx::query_scalar(
        "SELECT message_id FROM follow_copies WHERE hook_id=$1 AND source_id=$2",
    )
    .bind(job.hook)
    .bind(job.source)
    .fetch_optional(db)
    .await?;
    let existing = match link {
        Some(None) => return Ok(Outcome::Done(false)),
        Some(Some(id)) => {
            let Some(copy) = load_message(db, id, Quotes::Skip).await? else {
                return Ok(Outcome::Done(false));
            };
            if copy.content == message.content && copy.rich_embeds == message.rich_embeds {
                return Ok(Outcome::Done(false));
            }
            Some(copy.id)
        }
        None => None,
    };
    let dest = webhook_channel(db, row.dest).await?;
    let switches = dest.switches(&settings);
    let intake = switches.on::<fs::FollowIn>()?;
    let author =
        match profiles::look_of(db, channel.server().name(), &message.author.username).await? {
            Some(look) => look.over(&message.author),
            None => message.author.clone(),
        };
    let persona = webhooks::HookPost::from_follow(job.hook, &author);
    let mut actor = User::stand_in(
        webhooks::author_key(job.hook),
        author.display_name,
        "!webhook",
        author.avatar_kind,
        author.avatar_color,
    );
    actor.avatar_image = author.avatar_image;
    let snapshot = switches.with::<fs::Polls, _>(polls::snapshot_of(db, job.source).await?)?;
    let shown = match &snapshot {
        Some((_, data)) => polls::snapshot_words(data),
        None => Vec::new(),
    };
    let polled = snapshot.is_some();
    if let Some((_, data)) = &snapshot {
        polls::check_snapshot(&settings, data)?;
    }
    let file = match existing {
        Some(_) => None,
        None => super::files::CopiedFile::of(&message, &switches, &settings)?,
    };
    let send = FollowSend {
        claim: job,
        owner: &owner,
        source: &source,
        dest: &dest,
        _intake: intake,
        persona,
        message: &message,
        published,
        snapshot,
        file,
        gifs: switches.part::<fs::Gifs>().is_some(),
    };
    let text = Text::screened(&settings, message.content.clone())?.showing(shown);
    crate::api::check_len(text.as_str(), state.limits.message_max_chars, "Message")?;
    let sent = crate::automations::guard::Sent {
        server: dest.server().name(),
        channel: dest.id(),
        writer: crate::automations::guard::Writer::Webhook,
        shape: crate::automations::guard::Shape {
            attachments: u32::from(send.file().is_some()),
            poll: polled,
            ..Default::default()
        },
        edit: existing,
    };
    let text =
        Text::guarded(Box::pin(crate::automations::guard::message(state, sent, text)).await?);
    let cards = Cards::hook(message.rich_embeds.clone(), &settings, &switches)?;
    if let Err(wait) =
        delivery::delivery_pace(state, row.dest, settings.follow_deliveries_per_minute).await
    {
        return Ok(Outcome::Wait(wait));
    }
    if let Some(id) = existing {
        return send
            .update(state, id, text, cards, at, &switches)
            .await
            .map(Outcome::Done);
    }
    let posted = insert_message(
        state,
        Some(row.dest),
        None,
        None,
        &actor,
        text,
        SendReq::text(message.content.clone(), None),
        None,
        Vec::new(),
        PostSource::Follow(&send),
        cards,
        message.no_previews || message.embeds_hidden,
        None,
        &switches,
    )
    .await?;
    if let Some(copy) = load_broadcast(db, posted.id).await? {
        state.hub.broadcast(WsEvent::Message {
            server: Some(row.server),
            channel_id: Some(row.dest),
            dm_id: None,
            dm_users: None,
            message: Box::new(copy),
        });
    }
    Ok(Outcome::Done(true))
}

async fn run(state: &AppState, id: i64, at: i64) -> Result<bool, ApiError> {
    let db = &state.db;
    let Some(job) = Claimed::read(db, id, at.max(1)).await? else {
        return Ok(false);
    };
    match sync(state, &job, at).await {
        Ok(Outcome::Done(sent)) => {
            job.finish(db, at, None).await?;
            Ok(sent)
        }
        Ok(Outcome::Wait(wait)) => {
            job.defer(
                db,
                at.saturating_add(wait.as_secs().max(1).try_into().unwrap_or(i64::MAX)),
                job.attempts,
            )
            .await?;
            Ok(false)
        }
        Err(e)
            if e.status().is_server_error() && job.attempts + 1 < state.limits.follow_attempts =>
        {
            let delays = webhooks::BACKOFF;
            let seconds = delays[(job.attempts as usize).min(delays.len() - 1)];
            job.defer(db, at.saturating_add(seconds), job.attempts + 1)
                .await?;
            Ok(false)
        }
        Err(e) => {
            let error = match e.status() {
                StatusCode::CONFLICT | StatusCode::NOT_FOUND => None,
                status if status.is_server_error() => Some("The delivery could not finish."),
                _ => Some(e.error()),
            };
            job.finish(db, at, error).await?;
            Ok(false)
        }
    }
}

async fn dispatch(
    state: &AppState,
    pool: &Pool,
    at: i64,
) -> Result<Vec<tokio::task::JoinHandle<bool>>, ApiError> {
    FOLLOW
        .dispatch(&state.db, at, pool, |id| {
            let state = state.clone();
            async move { run(&state, id, at).await }
        })
        .await
}

pub(crate) fn spawn(state: &AppState) -> tokio::task::JoinHandle<()> {
    let state = state.clone();
    tokio::spawn(async move {
        let pool = Pool::new(state.limits.follow_workers);
        loop {
            if let Err(e) = dispatch(&state, &pool, state.clock.unix()).await {
                tracing::warn!("channel follow worker: {e}");
            }
            FOLLOW.wait().await;
        }
    })
}

#[cfg(test)]
pub(super) async fn run_due(state: &AppState, at: i64) -> Result<usize, ApiError> {
    let pool = Pool::new(state.limits.follow_workers);
    let mut sent = 0;
    loop {
        let jobs = dispatch(state, &pool, at).await?;
        if jobs.is_empty() {
            return Ok(sent);
        }
        for job in jobs {
            sent += usize::from(job.await.unwrap_or(false));
        }
    }
}
