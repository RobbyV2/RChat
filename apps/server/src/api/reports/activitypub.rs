//! Evidence for an ActivityPub report comes from this account's visible
//! timeline. The local moderation queue keeps a copy with no forwarding
//! source, local account id or local message id.
use super::*;
use sqlx::Row;

#[cfg(test)]
mod tests;

pub(crate) async fn activitypub_report(
    state: &AppState,
    user: &User,
    remote: &str,
    post: Option<&str>,
    note: &str,
) -> Result<i64, ApiError> {
    if user.principal.grant().is_some()
        || !crate::api::names::could_be_username(&user.username)
        || remote.contains('\0')
        || post.is_some_and(|id| id.contains('\0'))
    {
        return Err(not_found());
    }
    let switches = ReportKind::Instance
        .switches(&state.db, &user.username)
        .await?;
    let dest = ReportKind::Instance.destination(&switches)?;
    let note = note.trim();
    if note.is_empty() || note.contains('\0') || note.chars().count() > 500 {
        return Err(invalid(
            "note",
            "Describe the issue in 1 to 500 characters.",
        ));
    }
    let held = lookup::unmissed(state, Some(user))?;
    let result = async {
        crate::activitypub::reportable(state, user, remote, post).await?;
        let placed = evidence(&state.db, user, remote, post).await?;
        submit_local(state, user, dest, &placed, note).await
    }
    .await;
    lookup::counted(held, result)
}

// Recheck the immutable account and object binding in the same read as the
// snapshot. For boosts the feed actor can differ from the original author.
// A cached post reached by another user never supplies report evidence.
async fn evidence(
    db: &Db,
    user: &User,
    remote: &str,
    post: Option<&str>,
) -> Result<Placed, ApiError> {
    let row = sqlx::query(
        "SELECT a.host,a.username,a.name,p.id,p.body,p.published_at,p.updated_at
         FROM users u JOIN ap_actors a ON a.id=$3
         LEFT JOIN ap_posts p ON p.id=$4 AND p.actor=a.id AND p.deleted_at IS NULL
         WHERE u.username=$1 AND u.uid=$2 AND u.suspended_at IS NULL AND u.password_hash<>'!purging'
           AND NOT EXISTS(SELECT 1 FROM ap_moderation m WHERE m.local_uid=u.uid AND m.remote=a.id AND m.kind='block')
           AND (CAST($4 AS TEXT) IS NULL OR EXISTS(
             SELECT 1 FROM ap_feed f JOIN ap_follows o ON o.local_uid=f.local_uid AND o.remote=f.actor
             WHERE f.local_uid=u.uid AND f.post=p.id AND o.direction='out' AND o.state='accepted'
               AND (f.kind='Announce' OR f.actor=a.id)
               AND NOT EXISTS(SELECT 1 FROM ap_moderation m WHERE m.local_uid=u.uid
                              AND (m.remote=a.id OR m.remote=f.actor))))"
    )
    .bind(&user.username)
    .bind(user.uid)
    .bind(remote)
    .bind(post)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    let host: String = row.try_get(0)?;
    let username: String = row.try_get(1)?;
    let handle = format!("@{username}@{host}");
    let name: String = row.try_get(2)?;
    let author = SnapUser::named(
        &handle,
        if name.trim().is_empty() {
            &handle
        } else {
            &name
        },
    );
    let mut snapshot = Snapshot::default();
    let (base, target_kind) = if let Some(id) = row.try_get::<Option<String>, _>(3)? {
        let body: String = row.try_get(4)?;
        let created_at: i64 = row.try_get(5)?;
        let updated_at: i64 = row.try_get(6)?;
        snapshot.message = Some(snapshot::SnapMessage {
            id: 0,
            author: Some(author),
            webhook: None,
            kind: "activitypub".into(),
            content: format!("ActivityPub {id}\n{body}"),
            created_at,
            edited_at: (updated_at > created_at).then_some(updated_at),
            thread_root_id: None,
            file: None,
            franked: None,
        });
        (Base::Message, "message")
    } else {
        snapshot.user = Some(author);
        (Base::User, "user")
    };
    Ok(Placed {
        base,
        target_kind,
        // Account and post reports share the same abuse cap. A leading '@'
        // keeps this separate from local and RChat federation usernames.
        target_key: format!("u:{handle}"),
        target_user: None,
        application_id: None,
        server: None,
        message_id: None,
        channel_id: None,
        channel_private: false,
        dm_id: None,
        role: None,
        snapshot,
        franking: None,
        source: None,
    })
}

async fn submit_local(
    state: &AppState,
    user: &User,
    dest: Destination<'_>,
    placed: &Placed,
    note: &str,
) -> Result<i64, ApiError> {
    let policy = Policy::cached(&state.db).await;
    let forms = &policy.report_forms;
    let form = forms
        .find(placed.target_kind)
        .filter(|f| f.enabled && f.base == placed.base)
        .ok_or_else(not_found)?;
    let (answers, answered) = kept_answers(forms, form, Vec::new(), Some(note))?;
    let (reason, label) = reason_of(form, Some(OTHER), &answers)?;
    let row = store::NewReport {
        dest,
        forward: None,
        placed,
        reporter: store::Reporter::User(&user.username),
        form: &form.id,
        form_label: &form.label,
        form_rev: forms.rev,
        reason: &reason,
        reason_label: label.as_deref(),
        note: (!answered).then_some(note),
        answers: &answers,
    };
    let class = Class::Abuse {
        target_key: &placed.target_key,
    };
    Ok(file(state, row, class, state.clock.unix())
        .await?
        .ok_or_else(over_limit)?
        .id)
}
