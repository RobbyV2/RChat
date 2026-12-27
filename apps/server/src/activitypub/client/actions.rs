use super::*;
use crate::server::branded::escape_html;
use api::{ProfanityTarget, SettingsExt, access_profiles::content};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const CONTEXT: &str = "https://www.w3.org/ns/activitystreams";

pub(super) fn text<'a>(raw: &'a str, field: &str) -> Result<&'a str, ApiError> {
    let value = raw.trim();
    if value.is_empty()
        || value.chars().count() > 500
        || value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(ApiError::invalid("Enter 1 to 500 characters.", field));
    }
    Ok(value)
}

async fn peer(conn: &mut AnyConnection, id: &str) -> Result<RemoteActor, ApiError> {
    let row =
        sqlx::query("SELECT host,username,name,inbox,key_id,public_key FROM ap_actors WHERE id=$1")
            .bind(id)
            .fetch_optional(conn)
            .await?
            .ok_or_else(not_found)?;
    Ok(RemoteActor {
        id: id.to_owned(),
        host: row.try_get(0)?,
        username: row.try_get(1)?,
        name: row.try_get(2)?,
        inbox: row.try_get(3)?,
        key_id: row.try_get(4)?,
        public_key: row.try_get(5)?,
    })
}

fn activity(
    id: &str,
    kind: &str,
    author: &str,
    recipient: &str,
    object: Value,
    public: bool,
) -> Value {
    let mut body = json!({"@context":CONTEXT,"id":id,"type":kind,"actor":author,"object":object});
    if public {
        body["to"] = json!([PUBLIC]);
        body["cc"] = json!([recipient]);
    } else {
        body["to"] = json!([recipient]);
    }
    body
}

/// Reconstruct Undo from the stored id and target, never from caller-supplied
/// activity JSON. A withdrawal needs no live feed row or opt-in. If the local
/// origin changed, do not speak for an actor at the old origin.
async fn withdraw(
    state: &AppState,
    conn: &mut AnyConnection,
    me: &User,
    remote: &str,
    original: &str,
    kind: &str,
    object: &str,
) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM ap_deliveries WHERE local_uid=$1 AND remote=$2 AND activity=$3")
        .bind(me.uid)
        .bind(remote)
        .bind(original)
        .execute(&mut *conn)
        .await?;
    let Ok(base) = origin(state) else {
        return Ok(());
    };
    let sender = actor(&base, &me.username);
    if !original.starts_with(&format!("{sender}/activities/"))
        || sqlx::query(
            "SELECT 1 FROM ap_moderation WHERE local_uid=$1 AND remote=$2 AND kind='block'",
        )
        .bind(me.uid)
        .bind(remote)
        .fetch_optional(&mut *conn)
        .await?
        .is_some()
    {
        return Ok(());
    }
    let recipient = peer(conn, remote).await?;
    let id = fresh_id(&base, &me.username)?;
    let revoke = if kind == "Create" {
        activity(
            &id,
            "Delete",
            &sender,
            remote,
            json!({"type":"Tombstone","formerType":"Note","id":object}),
            true,
        )
    } else {
        let public = kind == "Announce";
        let previous = activity(original, kind, &sender, remote, json!(object), public);
        activity(&id, "Undo", &sender, remote, previous, public)
    };
    delivery::enqueue(conn, &me.username, &recipient, &revoke, state.clock.unix()).await
}

/// Cleanup must work offline and after opt-out, but must not turn the
/// instance's actor cache into a directory for an account without access.
async fn manageable(state: &AppState, me: &User, id: &str) -> Result<(), ApiError> {
    check(state, me, Need::Manage).await?;
    if id.is_empty() || id.contains('\0') {
        return Err(not_found());
    }
    if sqlx::query(
        "SELECT 1 FROM ap_follows WHERE local_uid=$1 AND remote=$2
         UNION ALL SELECT 1 FROM ap_moderation WHERE local_uid=$1 AND remote=$2
         UNION ALL SELECT 1 FROM ap_reactions WHERE local_uid=$1 AND remote=$2
         UNION ALL SELECT 1 FROM ap_replies WHERE local_uid=$1 AND remote=$2
         UNION ALL SELECT 1 FROM ap_feed f JOIN ap_posts p ON p.id=f.post
             WHERE f.local_uid=$1 AND (f.actor=$2 OR p.actor=$2)
         LIMIT 1",
    )
    .bind(me.uid)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .is_some()
    {
        return Ok(());
    }
    check(state, me, Need::Receive).await?;
    let account = read::account(&mut *state.db.acquire().await?, me.uid, id).await?;
    read::host(state, &account.host, true).await
}

pub(super) async fn follow(
    state: &AppState,
    me: &User,
    input: ApFollow,
) -> Result<ApAccount, ApiError> {
    let need = if input.follow {
        Need::Follow
    } else {
        Need::Manage
    };
    let id = &input.actor;
    let expected = if input.follow {
        check(state, me, need).await?;
        let current = read::account(&mut *state.db.acquire().await?, me.uid, id).await?;
        if current.blocked {
            return Err(not_found());
        }
        read::host(state, &current.host, true).await?;
        read::host(state, &current.host, false).await?;
        Some(current.host)
    } else {
        manageable(state, me, id).await?;
        None
    };
    let mut tx = writer(state, me, need).await?;
    let before = read::account(&mut tx, me.uid, id).await?;
    if let Some(host) = expected {
        if before.blocked || before.host != host {
            return Err(not_found());
        }
        if before.following == ApFollowing::None {
            lookup::contact(state, me)?;
            let base = origin(state)?;
            let follow = fresh_id(&base, &me.username)?;
            let recipient = peer(&mut tx, id).await?;
            let now = state.clock.unix();
            sqlx::query(
                "INSERT INTO ap_follows(local_uid,remote,direction,state,activity,created_at)
                VALUES($1,$2,'out','pending',$3,$4)",
            )
            .bind(me.uid)
            .bind(id)
            .bind(&follow)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            let body = activity(
                &follow,
                "Follow",
                &actor(&base, &me.username),
                id,
                json!(id),
                false,
            );
            delivery::enqueue(&mut tx, &me.username, &recipient, &body, now).await?;
        }
    } else {
        let removed = sqlx::query_scalar::<_, String>(
            "DELETE FROM ap_follows WHERE local_uid=$1 AND remote=$2
             AND direction='out' RETURNING activity",
        )
        .bind(me.uid)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(original) = removed {
            sqlx::query("DELETE FROM ap_feed WHERE local_uid=$1 AND actor=$2")
                .bind(me.uid)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            withdraw(state, &mut tx, me, id, &original, "Follow", id).await?;
        }
    }
    let after = read::account(&mut tx, me.uid, id).await?;
    tx.commit().await?;
    Ok(after)
}

async fn target(
    state: &AppState,
    me: &User,
    post: &str,
    need: Need,
) -> Result<(Transaction<'static, Any>, RemoteActor), ApiError> {
    check(state, me, need).await?;
    let visible = read::target(state, me, post).await?;
    read::host(state, &visible.author.host, false).await?;
    let mut tx = writer(state, me, need).await?;
    read::recheck(&mut tx, me, &visible).await?;
    let recipient = peer(&mut tx, &visible.author.id).await?;
    if recipient.host != visible.author.host {
        return Err(not_found());
    }
    Ok((tx, recipient))
}

pub(super) async fn reaction(
    state: &AppState,
    me: &User,
    input: ApReaction,
) -> Result<(), ApiError> {
    let (kind, need) = match input.kind {
        ApReactionKind::Like => ("Like", Need::Like),
        ApReactionKind::Announce => ("Announce", Need::Announce),
    };
    if !input.active {
        let mut tx = writer(state, me, Need::Manage).await?;
        let rows: Vec<(String, String)> = sqlx::query_as(
            "DELETE FROM ap_reactions WHERE local_uid=$1 AND object=$2
             AND kind=$3 AND direction='out' RETURNING remote,activity",
        )
        .bind(me.uid)
        .bind(&input.post)
        .bind(kind)
        .fetch_all(&mut *tx)
        .await?;
        for (remote, original) in rows {
            withdraw(state, &mut tx, me, &remote, &original, kind, &input.post).await?;
        }
        tx.commit().await?;
        return Ok(());
    }
    let (mut tx, recipient) = target(state, me, &input.post, need).await?;
    let base = origin(state)?;
    let id = fresh_id(&base, &me.username)?;
    let now = state.clock.unix();
    let added = sqlx::query(
        "INSERT INTO ap_reactions(local_uid,remote,object,kind,direction,activity,created_at)
         VALUES($1,$2,$3,$4,'out',$5,$6)
         ON CONFLICT(local_uid,remote,object,kind,direction) DO NOTHING",
    )
    .bind(me.uid)
    .bind(&recipient.id)
    .bind(&input.post)
    .bind(kind)
    .bind(&id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    if added.rows_affected() == 1 {
        let body = activity(
            &id,
            kind,
            &actor(&base, &me.username),
            &recipient.id,
            json!(input.post),
            kind == "Announce",
        );
        delivery::enqueue(&mut tx, &me.username, &recipient, &body, now).await?;
    }
    tx.commit().await?;
    Ok(())
}

fn note(
    id: &str,
    sender: &str,
    peer: &RemoteActor,
    post: &str,
    body: &str,
    at: i64,
) -> Result<Value, ApiError> {
    let published = OffsetDateTime::from_unix_timestamp(at)
        .map_err(ApiError::internal)?
        .format(&Rfc3339)
        .map_err(ApiError::internal)?;
    let content = escape_html(body)
        .replace("\r\n", "\n")
        .replace(['\n', '\r'], "<br>");
    Ok(
        json!({"id":id,"type":"Note","attributedTo":sender,"inReplyTo":post,
        "content":format!("<p>{content}</p>"),"published":published,"to":[PUBLIC],"cc":[peer.id],
        "tag":[{"type":"Mention","href":peer.id,"name":format!("@{}@{}",peer.username,peer.host)}]}),
    )
}

pub(super) async fn reply(state: &AppState, me: &User, input: ApReply) -> Result<(), ApiError> {
    regular(me)?;
    if !input.publish {
        return Err(ApiError::invalid(
            "Confirm that the reply will be public.",
            "publish",
        ));
    }
    let body = text(&input.body, "body")?;
    let settings = content::author(&state.db, &me.username, false).await?;
    settings.check_profanity(ProfanityTarget::Messages, body)?;
    let (mut tx, recipient) = target(state, me, &input.post, Need::Reply).await?;
    let base = origin(state)?;
    let sender = actor(&base, &me.username);
    let create = fresh_id(&base, &me.username)?;
    let id = fresh_id(&base, &me.username)?;
    let at = state.clock.unix();
    let note = note(&id, &sender, &recipient, &input.post, body, at)?;
    let body = activity(&create, "Create", &sender, &recipient.id, note, true);
    sqlx::query(
        "INSERT INTO ap_replies(id,local_uid,username,remote,object,activity,created_at)
        VALUES($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(id)
    .bind(me.uid)
    .bind(&me.username)
    .bind(&recipient.id)
    .bind(input.post)
    .bind(create)
    .bind(at)
    .execute(&mut *tx)
    .await?;
    delivery::enqueue(&mut tx, &me.username, &recipient, &body, at).await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn remove_reply(state: &AppState, me: &User, id: &str) -> Result<(), ApiError> {
    let mut tx = writer(state, me, Need::Manage).await?;
    let removed: Option<(String, String)> = sqlx::query_as(
        "DELETE FROM ap_replies WHERE id=$1 AND local_uid=$2 AND username=$3
         RETURNING remote,activity",
    )
    .bind(id)
    .bind(me.uid)
    .bind(&me.username)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((remote, original)) = removed {
        withdraw(state, &mut tx, me, &remote, &original, "Create", id).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn moderate(
    state: &AppState,
    me: &User,
    input: ApModerate,
) -> Result<ApAccount, ApiError> {
    let id = &input.actor;
    manageable(state, me, id).await?;
    let mut tx = writer(state, me, Need::Manage).await?;
    let before = read::account(&mut tx, me.uid, id).await?;
    let (kind, active) = match input.kind {
        ApModerationKind::Mute => ("mute", before.muted),
        ApModerationKind::Block => ("block", before.blocked),
    };
    if input.active && !active {
        let _held = lookup::block(state, me)?;
        sqlx::query(
            "INSERT INTO ap_moderation(local_uid,remote,kind,created_at) VALUES($1,$2,$3,$4)",
        )
        .bind(me.uid)
        .bind(id)
        .bind(kind)
        .bind(state.clock.unix())
        .execute(&mut *tx)
        .await?;
        if kind == "block" {
            // This is a local safety control. Never notify the blocked actor.
            for sql in [
                "DELETE FROM ap_deliveries WHERE local_uid=$1 AND remote=$2",
                "DELETE FROM ap_follows WHERE local_uid=$1 AND remote=$2",
                "DELETE FROM ap_reactions WHERE local_uid=$1 AND remote=$2 AND direction='in'",
                "DELETE FROM ap_feed WHERE local_uid=$1 AND (actor=$2 OR post IN (SELECT id FROM ap_posts WHERE actor=$2))",
            ] {
                sqlx::query(sql)
                    .bind(me.uid)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    } else if !input.active && active {
        sqlx::query("DELETE FROM ap_moderation WHERE local_uid=$1 AND remote=$2 AND kind=$3")
            .bind(me.uid)
            .bind(id)
            .bind(kind)
            .execute(&mut *tx)
            .await?;
    }
    let after = read::account(&mut tx, me.uid, id).await?;
    tx.commit().await?;
    Ok(after)
}
