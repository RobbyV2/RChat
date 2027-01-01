//! A profile change queues a reminder, never a copy of a user's private account.
//! The worker reads the public fields again after checking the account and host.
use super::*;
use pb::{PeopleRequest, PeopleResponse, Person};

pub(super) const METHOD: &str = "/rchat.fed.v1.ServersService/People";

pub(super) async fn profile(state: &AppState, user: &User) -> Result<Person, ApiError> {
    let visibility: Option<String> =
        sqlx::query_scalar("SELECT profile_remote FROM privacy WHERE username=$1")
            .bind(&user.username)
            .fetch_optional(&state.db)
            .await?
            .flatten();
    let avatar_sha256 = match visibility.as_deref() {
        None | Some("everyone" | "known") => {
            crate::fed::lookup::cache::picture_hash(&state.db, user.avatar_image.as_deref()).await?
        }
        _ => Vec::new(),
    };
    Ok(Person {
        username: user.username.clone(),
        display_name: user.display_name.clone(),
        avatar_sha256,
        identicon_bg: user
            .avatar_color
            .as_deref()
            .and_then(|c| u32::from_str_radix(c.strip_prefix('#')?, 16).ok()),
        updated_at: state.clock.unix(),
    })
}

pub(crate) async fn changed(conn: &mut AnyConnection, user: &str, now: i64) -> sqlx::Result<()> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT DISTINCT j.host,u.uid FROM fed_joined j JOIN users u ON u.username=j.username
         WHERE j.username=$1 AND j.state='active' AND u.uid IS NOT NULL",
    )
    .bind(user)
    .fetch_all(&mut *conn)
    .await?;
    for (host, uid) in rows {
        outbox::enqueue(
            conn,
            &host,
            user,
            "",
            METHOD,
            uid.to_be_bytes().to_vec(),
            now,
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn refresh(
    state: &AppState,
    name: &str,
    host: &str,
    expected_uid: &[u8],
) -> sqlx::Result<Option<Vec<u8>>> {
    let Some(user) = db::get_user(&state.db, name).await? else {
        return Ok(None);
    };
    if user.uid.to_be_bytes() != expected_uid
        || api::allowed(member::account(state, &user).await)
            .map_err(|_| sqlx::Error::Protocol("Remote account lookup failed".into()))?
            .is_none()
    {
        return Ok(None);
    }
    if sqlx::query(
        "SELECT 1 FROM fed_joined WHERE username=$1 AND host=$2 AND state='active' LIMIT 1",
    )
    .bind(name)
    .bind(host)
    .fetch_optional(&state.db)
    .await?
    .is_none()
    {
        return Ok(None);
    }
    let person = profile(state, &user)
        .await
        .map_err(|_| sqlx::Error::Protocol("Profile read failed".into()))?;
    Ok(Some(
        PeopleRequest {
            people: vec![person],
            presence: vec![],
        }
        .encode_to_vec(),
    ))
}

pub(super) async fn receive(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (peer, update) = match authenticate::<PeopleRequest>(&state, &headers, &body, METHOD).await
    {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Err(e) = permitted(&state.db, &peer.0, METHOD, Dir::In).await {
        return e.into_response();
    }
    match apply(&state, &peer, update).await {
        Ok(()) => proto(PeopleResponse {}),
        Err(e) => e.into_response(),
    }
}

async fn apply(state: &AppState, peer: &Peer, update: PeopleRequest) -> Result<(), ApiError> {
    // Presence belongs to the active virtual connection and expires with it.
    // A profile refresh cannot make somebody appear online.
    let mut changed = std::collections::BTreeSet::new();
    let mut tx = db::begin_write(&state.db).await?;
    let now = state.clock.unix();
    for person in update.people {
        let name = peer.qualified(&person.username)?;
        if person.display_name.chars().any(api::names::hidden_char)
            || person.updated_at < 0
            || person.updated_at > now.saturating_add(300)
        {
            return Err(not_found());
        }
        let n = sqlx::query(
            "UPDATE fed_people SET display_name=$4,avatar_sha256=$5,identicon_bg=$6,profile_at=$7,last_seen=$8
             WHERE name=$1 AND host=$2 AND username=$3 AND gone_at IS NULL AND profile_at<=$7
               AND NOT EXISTS(SELECT 1 FROM users WHERE username=$1)
               AND EXISTS(SELECT 1 FROM members m JOIN server_fed f ON m.server=f.server
                 WHERE m.username=$1 AND (f.members_in='any' OR (f.members_in='listed' AND EXISTS(
                   SELECT 1 FROM server_fed_hosts h WHERE h.server=m.server AND h.list='allow' AND h.host=$2)))
                 AND NOT EXISTS(SELECT 1 FROM server_fed_hosts h WHERE h.server=m.server AND h.list='ban' AND h.host=$2))",
        ).bind(&name).bind(peer.0.authority()).bind(&person.username)
         .bind(&person.display_name)
         .bind((!person.avatar_sha256.is_empty()).then(|| hex::encode(&person.avatar_sha256)))
         .bind(person.identicon_bg.map(i64::from)).bind(person.updated_at).bind(now)
         .execute(&mut *tx).await?.rows_affected();
        if n == 1 {
            changed.insert(name);
        }
    }
    tx.commit().await?;
    for name in changed {
        state.hub.broadcast(crate::ws::WsEvent::UserUpdated {
            user: api::user_ref(&state.db, &name).await,
            scope: access::user_scope(&state.db, &name).await,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::test_util::{done, temp_state},
        instance::Instance,
    };

    #[tokio::test]
    async fn refresh_uses_the_current_member_and_never_queues_private_fields() {
        let (state, path) = temp_state("relay_profile_queue").await;
        let db = &state.db;
        db::NewUser::plain("alice").add(db).await;
        let actor = db::get_user(db, "alice").await.unwrap().unwrap();
        let host = "remote.example";
        for server in ["club", "garden"] {
            sqlx::query("INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at) VALUES('alice',$1,$2,'active',5,5)")
                .bind(host).bind(server).execute(db).await.unwrap();
            changed(&mut db.acquire().await.unwrap(), "alice", 5)
                .await
                .unwrap();
        }
        let jobs: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT body FROM fed_server_outbox WHERE host=$1 AND method=$2")
                .bind(host)
                .bind(METHOD)
                .fetch_all(db)
                .await
                .unwrap();
        assert_eq!(jobs, vec![actor.uid.to_be_bytes().to_vec()]);
        sqlx::query("UPDATE users SET display_name='Latest',bio='private' WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        let bytes = refresh(&state, "alice", host, &jobs[0])
            .await
            .unwrap()
            .unwrap();
        let update: PeopleRequest = pb::decode_ranged(&bytes, BODY).unwrap();
        assert_eq!(update.people.len(), 1);
        assert_eq!(update.people[0].display_name, "Latest");
        assert!(!bytes.windows(7).any(|v| v == b"private"));
        assert!(refresh(&state, "alice", host, &[]).await.unwrap().is_none());
        sqlx::query("UPDATE fed_joined SET state='left' WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        assert!(
            refresh(&state, "alice", host, &jobs[0])
                .await
                .unwrap()
                .is_none()
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn signed_updates_apply_only_to_active_known_members_of_the_issuing_host() {
        use super::super::tests::{invoke, request, server, settings};
        let (origin, op) = temp_state("relay_profile_home").await;
        let (holder, hp) = temp_state("relay_profile_holder").await;
        let origin = origin.with_instance(Instance::ephemeral_at("https://member.example:8443"));
        let holder = holder.with_instance(Instance::ephemeral_at("https://holder.example"));
        server(&holder).await;
        settings(&holder, "any").await;
        let signer = crate::fed::tests::introduce(&origin, &holder).await;
        invoke(&signer, &holder, JOIN, &request("alice").encode_to_vec()).await;
        let name = "alice@member.example:8443";
        let update = |display: &str, at| {
            PeopleRequest {
                people: ["alice", "absent"]
                    .into_iter()
                    .map(|username| Person {
                        username: username.into(),
                        display_name: display.into(),
                        updated_at: at,
                        ..Default::default()
                    })
                    .collect(),
                presence: vec![],
            }
            .encode_to_vec()
        };
        let now = holder.clock.unix();
        invoke(&signer, &holder, METHOD, &update("Latest", now)).await;
        invoke(&signer, &holder, METHOD, &update("Older", now - 1)).await;
        assert_eq!(api::user_ref(&holder.db, name).await.display_name, "Latest");
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM fed_people")
            .fetch_one(&holder.db)
            .await
            .unwrap();
        assert_eq!(n, 1);
        sqlx::query("DELETE FROM members WHERE username=$1")
            .bind(name)
            .execute(&holder.db)
            .await
            .unwrap();
        invoke(&signer, &holder, METHOD, &update("Former", now + 1)).await;
        assert_eq!(api::user_ref(&holder.db, name).await.display_name, "Latest");
        done(origin, op).await;
        done(holder, hp).await;
    }
}
