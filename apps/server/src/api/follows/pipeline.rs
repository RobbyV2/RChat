use axum::http::StatusCode;
use rchat_content::follows::Writer;
use rchat_settings::features as fs;
use sqlx::AnyConnection;

use super::{AutoPublish, PublishRight, Published, delivery, store};
use crate::api::{ApiError, Settings, access::switches::Switches};
use crate::state::AppState;

pub(in crate::api) enum AutoBudget {
    Skip,
    Limited,
    Ready {
        recipients: delivery::Recipients,
        per_minute: i64,
    },
}

impl AutoBudget {
    /// Read other accounts before taking the sender's message-write lock. The actual
    /// channel flag and writer are checked a second time in the message transaction.
    pub(in crate::api) async fn prepare(
        state: &AppState,
        settings: &Settings,
        ch: Option<i64>,
        thread: Option<i64>,
        writer: Writer,
        switches: &Switches,
    ) -> Result<Self, ApiError> {
        let Some(ch) = ch else { return Ok(Self::Skip) };
        if thread.is_some()
            || !matches!(writer, Writer::Member | Writer::Webhook)
            || switches.part::<fs::Following>().is_none()
            || switches.part::<fs::FollowOut>().is_none()
        {
            return Ok(Self::Skip);
        }
        let enabled: Option<i64> =
            sqlx::query_scalar("SELECT auto_publish FROM channels WHERE id=$1 AND announce=1")
                .bind(ch)
                .fetch_optional(&state.db)
                .await?;
        if enabled != Some(1) {
            return Ok(Self::Skip);
        }
        match delivery::recipients(state, settings, ch, true).await {
            Ok(recipients) => Ok(Self::Ready {
                recipients,
                per_minute: settings.follow_publishes_per_minute,
            }),
            Err(e)
                if e.reason()
                    .and_then(|r| r.control.as_ref())
                    .is_some_and(|v| v.as_str() == "follow_queue_max") =>
            {
                Ok(Self::Limited)
            }
            Err(e) => Err(e),
        }
    }

    pub(in crate::api) async fn finish(
        self,
        state: &AppState,
        tx: &mut AnyConnection,
        grant: Option<AutoPublish>,
        id: i64,
        at: i64,
    ) -> Result<(Option<i64>, bool), ApiError> {
        let Some(grant) = grant else {
            if let Self::Ready { recipients, .. } = self {
                recipients.release().await;
            }
            return Ok((None, false));
        };
        match self {
            Self::Skip => return Ok((None, false)),
            Self::Ready {
                recipients,
                per_minute,
            } => match recipients
                .publish_rate(state, grant.channel, per_minute)
                .await
            {
                Ok(()) => {
                    let ch = grant.channel;
                    let at = store::finish_auto(tx, grant, id, at).await?;
                    recipients.queue(tx, ch, id, at, false).await?;
                    return Ok((Some(at), false));
                }
                Err(e) if e.status() == StatusCode::TOO_MANY_REQUESTS => recipients.release().await,
                Err(e) => return Err(e),
            },
            Self::Limited => {}
        }
        sqlx::query("INSERT INTO missed_publications(message_id,server) SELECT $1,server FROM channels WHERE id=$2 ON CONFLICT(message_id) DO NOTHING")
            .bind(id).bind(grant.channel).execute(tx).await?;
        Ok((None, true))
    }
}

pub(super) async fn publish(
    state: &AppState,
    settings: &Settings,
    right: &PublishRight<'_>,
) -> Result<(Published, bool), ApiError> {
    let id = right.message.key().id();
    let ch = right.channel.id();
    {
        let mut tx = store::lock(&state.db, right).await?;
        if let Some(p) = store::current(&mut tx, id, ch).await? {
            return Ok((p, false));
        }
    }
    // Another publisher may win before this reservation or before we hold the source lock.
    let prepared = delivery::recipients(state, settings, ch, true).await;
    let mut tx = store::lock(&state.db, right).await?;
    if let Some(p) = store::current(&mut tx, id, ch).await? {
        if let Ok(recipients) = prepared {
            recipients.release().await;
        }
        return Ok((p, false));
    }
    let recipients = prepared?;
    if let Err(e) = recipients
        .publish_rate(state, ch, settings.follow_publishes_per_minute)
        .await
    {
        recipients.release().await;
        return Err(e);
    }
    let at = state.clock.unix();
    let (published, new) = store::publish(&mut tx, right, at).await?;
    if new {
        recipients.queue(&mut tx, ch, id, at, false).await?;
        super::record(&mut tx, right, crate::api::audit::Action::MessagePublish).await?;
        sqlx::query("DELETE FROM missed_publications WHERE message_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    if new {
        crate::api::hooks::queue::FOLLOW.wake();
    }
    Ok((published, new))
}
