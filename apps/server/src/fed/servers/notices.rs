//! A tag names one admission at the holder. The member instance records
//! it against the local join attempt that received the signed response.
//! Neither a username nor a wall-clock timestamp identifies that admission.
use super::*;

const TAG_BYTES: usize = 16;

fn valid(tag: &str) -> bool {
    tag.len() == TAG_BYTES * 2
        && tag
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Called under the server lock, in the transaction that admits the member.
/// A retry of the same seat keeps its original message boundary too.
pub(super) async fn admit(
    conn: &mut AnyConnection,
    server: &str,
    name: &str,
    new: bool,
) -> Result<String, ApiError> {
    if !new && let Some(tag) = holder_tag(conn, server, name).await? {
        return Ok(tag);
    }
    let tag = hex::encode(rchat_crypto::random::array::<TAG_BYTES>().map_err(ApiError::internal)?);
    sqlx::query(
        "INSERT INTO fed_holder_tags(server,name,tag,since_message)
         VALUES($1,$2,$3,(SELECT COALESCE(MAX(id),0) FROM messages))
         ON CONFLICT(server,name) DO UPDATE SET tag=excluded.tag,since_message=excluded.since_message",
    )
    .bind(server)
    .bind(name)
    .bind(&tag)
    .execute(conn)
    .await?;
    Ok(tag)
}

/// The hosted member row may already be gone at the time of a kick or
/// unban. Keep its last tag until readmission or deletion of the identity.
pub(super) async fn holder_tag(
    conn: &mut AnyConnection,
    server: &str,
    name: &str,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT tag FROM fed_holder_tags WHERE server=$1 AND name=$2")
        .bind(server)
        .bind(name)
        .fetch_optional(conn)
        .await
}

/// Queued posts may predate an immediate leave and rejoin. Check the
/// message id against the current admission before using its tag.
pub(super) async fn for_message(
    conn: &mut AnyConnection,
    server: &str,
    name: &str,
    message: i64,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT t.tag FROM fed_holder_tags t
         JOIN members m ON m.server=t.server AND m.username=t.name AND m.gate=0
         JOIN fed_people p ON p.name=t.name AND p.gone_at IS NULL
         WHERE t.server=$1 AND t.name=$2 AND t.since_message<$3
         AND NOT EXISTS(SELECT 1 FROM users WHERE username=t.name)",
    )
    .bind(server)
    .bind(name)
    .bind(message)
    .fetch_optional(conn)
    .await
}

/// Store only a confirmed join, under the same account lock as activation.
/// A delayed reply cannot overwrite a later generation or downgrade a
/// tagged seat to legacy mode. A legacy seat can upgrade on its next Join.
pub(super) async fn remember(
    conn: &mut AnyConnection,
    username: &str,
    host: &str,
    server: &str,
    generation: i64,
    tag: Option<&str>,
) -> Result<(), ApiError> {
    if tag.is_some_and(|t| !valid(t)) {
        return Err(refusal("unreachable", None));
    }
    // A retry may find the local row still active even though a kick
    // already ended that seat at the holder. Its signed Join response
    // names a new seat, so retire the old local generation as well.
    let previous: Option<String> = sqlx::query_scalar(
        "SELECT tag FROM fed_joined_tags WHERE username=$1 AND host=$2 AND server=$3
         AND generation=$4 AND tag IS NOT NULL",
    )
    .bind(username)
    .bind(host)
    .bind(server)
    .bind(generation)
    .fetch_optional(&mut *conn)
    .await?;
    let generation = if let (Some(previous), Some(tag)) = (previous, tag)
        && previous != tag
    {
        let next = i64::from_be_bytes(rchat_crypto::random::array().map_err(ApiError::internal)?);
        let renewed = sqlx::query(
            "UPDATE fed_joined SET generation=$5,joined_at=updated_at
             WHERE username=$1 AND host=$2 AND server=$3 AND generation=$4 AND state='active'",
        )
        .bind(username)
        .bind(host)
        .bind(server)
        .bind(generation)
        .bind(next)
        .execute(&mut *conn)
        .await?;
        if renewed.rows_affected() != 1 {
            return Err(not_found());
        }
        crate::fed::rooms::detach(conn, host, server, username).await?;
        sqlx::query("DELETE FROM fed_joined_channels WHERE username=$1 AND host=$2 AND server=$3")
            .bind(username)
            .bind(host)
            .bind(server)
            .execute(&mut *conn)
            .await?;
        next
    } else {
        generation
    };
    let changed = sqlx::query(
        "INSERT INTO fed_joined_tags(username,host,server,generation,tag)
         SELECT username,host,server,generation,$5 FROM fed_joined
         WHERE username=$1 AND host=$2 AND server=$3 AND generation=$4 AND state='active'
         ON CONFLICT(username,host,server) DO UPDATE SET generation=excluded.generation,tag=excluded.tag
         WHERE fed_joined_tags.generation<>excluded.generation OR fed_joined_tags.tag IS NULL
            OR fed_joined_tags.tag=excluded.tag",
    )
    .bind(username)
    .bind(host)
    .bind(server)
    .bind(generation)
    .bind(tag)
    .execute(conn)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(not_found());
    }
    Ok(())
}

/// Activity requires positive proof of a current, active admission.
pub(super) async fn matches(
    conn: &mut AnyConnection,
    user: &str,
    host: &str,
    server: &str,
    generation: i64,
    tag: &str,
) -> sqlx::Result<bool> {
    if !valid(tag) {
        return Ok(false);
    }
    Ok(sqlx::query(
        "SELECT 1 FROM fed_joined j JOIN fed_joined_tags t
         ON t.username=j.username AND t.host=j.host AND t.server=j.server AND t.generation=j.generation
         WHERE j.username=$1 AND j.host=$2 AND j.server=$3 AND j.generation=$4 AND j.state='active'
         AND t.tag=$5",
    )
    .bind(user)
    .bind(host)
    .bind(server)
    .bind(generation)
    .bind(tag)
    .fetch_optional(conn)
    .await?
    .is_some())
}

/// Serialize with reserve, remember and leave. A holder can commit a kick
/// while the signed join response is still in flight. In that window the
/// sender must retry instead of treating the notice as acknowledged.
pub(super) async fn recipient(
    conn: &mut AnyConnection,
    host: &str,
    request: &pb::NoticeRequest,
) -> Result<Option<i64>, ApiError> {
    hosted::lock_account(conn, &request.username).await?;
    let row: Option<(String, i64, Option<i64>, Option<String>)> = sqlx::query_as(
        "SELECT j.state,j.generation,t.generation,t.tag FROM fed_joined j
         LEFT JOIN fed_joined_tags t ON t.username=j.username AND t.host=j.host AND t.server=j.server
         WHERE j.username=$1 AND j.host=$2 AND j.server=$3
           AND j.state IN ('joining','active','removed','banned')",
    )
    .bind(&request.username)
    .bind(host)
    .bind(&request.server)
    .fetch_optional(conn)
    .await?;
    let Some((state, generation, bound, tag)) = row else {
        return Ok(None);
    };
    if state == "joining" {
        return Err(refusal("busy", Some(1)));
    }
    // Only genuinely untagged seats accept the legacy empty detail. Never
    // interpret malformed bytes or a stale generation as a missing tag.
    if bound.is_some_and(|g| g != generation)
        || request.detail != tag.as_deref().unwrap_or_default().as_bytes()
    {
        return Ok(None);
    }
    Ok(Some(generation))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{invoke, request, server, settings};
    use super::*;
    use crate::{
        api::test_util::{done, temp_state},
        automations::members::Left,
        fed::tests::introduce,
        instance::Instance,
    };
    use rchat_fed::call::Signer;

    const HOST: &str = "holder.example";
    const SERVER: &str = "club@home";
    const NAME: &str = "alice@member.example:8443";

    async fn join(signer: &Signer, state: &AppState) -> String {
        let wire = request("alice").encode_to_vec();
        let raw = invoke(signer, state, JOIN, &wire).await;
        let reply: JoinResponse = pb::decode_ranged(&raw, BODY).unwrap();
        assert_eq!(reply.outcome(), JoinOutcome::Joined);
        let detail: serde_json::Value = serde_json::from_slice(&reply.server).unwrap();
        let tag = detail["membership_tag"].as_str().unwrap();
        assert!(valid(tag));
        tag.into()
    }

    async fn post(db: &Db, channel: i64) -> i64 {
        sqlx::query_scalar(
            "INSERT INTO messages(channel_id,author,content,created_at,kind)
             VALUES($1,'owner','hello',5,'user') RETURNING id",
        )
        .bind(channel)
        .fetch_one(db)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn signed_rejoin_invalidates_an_inflight_kick_and_earlier_posts() {
        let (member, mp) = temp_state("notice_member").await;
        let (holder, hp) = temp_state("notice_holder").await;
        let member = member.with_instance(Instance::ephemeral_at("https://member.example:8443"));
        let holder = holder.with_instance(Instance::ephemeral_at("https://holder.example"));
        let channel = server(&holder).await;
        settings(&holder, "any").await;
        let from_member = introduce(&member, &holder).await;
        let from_holder = introduce(&holder, &member).await;
        let before = post(&holder.db, channel).await;
        let first = join(&from_member, &holder).await;
        let during = post(&holder.db, channel).await;
        assert_eq!(join(&from_member, &holder).await, first);
        db::NewUser::plain("alice").add(&member.db).await;
        let mut tx = db::begin_write(&member.db).await.unwrap();
        sqlx::query(
            "INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at,generation)
            VALUES('alice',$1,$2,'active',5,5,11)",
        )
        .bind(HOST)
        .bind(SERVER)
        .execute(&mut *tx)
        .await
        .unwrap();
        remember(&mut tx, "alice", HOST, SERVER, 11, Some(&first))
            .await
            .unwrap();
        sqlx::query("INSERT INTO fed_joined_channels(username,host,server,channel) VALUES('alice',$1,$2,$3)")
            .bind(HOST).bind(SERVER).bind(channel).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();

        let now = holder.clock.unix();
        let mut tx = db::begin_write(&holder.db).await.unwrap();
        db::lock_server(&mut tx, SERVER).await.unwrap();
        assert_eq!(
            for_message(&mut tx, SERVER, NAME, before).await.unwrap(),
            None
        );
        assert_eq!(
            for_message(&mut tx, SERVER, NAME, during)
                .await
                .unwrap()
                .as_deref(),
            Some(first.as_str())
        );
        Box::pin(hosted::end_membership(
            &mut tx,
            SERVER,
            NAME,
            Left::Kick("owner"),
            now,
        ))
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            for_message(&mut tx, SERVER, NAME, during).await.unwrap(),
            None
        );
        let (kick,expires):(Vec<u8>,i64) = sqlx::query_as(
            "SELECT body,expires_at FROM fed_server_outbox WHERE method=$1 AND server=$2 AND username='alice'"
        ).bind(NOTICE).bind(SERVER).fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(expires, now + 7 * 86400);
        let request: pb::NoticeRequest = pb::decode_ranged(&kick, BODY).unwrap();
        assert_eq!(request.kind(), pb::NoticeKind::Removed);
        assert_eq!(request.detail, first.as_bytes());

        // The original worker has already claimed the bytes. Rejoining
        // cancels the queue row, but that alone cannot prevent delivery.
        let second = join(&from_member, &holder).await;
        assert_ne!(second, first);
        let mut conn = holder.db.acquire().await.unwrap();
        assert_eq!(
            for_message(&mut conn, SERVER, NAME, during).await.unwrap(),
            None
        );
        assert!(
            sqlx::query("SELECT 1 FROM fed_server_outbox WHERE method=$1 AND server=$2")
                .bind(NOTICE)
                .bind(SERVER)
                .fetch_optional(&mut *conn)
                .await
                .unwrap()
                .is_none()
        );
        drop(conn);
        let mut tx = db::begin_write(&member.db).await.unwrap();
        remember(&mut tx, "alice", HOST, SERVER, 11, Some(&second))
            .await
            .unwrap();
        let next: i64 =
            sqlx::query_scalar("SELECT generation FROM fed_joined WHERE username='alice'")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_ne!(next, 11);
        assert!(
            remember(&mut tx, "alice", HOST, SERVER, 11, Some(&first))
                .await
                .is_err()
        );
        assert!(
            matches(&mut tx, "alice", HOST, SERVER, next, &second)
                .await
                .unwrap()
        );
        assert!(
            !matches(&mut tx, "alice", HOST, SERVER, 11, &second)
                .await
                .unwrap()
        );
        assert!(
            !matches(&mut tx, "alice", HOST, SERVER, next, &first)
                .await
                .unwrap()
        );
        assert!(
            !matches(&mut tx, "alice", "other.example", SERVER, next, &second)
                .await
                .unwrap()
        );
        assert!(
            sqlx::query("SELECT 1 FROM fed_joined_channels WHERE username='alice'")
                .fetch_optional(&mut *tx)
                .await
                .unwrap()
                .is_none()
        );
        sqlx::query("INSERT INTO fed_joined_channels(username,host,server,channel) VALUES('alice',$1,$2,$3)")
            .bind(HOST).bind(SERVER).bind(channel).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        invoke(&from_holder, &member, NOTICE, &kick).await;
        assert!(
            sqlx::query(
                "SELECT 1 FROM fed_joined j JOIN fed_joined_channels c ON j.username=c.username
            WHERE j.username='alice' AND j.state='active' AND j.generation=$1 AND c.channel=$2"
            )
            .bind(next)
            .bind(channel)
            .fetch_optional(&member.db)
            .await
            .unwrap()
            .is_some()
        );
        done(holder, hp).await;
        done(member, mp).await;
    }
}
