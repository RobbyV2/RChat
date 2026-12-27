//! Resolve remote subjects against the reporting account's own view. An
//! address typed into a form is not proof of access to a Letter or profile.
use super::*;
use crate::api::access::letters::resolve_letter;
use sqlx::Row;

fn account(subject: &str, source: Source) -> Placed {
    Placed {
        base: Base::User,
        target_kind: "user",
        target_key: format!("u:{subject}"),
        target_user: None,
        application_id: None,
        server: None,
        message_id: None,
        channel_id: None,
        channel_private: false,
        dm_id: None,
        role: None,
        snapshot: Snapshot {
            user: Some(SnapUser::named(subject, subject)),
            ..Snapshot::default()
        },
        franking: None,
        source: Some(source),
    }
}

pub(super) async fn profile(
    state: &AppState,
    user: &User,
    username: &str,
) -> Result<Option<Placed>, ApiError> {
    let subject = username.to_lowercase();
    let Some((name, host)) = crate::fed::reports::address(&subject) else {
        return Ok(None);
    };
    let seen = crate::fed::lookup::client::context(&state.db, user, host, name).await?;
    Ok(seen.then(|| account(&subject, Source::Profile(subject.clone()))))
}

pub(super) async fn badge(
    state: &AppState,
    username: String,
    binding: String,
    events: Vec<String>,
) -> Result<Placed, ApiError> {
    let source = Source::badge(state, &username, &binding, &events).await?;
    let mut placed = account(&username, source);
    placed.franking = Some(json!({"binding":binding,"p2p_events":events}).to_string());
    Ok(placed)
}

pub(super) async fn letter(
    state: &AppState,
    user: &User,
    cid: String,
    id: String,
) -> Result<Placed, ApiError> {
    resolve_letter(&state.db, &user.username, &cid)
        .await?
        .require_message(&state.db, &id)
        .await?;
    // A sealed Letter can only be reported through its disclosure endpoint.
    // The holder row, not local_author on a legacy JSON object, qualifies the sender.
    let row = sqlx::query(
        "SELECT b.from_addr,o.subject,o.body,o.ts FROM letter_box b
        JOIN letter_objects o ON o.cid=b.cid AND o.id=b.id
        WHERE b.username=$1 AND b.cid=$2 AND b.id=$3 AND b.hidden=0 AND b.mod_removed=0
        AND NOT EXISTS (SELECT 1 FROM letter_sealed s WHERE s.id=b.id)",
    )
    .bind(&user.username)
    .bind(&cid)
    .bind(&id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let author: String = row.try_get("from_addr")?;
    if author == user.username {
        return Err(invalid("target", SELF_REPORT));
    }
    let subject: String = row.try_get("subject")?;
    let body: Option<String> = row.try_get("body")?;
    let source = Source::Letter {
        subject: author.clone(),
        cid,
        id: id.clone(),
        keys: Vec::new(),
    };
    let mut placed = account(&author, source);
    if !author.contains('@') {
        placed.target_user = Some(author.clone());
        placed.source = None;
    }
    placed.base = Base::Message;
    placed.target_kind = "message";
    placed.snapshot.message = Some(snapshot::SnapMessage {
        id: 0,
        author: placed.snapshot.user.take(),
        webhook: None,
        kind: "letter".into(),
        content: format!("Letter {id}\n{subject}\n{}", body.unwrap_or_default()),
        created_at: row.try_get("ts")?,
        edited_at: None,
        thread_root_id: None,
        file: None,
        franked: None,
    });
    Ok(placed)
}
