//! The webhooks an account keeps here for its P2P rooms: the incoming ones with the posts
//! waiting for it, and the outgoing ones with their deliveries. A webhook is changed and read
//! only with the proof that the caller owns it, or by its own token check and delivery run.

use sqlx::any::AnyRow;

use crate::api::access::P2pOwned;
use crate::db::Db;
use crate::db::accounts::CountHeld;

/// The columns of an incoming P2P webhook; `$1` is the time its waiting posts are counted at.
const HOOK_COLS: &str = "h.id, h.ik, h.room, h.hook, h.created_at, h.last_used_at, (SELECT COUNT(*) FROM p2p_hook_posts p WHERE p.hook_id = h.id AND p.expires_at > $1)";

/// The incoming webhook `id` as its owner sees it at `at`.
pub(crate) async fn hook(db: &Db, id: i64, at: i64) -> sqlx::Result<Option<AnyRow>> {
    let sql = format!("SELECT {HOOK_COLS} FROM p2p_hooks h WHERE h.id = $2");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(at)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Up to `limit` incoming webhooks of `username`, oldest first.
pub(crate) async fn hooks_of(
    db: &Db,
    username: &str,
    at: i64,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let sql =
        format!("SELECT {HOOK_COLS} FROM p2p_hooks h WHERE h.username = $2 ORDER BY h.id LIMIT $3");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(at)
        .bind(username)
        .bind(limit)
        .fetch_all(db)
        .await
}

/// The incoming webhook `username` keeps for the hook `hook` of `room`.
pub(crate) async fn known(
    conn: &mut sqlx::AnyConnection,
    username: &str,
    room: &str,
    hook: &str,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("SELECT id FROM p2p_hooks WHERE username = $1 AND room = $2 AND hook = $3")
        .bind(username)
        .bind(room)
        .bind(hook)
        .fetch_optional(&mut *conn)
        .await
}

/// Gives the incoming webhook `id` a new token and identity key, and drops its waiting posts.
pub(crate) async fn rekey(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    token_hash: &str,
    ik: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE p2p_hooks SET token_hash = $1, ik = $2 WHERE id = $3")
        .bind(token_hash)
        .bind(ik)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM p2p_hook_posts WHERE hook_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The incoming webhooks `username` keeps.
pub(crate) async fn count(
    conn: &mut sqlx::AnyConnection,
    _held: &CountHeld,
    username: &str,
) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM p2p_hooks WHERE username = $1")
        .bind(username)
        .fetch_one(&mut *conn)
        .await
}

/// A new incoming P2P webhook.
pub(crate) struct NewHook<'a> {
    pub(crate) username: &'a str,
    pub(crate) ik: &'a str,
    pub(crate) room: &'a str,
    pub(crate) hook: &'a str,
    pub(crate) token_hash: &'a str,
    pub(crate) at: i64,
}

/// Stores the incoming webhook: its id.
pub(crate) async fn add(conn: &mut sqlx::AnyConnection, new: &NewHook<'_>) -> sqlx::Result<i64> {
    sqlx::query_scalar("INSERT INTO p2p_hooks(username, ik, room, hook, token_hash, created_at) VALUES($1, $2, $3, $4, $5, $6) RETURNING id")
        .bind(new.username)
        .bind(new.ik)
        .bind(new.room)
        .bind(new.hook)
        .bind(new.token_hash)
        .bind(new.at)
        .fetch_one(&mut *conn)
        .await
}

pub(crate) async fn set_token(db: &Db, hook: &P2pOwned, token_hash: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE p2p_hooks SET token_hash = $1 WHERE id = $2")
        .bind(token_hash)
        .bind(hook.id())
        .execute(db)
        .await?;
    Ok(())
}

/// Deletes the incoming webhook and its waiting posts.
pub(crate) async fn delete(conn: &mut sqlx::AnyConnection, hook: &P2pOwned) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM p2p_hook_posts WHERE hook_id = $1")
        .bind(hook.id())
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM p2p_hooks WHERE id = $1")
        .bind(hook.id())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The id, owner and token hash of the incoming webhook `id`, for its token check.
pub(crate) async fn incoming(db: &Db, id: i64) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT id, username, token_hash FROM p2p_hooks WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Queues a post for the incoming webhook `hook` until `expires_at`: its id, or `None` when
/// `max` posts wait already. `body` is absent when its sealed record is stored instead.
pub(crate) async fn queue_post(
    conn: &mut sqlx::AnyConnection,
    hook: i64,
    body: Option<&str>,
    (at, expires_at): (i64, i64),
    max: i64,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("INSERT INTO p2p_hook_posts(hook_id, body, created_at, expires_at) SELECT $1, $2, $3, $4 WHERE (SELECT COUNT(*) FROM p2p_hook_posts WHERE hook_id = $1 AND expires_at > $3) < $5 RETURNING id")
        .bind(hook)
        .bind(body)
        .bind(at)
        .bind(expires_at)
        .bind(max)
        .fetch_optional(&mut *conn)
        .await
}

/// Stores the sealed record of the body of the post `post`.
pub(crate) async fn seal_post(
    conn: &mut sqlx::AnyConnection,
    post: i64,
    record: Vec<u8>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE p2p_hook_posts SET body_sealed = $1 WHERE id = $2")
        .bind(record)
        .bind(post)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Notes that the incoming webhook `hook` took a post at `at`: the posts waiting for it now.
pub(crate) async fn posted(
    conn: &mut sqlx::AnyConnection,
    hook: i64,
    at: i64,
) -> sqlx::Result<i64> {
    sqlx::query("UPDATE p2p_hooks SET last_used_at = $1 WHERE id = $2")
        .bind(at)
        .bind(hook)
        .execute(&mut *conn)
        .await?;
    sqlx::query_scalar("SELECT COUNT(*) FROM p2p_hook_posts WHERE hook_id = $1 AND expires_at > $2")
        .bind(hook)
        .bind(at)
        .fetch_one(&mut *conn)
        .await
}

/// Up to `limit` posts waiting for the incoming webhook at `at`, oldest first.
pub(crate) async fn posts(
    db: &Db,
    hook: &P2pOwned,
    at: i64,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query("SELECT id, body, body_sealed, created_at FROM p2p_hook_posts WHERE hook_id = $1 AND expires_at > $2 ORDER BY id LIMIT $3")
        .bind(hook.id())
        .bind(at)
        .bind(limit)
        .fetch_all(db)
        .await
}

/// Drops the post `post` of the incoming webhook, which its owner received.
pub(crate) async fn ack(db: &Db, hook: &P2pOwned, post: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM p2p_hook_posts WHERE id = $1 AND hook_id = $2")
        .bind(post)
        .bind(hook.id())
        .execute(db)
        .await?;
    Ok(())
}

/// The columns of an outgoing P2P webhook.
const COLS: &str =
    "id, ik, room, hook, url, events, enabled, disabled_at, disabled_reason, failures, created_at";

/// The outgoing webhook `id`.
pub(crate) async fn out_hook(db: &Db, id: i64) -> sqlx::Result<Option<AnyRow>> {
    let sql = format!("SELECT {COLS} FROM p2p_out_hooks WHERE id = $1");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(db)
        .await
}

/// Up to `limit` outgoing webhooks of `username`, oldest first.
pub(crate) async fn out_hooks_of(db: &Db, username: &str, limit: i64) -> sqlx::Result<Vec<AnyRow>> {
    let sql = format!("SELECT {COLS} FROM p2p_out_hooks WHERE username = $1 ORDER BY id LIMIT $2");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(username)
        .bind(limit)
        .fetch_all(db)
        .await
}

/// The outgoing webhook `username` keeps for the hook `hook` of `room`.
pub(crate) async fn out_known(
    conn: &mut sqlx::AnyConnection,
    username: &str,
    room: &str,
    hook: &str,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar(
        "SELECT id FROM p2p_out_hooks WHERE username = $1 AND room = $2 AND hook = $3",
    )
    .bind(username)
    .bind(room)
    .bind(hook)
    .fetch_optional(&mut *conn)
    .await
}

/// Where an outgoing P2P webhook delivers, what and as whom. `secret` is empty when its
/// sealed record is stored instead.
pub(crate) struct OutTarget<'a> {
    pub(crate) ik: &'a str,
    pub(crate) url: &'a str,
    pub(crate) events: &'a str,
    pub(crate) secret: &'a str,
}

/// Points the outgoing webhook `id` at a new target, turns it on and drops its deliveries.
pub(crate) async fn out_retarget(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    target: &OutTarget<'_>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE p2p_out_hooks SET ik = $1, url = $2, events = $3, secret = $4, secret_sealed = NULL, enabled = 1, disabled_at = NULL, disabled_reason = NULL, failures = 0 WHERE id = $5")
        .bind(target.ik)
        .bind(target.url)
        .bind(target.events)
        .bind(target.secret)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM p2p_out_deliveries WHERE hook_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The outgoing webhooks `username` keeps.
pub(crate) async fn out_count(
    conn: &mut sqlx::AnyConnection,
    _held: &CountHeld,
    username: &str,
) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT COUNT(*) FROM p2p_out_hooks WHERE username = $1")
        .bind(username)
        .fetch_one(&mut *conn)
        .await
}

/// Stores an outgoing webhook of `username` for the hook `hook` of `room`: its id.
pub(crate) async fn out_add(
    conn: &mut sqlx::AnyConnection,
    username: &str,
    (room, hook): (&str, &str),
    target: &OutTarget<'_>,
    at: i64,
) -> sqlx::Result<i64> {
    sqlx::query_scalar("INSERT INTO p2p_out_hooks(username, ik, room, hook, url, events, secret, created_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id")
        .bind(username)
        .bind(target.ik)
        .bind(room)
        .bind(hook)
        .bind(target.url)
        .bind(target.events)
        .bind(target.secret)
        .bind(at)
        .fetch_one(&mut *conn)
        .await
}

/// Stores the sealed record of the secret of the outgoing webhook `id`.
pub(crate) async fn out_seal_secret(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    record: Vec<u8>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE p2p_out_hooks SET secret_sealed = $1 WHERE id = $2")
        .bind(record)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn out_set_events(db: &Db, hook: &P2pOwned, events: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE p2p_out_hooks SET events = $1 WHERE id = $2")
        .bind(events)
        .bind(hook.id())
        .execute(db)
        .await?;
    Ok(())
}

pub(crate) async fn out_set_url(db: &Db, hook: &P2pOwned, url: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE p2p_out_hooks SET url = $1 WHERE id = $2")
        .bind(url)
        .bind(hook.id())
        .execute(db)
        .await?;
    Ok(())
}

/// Turns the outgoing webhook on, with its failures forgotten, or off.
pub(crate) async fn out_switch(db: &Db, hook: &P2pOwned, on: bool) -> sqlx::Result<()> {
    let sql = match on {
        true => {
            "UPDATE p2p_out_hooks SET enabled = 1, disabled_at = NULL, disabled_reason = NULL, failures = 0 WHERE id = $1"
        }
        false => {
            "UPDATE p2p_out_hooks SET enabled = 0, disabled_at = NULL, disabled_reason = NULL WHERE id = $1"
        }
    };
    sqlx::query(sql).bind(hook.id()).execute(db).await?;
    Ok(())
}

/// Stores a new secret of the outgoing webhook: `sealed` when a key seals secrets, else
/// `plain`.
pub(crate) async fn out_set_secret(
    db: &Db,
    hook: &P2pOwned,
    plain: &str,
    sealed: Option<Vec<u8>>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE p2p_out_hooks SET secret = $1, secret_sealed = $2 WHERE id = $3")
        .bind(plain)
        .bind(sealed)
        .bind(hook.id())
        .execute(db)
        .await?;
    Ok(())
}

/// Deletes the outgoing webhook and its deliveries.
pub(crate) async fn out_delete(
    conn: &mut sqlx::AnyConnection,
    hook: &P2pOwned,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM p2p_out_deliveries WHERE hook_id = $1")
        .bind(hook.id())
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM p2p_out_hooks WHERE id = $1")
        .bind(hook.id())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Queues the event `event` once per `key` for the outgoing webhook `hook`: its id, or `None`
/// when `max` deliveries wait or the key was queued before. `payload` is absent when its
/// sealed record is stored instead.
pub(crate) async fn out_queue(
    conn: &mut sqlx::AnyConnection,
    hook: i64,
    (event, key): (&str, &str),
    payload: Option<&str>,
    at: i64,
    max: i64,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("INSERT INTO p2p_out_deliveries(hook_id, event, event_key, payload, next_at, created_at) SELECT $1, $2, $3, $4, $5, $5 WHERE (SELECT COUNT(*) FROM p2p_out_deliveries WHERE hook_id = $1 AND status = 'pending') < $6 AND NOT EXISTS (SELECT 1 FROM p2p_out_deliveries WHERE hook_id = $1 AND event_key = $3) RETURNING id")
        .bind(hook)
        .bind(event)
        .bind(key)
        .bind(payload)
        .bind(at)
        .bind(max)
        .fetch_optional(&mut *conn)
        .await
}

/// Stores the sealed record of the payload of the delivery `id`.
pub(crate) async fn out_seal_payload(
    conn: &mut sqlx::AnyConnection,
    id: i64,
    record: Vec<u8>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE p2p_out_deliveries SET payload_sealed = $1 WHERE id = $2")
        .bind(record)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The pending delivery `id` with its outgoing webhook.
pub(crate) async fn out_pending(db: &Db, id: i64) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query("SELECT d.hook_id, d.event, d.payload, d.payload_sealed, d.attempts, d.created_at, h.url, h.secret, h.secret_sealed, h.enabled, h.room FROM p2p_out_deliveries d JOIN p2p_out_hooks h ON h.id = d.hook_id WHERE d.id = $1 AND d.status = 'pending'")
        .bind(id)
        .fetch_optional(db)
        .await
}
