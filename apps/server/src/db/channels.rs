//! Channel writes, each made with the Manage channels decision of the channel's server: a
//! member's grant or an automation's run. A change of the send restriction or slow mode places
//! the undo marker of an automation's timed change and ends any other undo of it.

use rchat_automation::undo;

use crate::api::access::grants::ManagedChannel;
use crate::automations::marks::{self, Restore};

/// An on or off column of a channel.
#[derive(Clone, Copy)]
pub(crate) enum Flag {
    Sensitive,
    TextOnly,
    MemberPosts,
    RestrictView,
    RestrictSend,
}

pub(crate) async fn set_timer(
    conn: &mut sqlx::AnyConnection,
    managed: &ManagedChannel<'_>,
    timer: crate::api::disappearing::Timer,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE channels SET disappear_seconds = $1 WHERE id = $2")
        .bind(timer.seconds())
        .bind(managed.channel().key())
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_name(
    conn: &mut sqlx::AnyConnection,
    managed: &ManagedChannel<'_>,
    name: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE channels SET name = $1 WHERE id = $2")
        .bind(name)
        .bind(managed.channel().key())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_topic(
    conn: &mut sqlx::AnyConnection,
    managed: &ManagedChannel<'_>,
    topic: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE channels SET topic = $1 WHERE id = $2")
        .bind(topic)
        .bind(managed.channel().key())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_slowmode(
    conn: &mut sqlx::AnyConnection,
    managed: &ManagedChannel<'_>,
    seconds: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE channels SET slowmode_seconds = $1 WHERE id = $2")
        .bind(seconds)
        .bind(managed.channel().key())
        .execute(&mut *conn)
        .await?;
    managed
        .mark(conn, &undo::slow_key(managed.channel().id()))
        .await
}

pub(crate) async fn set_user_limit(
    conn: &mut sqlx::AnyConnection,
    managed: &ManagedChannel<'_>,
    limit: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE channels SET user_limit = $1 WHERE id = $2")
        .bind(limit)
        .bind(managed.channel().key())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_announcement(
    conn: &mut sqlx::AnyConnection,
    managed: &ManagedChannel<'_>,
    on: bool,
    auto: bool,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE channels SET announce = $1, auto_publish = $2 WHERE id = $3")
        .bind(i64::from(on))
        .bind(i64::from(auto))
        .bind(managed.channel().key())
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_follows_max(
    conn: &mut sqlx::AnyConnection,
    managed: &ManagedChannel<'_>,
    limit: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE channels SET follows_max = $1 WHERE id = $2")
        .bind(limit)
        .bind(managed.channel().key())
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_flag(
    conn: &mut sqlx::AnyConnection,
    managed: &ManagedChannel<'_>,
    column: Flag,
    on: bool,
) -> sqlx::Result<()> {
    let sql = match column {
        Flag::Sensitive => "UPDATE channels SET sensitive = $1 WHERE id = $2",
        Flag::MemberPosts => "UPDATE channels SET member_posts = $1 WHERE id = $2",
        Flag::TextOnly => "UPDATE channels SET text_only = $1 WHERE id = $2",
        Flag::RestrictView => "UPDATE channels SET restrict_view = $1 WHERE id = $2",
        Flag::RestrictSend => "UPDATE channels SET restrict_send = $1 WHERE id = $2",
    };
    sqlx::query(sql)
        .bind(i64::from(on))
        .bind(managed.channel().key())
        .execute(&mut *conn)
        .await?;
    match column {
        Flag::RestrictSend => {
            managed
                .mark(conn, &undo::lock_key(managed.channel().id()))
                .await
        }
        Flag::Sensitive | Flag::MemberPosts | Flag::TextOnly | Flag::RestrictView => Ok(()),
    }
}

/// Puts back the channel's send restriction or slow mode as an automation's timed change found
/// it, for the undo that still owned it.
pub(crate) async fn restore(
    conn: &mut sqlx::AnyConnection,
    _: &marks::Taken,
    channel: i64,
    put: &Restore,
) -> sqlx::Result<()> {
    let (sql, value) = match put {
        Restore::Lock { to, .. } => (
            "UPDATE channels SET restrict_send = $1 WHERE id = $2",
            i64::from(*to),
        ),
        Restore::Slow { to, .. } => (
            "UPDATE channels SET slowmode_seconds = $1 WHERE id = $2",
            *to,
        ),
        Restore::Role { .. } | Restore::Ban { .. } | Restore::Ticket { .. } => return Ok(()),
    };
    sqlx::query(sql)
        .bind(value)
        .bind(channel)
        .execute(conn)
        .await?;
    Ok(())
}

/// Deletes the channel, and unsets it as its server's system channel.
pub(crate) async fn delete(
    conn: &mut sqlx::AnyConnection,
    managed: &ManagedChannel<'_>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE servers SET system_channel_id = NULL WHERE system_channel_id = $1")
        .bind(managed.channel().key())
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM channels WHERE id = $1")
        .bind(managed.channel().key())
        .execute(&mut *conn)
        .await?;
    Ok(())
}
