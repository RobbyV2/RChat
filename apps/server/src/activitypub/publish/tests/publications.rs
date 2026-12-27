use super::*;

async fn post(state: &AppState, text: &str, grant: bool) -> i64 {
    let mut tx = db::begin_write(&state.db).await.unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO profile_posts(author,author_uid,audience,body,created_at)
         SELECT username,uid,'public',$1,100 FROM users WHERE username='alice' RETURNING id",
    )
    .bind(text)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO profile_post_publications(post_id,activitypub) VALUES($1,$2)")
        .bind(id)
        .bind(i64::from(grant))
        .execute(&mut *tx)
        .await
        .unwrap();
    if grant {
        crate::activitypub::changed(&mut tx, "alice", id, "create", 100)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    id
}

async fn token(state: &AppState, post: i64) -> String {
    sqlx::query_scalar("SELECT activity FROM ap_publications WHERE post=$1")
        .bind(post)
        .fetch_one(&state.db)
        .await
        .unwrap()
}

fn path(id: &str) -> String {
    format!("/ap/users/alice/activities/{id}")
}

#[tokio::test]
async fn edits_replace_only_the_current_activity_and_deletions_never_replay_content() {
    let state = state().await;
    let db = &state.db;
    let id = post(&state, "Original <post>", true).await;
    let source = format!("/ap/posts/{id}");
    let first = token(&state, id).await;
    let create = shown(&state, &path(&first)).await;
    assert_eq!(create["type"], "Create");
    assert_eq!(create["actor"], ALICE);
    assert_eq!(create["id"], format!("{ALICE}/activities/{first}"));
    let note = shown(&state, &source).await;
    assert_eq!(create["object"], note);
    assert_eq!(note["content"], "<p>Original &lt;post&gt;</p>");
    assert_eq!(note["url"], format!("{BASE}/users/alice/posts/{id}/"));
    denied(&state, &format!("/ap/users/bob/activities/{first}")).await;
    denied(&state, &format!("/ap/posts/0{id}")).await;
    let mut tx = db::begin_write(db).await.unwrap();
    sqlx::query("UPDATE profile_posts SET body='edited',edited_at=200 WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    crate::activitypub::changed(&mut tx, "alice", id, "update", 200)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let edited = token(&state, id).await;
    assert_ne!(edited, first);
    denied(&state, &path(&first)).await;
    let update = shown(&state, &path(&edited)).await;
    assert_eq!(update["type"], "Update");
    assert_eq!(update["object"]["id"], note["id"]);
    assert_eq!(update["object"]["content"], "<p>edited</p>");
    assert_eq!(update["object"]["updated"], "1970-01-01T00:03:20Z");
    let mut tx = db::begin_write(db).await.unwrap();
    sqlx::query("DELETE FROM profile_posts WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    crate::activitypub::changed(&mut tx, "alice", id, "delete", 201)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let removed = token(&state, id).await;
    denied(&state, &source).await;
    denied(&state, &path(&edited)).await;
    let deletion = shown(&state, &path(&removed)).await;
    assert_eq!(deletion["type"], "Delete");
    assert_eq!(deletion["object"]["type"], "Tombstone");
    assert_eq!(deletion["object"]["id"], note["id"]);
    assert!(deletion["object"].get("content").is_none());
    assert!(!deletion.to_string().contains("edited"));
    consent(&state, false).await;
    denied(&state, &path(&removed)).await;
    db::close(db).await;
}

#[tokio::test]
async fn publication_is_neither_backfilled_nor_transferred_to_a_reused_name() {
    let state = state().await;
    let db = &state.db;
    let old = post(&state, "public before enrollment", false).await;
    let old_path = format!("/ap/posts/{old}");
    denied(&state, &old_path).await;
    // Even if the grant bit drifted, editing cannot create an export.
    let mut tx = db::begin_write(db).await.unwrap();
    sqlx::query("UPDATE profile_post_publications SET activitypub=1 WHERE post_id=$1")
        .bind(old)
        .execute(&mut *tx)
        .await
        .unwrap();
    crate::activitypub::changed(&mut tx, "alice", old, "update", 200)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    denied(&state, &old_path).await;
    let live = post(&state, "newly shared", true).await;
    let current = token(&state, live).await;
    let source = format!("/ap/posts/{live}");
    let page = format!("{OUTBOX}?page=true");
    let first = shown(&state, &page).await;
    assert_eq!(first["orderedItems"].as_array().unwrap().len(), 1);
    assert!(!first.to_string().contains("before enrollment"));
    for (block, restore) in [
        (
            "UPDATE profile_posts SET audience='private' WHERE id=$1",
            "UPDATE profile_posts SET audience='public' WHERE id=$1",
        ),
        (
            "UPDATE profile_post_publications SET activitypub=0 WHERE post_id=$1",
            "UPDATE profile_post_publications SET activitypub=1 WHERE post_id=$1",
        ),
        (
            "UPDATE ap_publications SET uid=uid+1 WHERE post=$1",
            "UPDATE ap_publications SET uid=uid-1 WHERE post=$1",
        ),
    ] {
        sqlx::query(block).bind(live).execute(db).await.unwrap();
        denied(&state, &source).await;
        denied(&state, &path(&current)).await;
        assert_eq!(shown(&state, &page).await["orderedItems"], json!([]));
        sqlx::query(restore).bind(live).execute(db).await.unwrap();
    }
    assert_eq!(shown(&state, &source).await["type"], "Note");
    sqlx::query("UPDATE users SET suspended_at=300 WHERE username='alice'")
        .execute(db)
        .await
        .unwrap();
    denied(&state, &source).await;
    denied(&state, &page).await;
    db::close(db).await;
}

#[tokio::test]
async fn outbox_paginates_on_the_publication_token_even_for_same_second_posts() {
    let state = state().await;
    let mut ids = Vec::new();
    for n in 1..=21 {
        ids.push(post(&state, &format!("entry {n}"), true).await);
    }
    let root = shown(&state, OUTBOX).await;
    assert_eq!(root["type"], "OrderedCollection");
    assert_eq!(root["first"], format!("{ALICE}/outbox?page=true"));
    let page = shown(
        &state,
        root["first"].as_str().unwrap().strip_prefix(BASE).unwrap(),
    )
    .await;
    assert_eq!(page["type"], "OrderedCollectionPage");
    assert_eq!(page["partOf"], root["id"]);
    let all = page["orderedItems"].as_array().unwrap();
    assert_eq!(all.len(), 20);
    for (entry, id) in all.iter().zip(ids.iter().rev()) {
        assert_eq!(entry["object"]["id"], object(BASE, *id));
    }
    let next = page["next"].as_str().unwrap().strip_prefix(BASE).unwrap();
    let rest = shown(&state, next).await;
    assert_eq!(rest["orderedItems"].as_array().unwrap().len(), 1);
    assert_eq!(
        rest["orderedItems"][0]["object"]["id"],
        object(BASE, ids[0])
    );
    assert!(rest.get("next").is_none());
    denied(&state, &format!("{OUTBOX}?page=true&before=bad")).await;
    db::close(&state.db).await;
}
