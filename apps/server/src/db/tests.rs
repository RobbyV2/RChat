use crate::api::SettingsExt as _;
use std::time::Duration;
use tokio::time::Instant;

use sqlx::Row;
use sqlx::any::AnyPoolOptions;

use super::migrate::*;
use super::schema::*;
use super::sweep::*;

use super::*;
use crate::api::access::perms::{
    ALL_PERMS, ChannelAccess, Perm, Restrict, Standing, channel_mask, perm_columns, perm_row,
};
use crate::api::controls::ControlSeeds;
use crate::api::test_util::{add_member, done, temp_state};
use crate::limits::Limits;

// Pre-delegation roles holding both DeleteServer and ManageAdmins gain these rights in v43.
const RESET_PROFILES: i64 = Perm::ManageProfiles as i64;
const DELEGATED_RIGHTS: i64 = Perm::ManageServer as i64
    | Perm::ManageInvites as i64
    | Perm::ManageRoles as i64
    | Perm::AssignRoles as i64;

// Roles holding Manage channels and Manage messages before Pin messages and Bypass slow mode
// existed gain both in v54.
const SPLIT_RIGHTS: i64 = Perm::PinMessages as i64 | Perm::BypassSlowmode as i64;
/// What every holder of Kick gets on upgrade: Ban.
const BAN_RIGHTS: i64 = Perm::BanMembers as i64;
/// What every holder of Manage invites gets on upgrade: Create invites.
const CREATE_RIGHTS: i64 = Perm::CreateInvites as i64;
/// What every holder of Manage server settings gets on upgrade: Manage automations.
const AUTOMATION_RIGHTS: i64 = Perm::ManageAutomations as i64;
const APP_RIGHTS: i64 = Perm::ManageApps as i64;

/// A server start with nothing set in the env, which is what these tests mean by opening a
/// database. `super::open` is the tool's way in.
async fn open(database_url: Option<&str>) -> anyhow::Result<Db> {
    open_started(database_url).await
}

/// Twice opens the database at `url` with this build, runs `check` on it and checks that it is at
/// the newest schema version.
async fn reopen_twice(url: Option<&str>, mut check: impl AsyncFnMut(Db)) {
    for _ in 0..2 {
        let db = open(url).await.expect("upgrade");
        check(db.clone()).await;
        assert_eq!(
            count(
                &db,
                "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
            )
            .await,
            SCHEMA_VERSION
        );
        close(&db).await;
    }
}

/// A fresh SQLite database put into an older shape with data by `old`, then reopened twice as
/// `reopen_twice` does. The database stays at the returned path.
async fn upgrade_twice(
    tag: &str,
    old: &[&'static str],
    check: impl AsyncFnMut(Db),
) -> std::path::PathBuf {
    let path = crate::db::temp_db_path(tag);
    let db = open(path.to_str()).await.expect("open");
    for stmt in old {
        sqlx::query(*stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    reopen_twice(path.to_str(), check).await;
    path
}

async fn general_id(db: &Db) -> i64 {
    sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
        .fetch_one(db)
        .await
        .expect("general channel")
        .try_get(0)
        .expect("channel id")
}

async fn count(db: &Db, sql: &str) -> i64 {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(db)
        .await
        .expect("count")
        .try_get(0)
        .expect("count value")
}

#[tokio::test]
async fn reader_pool_reads_committed_writes_and_refuses_writes() {
    let (state, path) = temp_state("reader_pool").await;
    let read = state.read();
    assert!(
        sqlx::query("INSERT INTO settings(key, value) VALUES('x', '1')")
            .execute(&read)
            .await
            .is_err(),
        "reader must be query_only"
    );
    let mut tx = state.db.begin().await.expect("begin");
    sqlx::query("INSERT INTO settings(key, value) VALUES('held', '1')")
        .execute(&mut *tx)
        .await
        .expect("write in open tx");
    let started = Instant::now();
    assert_eq!(
        count(&read, "SELECT COUNT(*) FROM settings WHERE key = 'held'").await,
        0
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "readers do not wait for an open write transaction"
    );
    tx.commit().await.expect("commit");
    assert_eq!(
        count(&read, "SELECT COUNT(*) FROM settings WHERE key = 'held'").await,
        1
    );
    done(state, path).await;
}

#[tokio::test]
async fn triggers_keep_dm_latest_and_recounts_keep_member_counts() {
    let (state, path) = temp_state("triggers").await;
    let db = &state.db;
    let dm: i64 = sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('a', 'b') RETURNING id")
        .fetch_one(db)
        .await
        .expect("dm")
        .try_get(0)
        .expect("id");
    let mut ids = Vec::new();
    for _ in 0..3 {
        let id: i64 = sqlx::query("INSERT INTO messages(dm_id, author, content, created_at) VALUES($1, 'a', 'x', 1) RETURNING id")
            .bind(dm)
            .fetch_one(db)
            .await
            .expect("msg")
            .try_get(0)
            .expect("id");
        ids.push(id);
    }
    let latest = || async {
        count(
            db,
            &format!("SELECT last_message_id FROM dms WHERE id = {dm}"),
        )
        .await
    };
    assert_eq!(latest().await, ids[2]);
    sqlx::query("DELETE FROM messages WHERE id = $1")
        .bind(ids[2])
        .execute(db)
        .await
        .expect("delete latest");
    assert_eq!(latest().await, ids[1]);
    sqlx::query("DELETE FROM messages WHERE id = $1")
        .bind(ids[0])
        .execute(db)
        .await
        .expect("delete older");
    assert_eq!(latest().await, ids[1]);
    sqlx::query("DELETE FROM messages WHERE dm_id = $1")
        .bind(dm)
        .execute(db)
        .await
        .expect("delete all");
    assert_eq!(latest().await, 0);
    let members =
        || async { count(db, "SELECT member_count FROM servers WHERE name = 'rchat'").await };
    assert_eq!(members().await, 0);
    for name in ["x", "y", "z"] {
        add_member(db, "rchat", name, 0, 0, now()).await;
    }
    sqlx::query("INSERT INTO members(server, username, joined_at) VALUES('rchat', 'x', 1) ON CONFLICT(server, username) DO NOTHING")
        .execute(db)
        .await
        .expect("duplicate join");
    recount_members(db, "rchat").await.expect("recount");
    assert_eq!(members().await, 3);
    sqlx::query("DELETE FROM members WHERE server = 'rchat' AND username = 'y'")
        .execute(db)
        .await
        .expect("leave");
    assert_eq!(members().await, 3, "only a recount changes the count");
    recount_members(db, "rchat").await.expect("recount");
    assert_eq!(members().await, 2);
    sqlx::query("INSERT INTO servers(name, display_name, created_at) VALUES('old', 'Old', 1)")
        .execute(db)
        .await
        .expect("server");
    add_member(db, "old", "x", 1, 0, now()).await;
    sqlx::query("UPDATE servers SET name = 'new' WHERE name = 'old'")
        .execute(db)
        .await
        .expect("rename");
    assert_eq!(
        count(db, "SELECT member_count FROM servers WHERE name = 'new'").await,
        1
    );
    recount_members(db, "gone").await.expect("recount");
    done(state, path).await;
}

const OLD_SQLITE_COUNTS: [&str; 2] = [
    "CREATE TRIGGER IF NOT EXISTS members_count_insert AFTER INSERT ON members BEGIN UPDATE servers SET member_count = member_count + 1 WHERE name = new.server; END",
    "CREATE TRIGGER IF NOT EXISTS members_count_delete AFTER DELETE ON members BEGIN UPDATE servers SET member_count = member_count - 1 WHERE name = old.server; END",
];

const OLD_POSTGRES_COUNTS: [&str; 5] = [
    "CREATE OR REPLACE FUNCTION rchat_members_count_insert() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN UPDATE servers SET member_count = member_count + 1 WHERE name = NEW.server; RETURN NULL; END $f$",
    "CREATE OR REPLACE FUNCTION rchat_members_count_delete() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN UPDATE servers SET member_count = member_count - 1 WHERE name = OLD.server; RETURN NULL; END $f$",
    "CREATE TRIGGER members_count_insert AFTER INSERT ON members FOR EACH ROW EXECUTE FUNCTION rchat_members_count_insert()",
    "CREATE TRIGGER members_count_delete AFTER DELETE ON members FOR EACH ROW EXECUTE FUNCTION rchat_members_count_delete()",
    "UPDATE settings SET value = 'before' WHERE key = 'trigger_version'",
];

async fn old_member_counts(db: &Db, is_sqlite: bool) {
    let old: &[&str] = match is_sqlite {
        true => &OLD_SQLITE_COUNTS,
        false => &OLD_POSTGRES_COUNTS,
    };
    for stmt in old.iter().chain(&[
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('old', 'Old', 'alice', 3)",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('old', 'alice', 1, 3)",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('old', 'bob', 0, 4)",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('old', 'carol', 0, 5)",
        "DELETE FROM members WHERE server = 'old' AND username = 'carol'",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('rchat', 'dan', 0, 6)",
    ]) {
        sqlx::query(*stmt).execute(db).await.expect(stmt);
    }
    let old_objects = match is_sqlite {
        true => 2,
        false => 4,
    };
    assert_eq!(count(db, &count_triggers(is_sqlite)).await, old_objects);
    assert_eq!(
        count(db, "SELECT member_count FROM servers WHERE name = 'old'").await,
        2
    );
}

fn count_triggers(is_sqlite: bool) -> String {
    match is_sqlite {
        true => "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'members_count%'".to_string(),
        false => "SELECT (SELECT COUNT(*) FROM pg_trigger WHERE tgname LIKE 'members_count%') + (SELECT COUNT(*) FROM pg_proc WHERE proname LIKE 'rchat_members_count%')".to_string(),
    }
}

async fn upgraded_member_counts(db: &Db, is_sqlite: bool, round: usize) {
    assert_eq!(count(db, &count_triggers(is_sqlite)).await, 0);
    let dm_trigger = match is_sqlite {
        true => {
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = 'messages_dm_latest_insert'"
        }
        false => "SELECT COUNT(*) FROM pg_trigger WHERE tgname = 'messages_dm_latest_insert'",
    };
    assert_eq!(count(db, dm_trigger).await, 1);
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM servers WHERE name = 'old' AND display_name = 'Old' AND creator = 'alice' AND created_at = 3").await,
        1
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM members WHERE (server = 'old' AND username = 'alice' AND is_admin = 1 AND joined_at = 3) OR (server = 'old' AND username = 'bob' AND is_admin = 0 AND joined_at = 4) OR (server = 'rchat' AND username = 'dan' AND joined_at = 6)").await,
        3
    );
    assert_eq!(
        count(db, "SELECT member_count FROM servers WHERE name = 'rchat'").await,
        1
    );
    let old = "SELECT member_count FROM servers WHERE name = 'old'";
    if round == 0 {
        assert_eq!(count(db, old).await, 2);
        sqlx::query("INSERT INTO members(server, username, joined_at) VALUES('old', 'erin', 7)")
            .execute(db)
            .await
            .expect("insert");
        assert_eq!(count(db, old).await, 2, "no trigger counts it");
        recount_members(db, "old").await.expect("recount");
    }
    assert_eq!(count(db, old).await, 3);
}

async fn wrong_member_counts_are_fixed(db: &Db) {
    for stmt in [
        "INSERT INTO servers(name, display_name, created_at) VALUES('a1', 'a1', 1), ('a2', 'a2', 1), ('b1', 'b1', 1), ('b2', 'b2', 1), ('c1', 'c1', 1)",
        "INSERT INTO members(server, username, joined_at) VALUES('a1', 'x', 1), ('a1', 'y', 1), ('a2', 'x', 1), ('b2', 'x', 1), ('b2', 'y', 1), ('b2', 'z', 1), ('c1', 'y', 1)",
        "UPDATE servers SET member_count = 2 WHERE name = 'a1'",
        "UPDATE servers SET member_count = 5 WHERE name = 'a2'",
        "UPDATE servers SET member_count = 4 WHERE name = 'b1'",
        "UPDATE servers SET member_count = 3 WHERE name = 'b2'",
        "UPDATE servers SET member_count = 0 WHERE name = 'c1'",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
    let counts = || async {
        sqlx::query("SELECT name, member_count FROM servers ORDER BY name")
            .fetch_all(db)
            .await
            .expect("counts")
            .iter()
            .map(|r| {
                (
                    r.try_get::<String, _>(0).expect("name"),
                    r.try_get::<i64, _>(1).expect("count"),
                )
            })
            .collect::<Vec<_>>()
    };
    let want = |c1: i64| {
        [
            ("a1", 2),
            ("a2", 1),
            ("b1", 0),
            ("b2", 3),
            ("c1", c1),
            ("rchat", 0),
        ]
        .map(|(n, c)| (n.to_string(), c))
        .to_vec()
    };
    assert_eq!(fix_member_counts(db, 2).await.expect("fix"), 3);
    assert_eq!(counts().await, want(1));
    assert_eq!(fix_member_counts(db, 2).await.expect("again"), 0);
    sqlx::query("UPDATE servers SET member_count = 9 WHERE name = 'c1'")
        .execute(db)
        .await
        .expect("break c1");
    assert_eq!(counts().await, want(9));
    assert_eq!(
        sweep_stale(db, &Limits::default())
            .await
            .expect("sweep")
            .member_counts,
        1
    );
    assert_eq!(counts().await, want(1));
    assert_eq!(
        sweep_stale(db, &Limits::default())
            .await
            .expect("sweep")
            .member_counts,
        0
    );
}

#[tokio::test]
async fn the_sweep_fixes_wrong_member_counts() {
    let (state, path) = temp_state("count_sweep").await;
    wrong_member_counts_are_fixed(&state.db).await;
    done(state, path).await;
    if let Some((state, pg)) = crate::api::test_util::pg_state("count_sweep").await {
        wrong_member_counts_are_fixed(&state.db).await;
        crate::api::test_util::pg_done(state, pg).await;
    }
}

#[tokio::test]
async fn member_count_triggers_are_dropped_from_an_old_database() {
    let path = crate::db::temp_db_path("count_triggers");
    let db = open(path.to_str()).await.expect("open");
    old_member_counts(&db, true).await;
    close(&db).await;
    for round in 0..2 {
        let db = open(path.to_str()).await.expect("upgrade");
        upgraded_member_counts(&db, true, round).await;
        close(&db).await;
    }
    if let Some(pg) = crate::api::test_util::pg_temp("count_triggers").await {
        let db = open(Some(pg.url.as_str())).await.expect("open postgres");
        old_member_counts(&db, false).await;
        close(&db).await;
        for round in 0..2 {
            let db = open(Some(pg.url.as_str())).await.expect("upgrade postgres");
            upgraded_member_counts(&db, false, round).await;
            close(&db).await;
        }
        drop(pg);
    }
}

#[tokio::test]
async fn new_columns_are_backfilled_on_existing_databases() {
    let path = crate::db::temp_db_path("backfill");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP TRIGGER messages_dm_latest_insert",
        "DROP TRIGGER messages_dm_latest_delete",
        "DROP INDEX idx_dms_a_latest",
        "DROP INDEX idx_dms_b_latest",
        "DROP INDEX idx_guest_grants_used",
        "ALTER TABLE dms DROP COLUMN last_message_id",
        "ALTER TABLE servers DROP COLUMN member_count",
        "ALTER TABLE guest_grants DROP COLUMN last_used_at",
        "INSERT INTO dms(user_a, user_b) VALUES('a', 'b')",
        "INSERT INTO messages(dm_id, author, content, created_at) VALUES(1, 'a', 'x', 1)",
        "INSERT INTO messages(dm_id, author, content, created_at) VALUES(1, 'b', 'y', 2)",
        "INSERT INTO members(server, username, joined_at) VALUES('rchat', 'a', 1)",
        "INSERT INTO members(server, username, joined_at) VALUES('rchat', 'b', 1)",
        "INSERT INTO guest_grants(\"grant\", server, created_at) VALUES('g', 'rchat', 77)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    let db = open(path.to_str()).await.expect("reopen");
    assert_eq!(
        count(&db, "SELECT last_message_id FROM dms WHERE id = 1").await,
        2
    );
    assert_eq!(
        count(&db, "SELECT member_count FROM servers WHERE name = 'rchat'").await,
        2
    );
    assert!(count(&db, "SELECT last_used_at FROM guest_grants").await >= now() - 60);
    add_member(&db, "rchat", "c", 0, 0, now()).await;
    assert_eq!(
        count(&db, "SELECT member_count FROM servers WHERE name = 'rchat'").await,
        3
    );
    close(&db).await;
}

#[tokio::test]
async fn existing_users_get_a_presence_seq_column() {
    let path = crate::db::temp_db_path("presence_seq");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "ALTER TABLE users DROP COLUMN presence_seq",
        "UPDATE settings SET value = '5' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, appear_offline, created_at) VALUES('alice', 'Alice', 'h', 'text', 'identicon', 1, 5)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert!(
        sqlx::query("SELECT presence_seq FROM users")
            .fetch_all(&db)
            .await
            .is_err()
    );
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM users WHERE username = 'alice' AND appear_offline = 1 AND created_at = 5 AND presence_seq = 0").await,
            1
        );
        assert_eq!(
            count(&db, &format!("SELECT COUNT(*) FROM settings WHERE key = 'schema_version' AND value = '{SCHEMA_VERSION}'")).await,
            1
        );
    })
    .await;
}

#[tokio::test]
async fn existing_channels_get_an_empty_topic_column() {
    let path = crate::db::temp_db_path("topic_col");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "ALTER TABLE channels DROP COLUMN topic",
        "DELETE FROM settings WHERE key = 'profanity_channel_topics'",
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('old', 'Old', 'alice', 3)",
        "INSERT INTO channels(server, name, kind, slowmode_seconds, created_at, restrict_send) VALUES('old', 'chat', 'text', 30, 3, 1)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'talk', 'voice', 3)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert!(
        sqlx::query("SELECT topic FROM channels")
            .fetch_all(&db)
            .await
            .is_err()
    );
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        let rows = sqlx::query("SELECT name, kind, slowmode_seconds, restrict_send, topic FROM channels WHERE server = 'old' ORDER BY id")
            .fetch_all(&db)
            .await
            .expect("rows");
        let got: Vec<(String, String, i64, i64, Option<String>)> = rows
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("name"),
                    r.try_get(1).expect("kind"),
                    r.try_get(2).expect("slowmode"),
                    r.try_get(3).expect("restrict_send"),
                    r.try_get(4).expect("topic"),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("chat".into(), "text".into(), 30, 1, None),
                ("talk".into(), "voice".into(), 0, 0, None),
            ]
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM settings WHERE key = 'profanity_channel_topics' AND value = '1'").await,
            1
        );
    })
    .await;
    let db = open(path.to_str()).await.expect("reopen");
    sqlx::query("UPDATE channels SET topic = 'hi' WHERE name = 'talk'")
        .execute(&db)
        .await
        .expect("write topic");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM channels WHERE topic = 'hi'").await,
        1
    );
    close(&db).await;
}

#[tokio::test]
async fn existing_channels_keep_their_order_after_categories() {
    let path = upgrade_twice(
        "layout_col",
        &[
        "DROP INDEX idx_channel_categories_server",
        "DROP TABLE channel_categories",
        "ALTER TABLE channels DROP COLUMN category_id",
        "ALTER TABLE channels DROP COLUMN position",
        "ALTER TABLE servers DROP COLUMN layout_version",
        "DELETE FROM settings WHERE key = 'profanity_category_names'",
        "UPDATE settings SET value = '2' WHERE key = 'schema_version'",
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('old', 'Old', 'alice', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'talk', 'voice', 3)",
        "INSERT INTO channels(server, name, kind, created_at, topic) VALUES('old', 'chat', 'text', 3, 'hi')",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'music', 'voice', 3)",
        "INSERT INTO channels(server, name, kind, created_at, restrict_view) VALUES('old', 'staff', 'text', 3, 1)",
        ],
        async |db: Db| {
        let rows = sqlx::query("SELECT name, kind, topic, restrict_view, category_id, position FROM channels WHERE server = 'old' ORDER BY position, id")
            .fetch_all(&db)
            .await
            .expect("rows");
        type Got = (String, String, Option<String>, i64, Option<i64>, i64);
        let got: Vec<Got> = rows
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("name"),
                    r.try_get(1).expect("kind"),
                    r.try_get(2).expect("topic"),
                    r.try_get(3).expect("restrict_view"),
                    r.try_get(4).expect("category"),
                    r.try_get(5).expect("position"),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("chat".into(), "text".into(), Some("hi".into()), 0, None, 0),
                ("staff".into(), "text".into(), None, 1, None, 1),
                ("talk".into(), "voice".into(), None, 0, None, 2),
                ("music".into(), "voice".into(), None, 0, None, 3),
            ]
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM servers WHERE layout_version = 0").await,
            count(&db, "SELECT COUNT(*) FROM servers").await
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM channel_categories").await,
            0
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM settings WHERE key = 'profanity_category_names' AND value = '1'").await,
            1
        );
        },
    )
    .await;
    let db = open(path.to_str()).await.expect("reopen");
    let id = count(&db, "INSERT INTO channel_categories(server, name, position, created_at) VALUES('old', 'Games', 0, 4) RETURNING id").await;
    sqlx::query("UPDATE channels SET category_id = $1 WHERE name = 'talk'")
        .bind(id)
        .execute(&db)
        .await
        .expect("move");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM channels WHERE category_id IS NOT NULL"
        )
        .await,
        1
    );
    close(&db).await;
}

#[tokio::test]
async fn existing_dms_start_open() {
    let path = upgrade_twice(
        "dm_closed",
        &[
            "ALTER TABLE dms DROP COLUMN closed_a",
            "ALTER TABLE dms DROP COLUMN closed_b",
            "UPDATE settings SET value = '7' WHERE key = 'schema_version'",
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'alice')",
            "INSERT INTO messages(dm_id, author, content, created_at) VALUES(1, 'bob', 'hi', 3)",
        ],
        async |db: Db| {
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM dms WHERE closed_a = 0 AND closed_b = 0"
                )
                .await,
                2
            );
            assert_eq!(
                count(&db, "SELECT last_message_id FROM dms WHERE id = 1").await,
                1
            );
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM messages WHERE dm_id = 1 AND content = 'hi'"
                )
                .await,
                1
            );
        },
    )
    .await;
    let db = open(path.to_str()).await.expect("reopen");
    sqlx::query("UPDATE dms SET closed_a = 1 WHERE id = 1")
        .execute(&db)
        .await
        .expect("close");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM dms WHERE closed_a = 1").await,
        1
    );
    close(&db).await;
}

#[tokio::test]
async fn existing_databases_get_the_preview_image_cache() {
    upgrade_twice(
        "preview_images",
        &[
        "DROP INDEX idx_preview_images_fetched",
        "DROP TABLE preview_images",
        "UPDATE settings SET value = '14' WHERE key = 'schema_version'",
        "INSERT INTO embeds(url, title, image_url, fetched_at) VALUES('https://a.example/', 'A', 'https://a.example/i.png', 1)",
        ],
        async |db: Db| {
        assert_eq!(count(&db, "SELECT COUNT(*) FROM preview_images").await, 0);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_preview_images_fetched'"
            )
            .await,
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM embeds WHERE image_url = 'https://a.example/i.png'"
            )
            .await,
            1
        );
        },
    )
    .await;
}

#[tokio::test]
async fn existing_databases_get_blocks() {
    let path = upgrade_twice(
        "blocks",
        &[
        "DROP INDEX idx_blocks_recent",
        "DROP INDEX idx_blocks_blocked",
        "DROP TABLE blocks",
        "UPDATE settings SET value = '8' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', '', 'text', 'identicon', 1)",
        "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
        "INSERT INTO messages(dm_id, author, content, created_at) VALUES(1, 'bob', 'hi', 3)",
        ],
        async |db: Db| {
        assert_eq!(count(&db, "SELECT COUNT(*) FROM blocks").await, 0);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_blocks_recent', 'idx_blocks_blocked')"
            )
            .await,
            2
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM messages WHERE dm_id = 1 AND content = 'hi'"
            )
            .await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM users WHERE username = 'alice'").await,
            1
        );
        },
    )
    .await;
    let db = open(path.to_str()).await.expect("reopen");
    sqlx::query("INSERT INTO blocks(blocker, blocked, created_at) VALUES('alice', 'bob', 5)")
        .execute(&db)
        .await
        .expect("block");
    assert!(
        sqlx::query("INSERT INTO blocks(blocker, blocked, created_at) VALUES('alice', 'bob', 6)")
            .execute(&db)
            .await
            .is_err(),
        "one row per pair"
    );
    close(&db).await;
}

#[tokio::test]
async fn existing_databases_get_friends() {
    let path = upgrade_twice(
        "friends",
        &[
        "DROP INDEX idx_friends_friend",
        "DROP INDEX idx_friend_requests_in",
        "DROP INDEX idx_friend_requests_out",
        "DROP INDEX idx_friend_pings_user",
        "DROP TABLE friends",
        "DROP TABLE friend_requests",
        "DROP TABLE friend_pings",
        "DROP TABLE privacy",
        "UPDATE settings SET value = '9' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', '', 'text', 'identicon', 1)",
        "INSERT INTO blocks(blocker, blocked, created_at) VALUES('alice', 'bob', 2)",
        "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
        "INSERT INTO messages(dm_id, author, content, created_at) VALUES(1, 'bob', 'hi', 3)",
        ],
        async |db: Db| {
        for table in ["friends", "friend_requests", "friend_pings", "privacy"] {
            assert_eq!(
                count(&db, &format!("SELECT COUNT(*) FROM {table}")).await,
                0,
                "{table}"
            );
        }
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_friends_friend', 'idx_friend_requests_in', 'idx_friend_requests_out', 'idx_friend_pings_user')"
            )
            .await,
            4
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM messages WHERE dm_id = 1 AND content = 'hi'"
            )
            .await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM blocks WHERE blocker = 'alice'").await,
            1
        );
        },
    )
    .await;
    let db = open(path.to_str()).await.expect("reopen");
    sqlx::query("INSERT INTO privacy(username) VALUES('alice')")
        .execute(&db)
        .await
        .expect("privacy");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM privacy WHERE dms = 'everyone' AND friend_requests = 'everyone'"
        )
        .await,
        1,
        "defaults"
    );
    for bad in [
        "UPDATE privacy SET dms = 'nobody'",
        "UPDATE privacy SET friend_requests = 'friends'",
        "INSERT INTO friend_pings(username, kind, actor, created_at) VALUES('alice', 'mention', 'bob', 1)",
    ] {
        assert!(sqlx::query(bad).execute(&db).await.is_err(), "{bad}");
    }
    sqlx::query(
        "INSERT INTO friend_requests(sender, recipient, created_at) VALUES('bob', 'alice', 5)",
    )
    .execute(&db)
    .await
    .expect("request");
    assert!(
        sqlx::query(
            "INSERT INTO friend_requests(sender, recipient, created_at) VALUES('bob', 'alice', 6)"
        )
        .execute(&db)
        .await
        .is_err(),
        "one request per pair"
    );
    close(&db).await;
}

#[tokio::test]
async fn existing_databases_get_polls() {
    let path = upgrade_twice(
        "polls",
        &[
        "DROP INDEX idx_polls_due",
        "DROP INDEX idx_poll_options_message",
        "DROP INDEX idx_poll_votes_option",
        "DROP INDEX idx_poll_votes_voter",
        "DROP TABLE poll_votes",
        "DROP TABLE poll_options",
        "DROP TABLE poll_snapshots",
        "DROP TABLE polls",
        "UPDATE settings SET value = '10' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', '', 'text', 'identicon', 1)",
        "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'old message', 3 FROM channels WHERE server = 'rchat'",
        "INSERT INTO reactions(message_id, username, emoji, created_at) SELECT id, 'alice', 'x', 4 FROM messages",
        ],
        async |db: Db| {
        for table in ["polls", "poll_options", "poll_votes", "poll_snapshots"] {
            assert_eq!(
                count(&db, &format!("SELECT COUNT(*) FROM {table}")).await,
                0,
                "{table}"
            );
        }
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_polls_due', 'idx_poll_options_message', 'idx_poll_votes_option', 'idx_poll_votes_voter')"
            )
            .await,
            4
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'old message' AND kind = 'user' AND created_at = 3").await,
            1
        );
        assert_eq!(count(&db, "SELECT COUNT(*) FROM reactions").await, 1);
        },
    )
    .await;
    let db = open(path.to_str()).await.expect("reopen");
    let id = count(&db, "SELECT id FROM messages").await;
    sqlx::query(
        "INSERT INTO polls(message_id, kind, question, created_at) VALUES($1, 'single', 'q', 5)",
    )
    .bind(id)
    .execute(&db)
    .await
    .expect("poll");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM polls WHERE anonymous = 0 AND results = 'always' AND allow_change = 1 AND allow_add = 0 AND min_choices = 1 AND max_choices = 1 AND closes_at IS NULL AND closed_at IS NULL AND version = 0").await,
        1,
        "defaults"
    );
    for bad in [
        "UPDATE polls SET kind = 'other'",
        "UPDATE polls SET results = 'never'",
        "INSERT INTO polls(message_id, kind, question, created_at) VALUES(999999, 'single', 'q', 5)",
    ] {
        assert!(sqlx::query(bad).execute(&db).await.is_err(), "{bad}");
    }
    sqlx::query("INSERT INTO poll_votes(message_id, voter, option_id, value, created_at) VALUES($1, 'alice', 1, 1, 6)")
        .bind(id)
        .execute(&db)
        .await
        .expect("vote");
    sqlx::query("DELETE FROM messages WHERE id = $1")
        .bind(id)
        .execute(&db)
        .await
        .expect("delete");
    assert_eq!(count(&db, "SELECT COUNT(*) FROM polls").await, 0, "cascade");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM poll_votes").await,
        0,
        "cascade"
    );
    for stmt in [
        "DROP INDEX idx_polls_due",
        "DROP TABLE polls",
        "CREATE TABLE polls(message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE, kind TEXT NOT NULL CHECK(kind IN ('single','multiple','ranked','rating','yes_no')), question TEXT NOT NULL, anonymous INTEGER NOT NULL DEFAULT 0, results TEXT NOT NULL DEFAULT 'always' CHECK(results IN ('always','after_vote','after_close')), allow_change INTEGER NOT NULL DEFAULT 1, allow_add INTEGER NOT NULL DEFAULT 0, min_choices INTEGER NOT NULL DEFAULT 1, max_choices INTEGER NOT NULL DEFAULT 1, scale INTEGER, closes_at INTEGER, closed_at INTEGER, closed_by TEXT, created_at INTEGER NOT NULL)",
        "INSERT INTO messages(channel_id, author, content, kind, created_at) SELECT id, 'alice', 'q', 'poll', 7 FROM channels WHERE server = 'rchat'",
        "INSERT INTO polls(message_id, kind, question, created_at) SELECT MAX(id), 'single', 'q', 7 FROM messages",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM polls WHERE version = 0").await,
            1,
            "version"
        );
    })
    .await;
}

#[tokio::test]
async fn existing_databases_get_bulk_delete_jobs() {
    let path = upgrade_twice(
        "bulk_jobs_migration",
        &[
        "DROP INDEX idx_bulk_delete_jobs_running",
        "DROP INDEX idx_bulk_delete_jobs_user",
        "DROP INDEX idx_bulk_delete_jobs_claim",
        "DROP INDEX idx_bulk_delete_jobs_finished",
        "DROP TABLE bulk_delete_jobs",
        "UPDATE settings SET value = '12' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', '', 'text', 'identicon', 1)",
        "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'old message', 3 FROM channels WHERE server = 'rchat'",
        ],
        async |db: Db| {
        assert_eq!(count(&db, "SELECT COUNT(*) FROM bulk_delete_jobs").await, 0);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_bulk_delete_jobs_%'"
            )
            .await,
            4
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM messages WHERE content = 'old message' AND created_at = 3"
            )
            .await,
            1
        );
        },
    )
    .await;
    let db = open(path.to_str()).await.expect("reopen");
    sqlx::query(
        "INSERT INTO bulk_delete_jobs(username, scope, created_at) VALUES('alice', 'c1', 5)",
    )
    .execute(&db)
    .await
    .expect("job");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM bulk_delete_jobs WHERE status = 'running' AND except_ids = '[]' AND after_id = 0 AND upto_id = 0 AND cursor_id = 0 AND estimate = 0 AND deleted = 0 AND skipped = 0 AND authors = '{}' AND staff = 0 AND author_filter IS NULL AND audit_id IS NULL AND error IS NULL AND claimed_at = 0 AND finished_at IS NULL AND channel_id IS NULL").await,
        1,
        "defaults"
    );
    for bad in [
        "INSERT INTO bulk_delete_jobs(username, scope, created_at) VALUES('alice', 'c1', 6)",
        "UPDATE bulk_delete_jobs SET status = 'paused'",
    ] {
        assert!(sqlx::query(bad).execute(&db).await.is_err(), "{bad}");
    }
    sqlx::query("UPDATE bulk_delete_jobs SET status = 'done'")
        .execute(&db)
        .await
        .expect("done");
    sqlx::query(
        "INSERT INTO bulk_delete_jobs(username, scope, created_at) VALUES('alice', 'c1', 6)",
    )
    .execute(&db)
    .await
    .expect("a new job once the old one ended");
    for stmt in [
        "DROP INDEX idx_bulk_delete_jobs_running",
        "DROP INDEX idx_bulk_delete_jobs_claim",
        "DROP INDEX idx_bulk_delete_jobs_finished",
        "DROP TABLE bulk_delete_jobs",
        "CREATE TABLE bulk_delete_jobs(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL, scope TEXT NOT NULL, created_at INTEGER NOT NULL)",
        "INSERT INTO bulk_delete_jobs(username, scope, created_at) VALUES('alice', 'c9', 7)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM bulk_delete_jobs WHERE status = 'running' AND deleted = 0 AND claimed_at = 0 AND author_filter IS NULL AND audit_id IS NULL").await,
            1,
            "healed"
        );
    })
    .await;
}

#[tokio::test]
async fn existing_users_get_an_empty_bio_column() {
    let path = crate::db::temp_db_path("bio_col");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "ALTER TABLE users DROP COLUMN bio",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('old', 'old', '', 'text', 'identicon', 1)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert!(
        sqlx::query("SELECT bio FROM users")
            .fetch_all(&db)
            .await
            .is_err()
    );
    close(&db).await;
    let db = open(path.to_str()).await.expect("reopen");
    let old = get_user(&db, "old").await.expect("load").expect("old");
    assert_eq!(old.bio, None);
    sqlx::query("UPDATE users SET bio = 'hi' WHERE username = 'old'")
        .execute(&db)
        .await
        .expect("write bio");
    let old = get_user(&db, "old").await.expect("load").expect("old");
    assert_eq!(old.bio.as_deref(), Some("hi"));
    close(&db).await;
}

#[tokio::test]
async fn existing_servers_get_empty_color_columns() {
    let path = crate::db::temp_db_path("server_colors");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "ALTER TABLE servers DROP COLUMN banner_color",
        "ALTER TABLE servers DROP COLUMN name_color",
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('old', 'Old', NULL, 1)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert!(
        sqlx::query("SELECT banner_color FROM servers")
            .fetch_all(&db)
            .await
            .is_err()
    );
    close(&db).await;
    let db = open(path.to_str()).await.expect("reopen");
    let row = sqlx::query("SELECT banner_color, name_color FROM servers WHERE name = 'old'")
        .fetch_one(&db)
        .await
        .expect("colors");
    assert_eq!(row.try_get::<Option<String>, _>(0).expect("banner"), None);
    assert_eq!(row.try_get::<Option<String>, _>(1).expect("name"), None);
    sqlx::query(
        "UPDATE servers SET banner_color = '#123456', name_color = '#abcdef' WHERE name = 'old'",
    )
    .execute(&db)
    .await
    .expect("write colors");
    close(&db).await;
}

#[tokio::test]
async fn an_interrupted_migration_backfills_on_the_next_boot() {
    let path = crate::db::temp_db_path("migrate");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP TRIGGER messages_dm_latest_insert",
        "DROP TRIGGER messages_dm_latest_delete",
        "DROP INDEX idx_dms_a_latest",
        "DROP INDEX idx_dms_b_latest",
        "ALTER TABLE dms DROP COLUMN last_message_id",
        "INSERT INTO dms(user_a, user_b) VALUES('a', 'b')",
        "INSERT INTO messages(dm_id, author, content, created_at) VALUES(1, 'a', 'x', 1)",
        "CREATE TABLE idx_dms_a_latest(x INTEGER)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    assert!(open(path.to_str()).await.is_err());
    let raw = AnyPoolOptions::new()
        .max_connections(1)
        .connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("raw");
    let cols = sqlx::query("SELECT name FROM pragma_table_info('dms')")
        .fetch_all(&raw)
        .await
        .expect("columns");
    assert!(!cols.iter().any(|r| {
        r.try_get::<String, _>(0)
            .is_ok_and(|c| c == "last_message_id")
    }));
    sqlx::query("DROP TABLE idx_dms_a_latest")
        .execute(&raw)
        .await
        .expect("unblock");
    raw.close().await;
    let db = open(path.to_str()).await.expect("reopen");
    assert_eq!(
        count(&db, "SELECT last_message_id FROM dms WHERE id = 1").await,
        1
    );
    close(&db).await;
}

#[tokio::test]
async fn sso_ids_require_a_value() {
    for (state, db) in crate::api::test_util::each_db("sso_non_null_ids").await {
        for sql in [
            "INSERT INTO sso_pending(id,kind,provider,data,expires_at) VALUES(NULL,'flow','test','{}',1)",
            "INSERT INTO scim_users(id,username,user_name_key,created_at,updated_at) VALUES(NULL,'alice','key',1,1)",
            "INSERT INTO scim_groups(id,display_name,created_at,updated_at) VALUES(NULL,'group',1,1)",
        ] {
            let error = sqlx::query(sql)
                .execute(&state.db)
                .await
                .expect_err("null primary key");
            assert!(
                error
                    .as_database_error()
                    .is_some_and(|e| matches!(e.kind(), sqlx::error::ErrorKind::NotNullViolation)),
                "{error}"
            );
        }
        db.done(state).await;
    }
}

#[tokio::test]
async fn scim_alias_upgrade_preserves_v45_directory_and_claims() {
    on_each_database("scim_alias_upgrade", |url| async move {
        let db = open(Some(&url)).await.unwrap();
        for sql in [
            "DROP TABLE scim_owned_aliases",
            "DROP INDEX idx_sso_user_groups_key",
            "ALTER TABLE sso_user_groups DROP COLUMN alias_key",
            "ALTER TABLE scim_groups DROP COLUMN alias_source",
            "INSERT INTO sso_user_groups(username,source,grp) VALUES('alice','one','staff')",
            "UPDATE settings SET value='45' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        let external: String = (0..128).map(|i| crate::sso::accounts::oidc_key(&format!("directory-{i}")).as_str().to_owned()).collect();
        sqlx::query("INSERT INTO scim_groups(id,display_name,external_id,created_at,updated_at) VALUES('group','staff',$1,1,1)").bind(&external).execute(&db).await.unwrap();
        sqlx::query("INSERT INTO scim_group_members(group_id,username) VALUES('group','alice')").execute(&db).await.unwrap();
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db,STORED_SCHEMA).await,SCHEMA_VERSION);
            assert_eq!(count(&db,"SELECT COUNT(*) FROM sso_user_groups WHERE alias_key IS NULL AND grp='staff'").await,1);
            assert_eq!(crate::sso::groups::effective_groups(&db,"alice").await.unwrap(), std::collections::BTreeSet::from(["staff".to_owned(),external.clone()]));
        })
        .await;
    }).await;
}

#[tokio::test]
async fn server_profiles_upgrade_keeps_servers_and_adds_the_mode() {
    on_each_database("server_profiles_upgrade", |url| async move {
        let db = open(Some(&url)).await.unwrap();
        let before = SCHEMA_VERSION - 1;
        for sql in [
            "DROP TABLE member_profiles".to_string(),
            "ALTER TABLE servers DROP COLUMN profiles_mode".to_string(),
            "INSERT INTO users(username,display_name,password_hash,password_kind,avatar_kind,created_at) VALUES('alice','Alice','fixture','text','identicon',12)".to_string(),
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('old', 'Old', 'alice', 7)".to_string(),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('old', 'alice', 1, 0, 8)".to_string(),
            format!("UPDATE settings SET value='{before}' WHERE key='schema_version'"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&db).await.unwrap();
        }
        close(&db).await;
        for round in 0..2 {
            let db = open(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'old' AND display_name = 'Old' AND creator = 'alice' AND created_at = 7 AND profiles_mode = 'all'").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM members WHERE server = 'old' AND username = 'alice' AND joined_at = 8").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM member_profiles").await, round);
            if round == 0 {
                sqlx::query("INSERT INTO member_profiles(server, username, name, updated_at) VALUES('old', 'alice', 'Ally', 9)").execute(&db).await.unwrap();
                assert!(sqlx::query("UPDATE servers SET profiles_mode = 'some' WHERE name = 'old'").execute(&db).await.is_err());
                assert!(sqlx::query("INSERT INTO member_profiles(server, username, avatar_kind, updated_at) VALUES('old', 'bob', 'photo', 9)").execute(&db).await.is_err());
            }
            assert_eq!(count(&db, "SELECT COUNT(*) FROM member_profiles WHERE server = 'old' AND lower(name) = 'ally' AND bio IS NULL AND avatar_kind IS NULL AND locked_until IS NULL").await, 1);
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn automation_counters_upgrade_creates_bounded_store_and_is_idempotent() {
    on_each_database("automation_counters_upgrade", |url| async move {
        let db = open(Some(&url)).await.expect("open");
        sqlx::query("DROP TABLE automation_counters")
            .execute(&db)
            .await
            .expect("drop current counters");
        sqlx::query("UPDATE settings SET value = '144' WHERE key = 'schema_version'")
            .execute(&db)
            .await
            .expect("old schema");
        close(&db).await;
        for round in 0..2 {
            let db = open(Some(&url)).await.expect("reopen");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM automation_counters").await, round);
            if round == 0 {
                sqlx::query("INSERT INTO automation_counters(server,name,target,value,window_hits,recent_jobs,updated_at) VALUES('rchat','xp','alice',2,'[]','[]',1)")
                    .execute(&db)
                    .await
                    .expect("counter row");
            }
            assert_eq!(count(&db, "SELECT value FROM automation_counters WHERE server='rchat' AND name='xp' AND target='alice'").await, 2);
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn the_reset_profiles_permission_reaches_kick_holders_once() {
    on_each_database("manage_profiles_upgrade", |url| async move {
        let db = open(Some(&url)).await.unwrap();
        let before = MANAGE_PROFILES_SINCE - 1;
        let (kick, bit) = (Perm::Kick as i64, Perm::ManageProfiles as i64);
        let every_before = ALL_PERMS & !bit;
        let mut setup = vec![
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('old', 'Old', NULL, 7)".to_string(),
            format!("UPDATE settings SET value='{before}' WHERE key='schema_version'"),
        ];
        let admins = [("every", 0), ("explicit", every_before), ("kicker", kick | 1), ("channels", 1)];
        for (name, perms) in admins {
            setup.push(format!("INSERT INTO users(username,display_name,password_hash,password_kind,avatar_kind,created_at) VALUES('{name}','{name}','fixture','text','identicon',12)"));
            setup.push(format!("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('old', '{name}', 1, {perms}, 8)"));
        }
        setup.push("INSERT INTO users(username,display_name,password_hash,password_kind,avatar_kind,created_at) VALUES('plain','plain','fixture','text','identicon',12)".to_string());
        setup.push(format!("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('old', 'plain', 0, {kick}, 8)"));
        let roles = [("mods", kick | 128), ("helpers", 2), ("all", every_before)];
        for (name, perms) in roles {
            setup.push(format!("INSERT INTO roles(server, name, color, perms) VALUES('old', '{name}', '#112233', {perms})"));
        }
        for sql in setup {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&db).await.unwrap();
        }
        close(&db).await;
        let member = |name: &str| format!("SELECT perms FROM members WHERE server = 'old' AND username = '{name}'");
        let role = |name: &str| format!("SELECT perms FROM roles WHERE server = 'old' AND name = '{name}'");
        for round in 0..2 {
            let db = open(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, &member("every")).await, 0);
            assert_eq!(count(&db, &member("explicit")).await, ALL_PERMS | CREATE_RIGHTS);
            let bypass = Perm::BypassSlowmode as i64;
            assert_eq!(count(&db, &member("kicker")).await, kick | 1 | bit | bypass | BAN_RIGHTS | APP_RIGHTS);
            assert_eq!(count(&db, &member("channels")).await, 1 | bypass | APP_RIGHTS);
            assert_eq!(count(&db, &member("plain")).await, kick);
            assert_eq!(count(&db, &role("helpers")).await, 2 | SPLIT_RIGHTS);
            assert_eq!(count(&db, &role("all")).await, ALL_PERMS | CREATE_RIGHTS);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM members WHERE server = 'old' AND joined_at = 8").await, 5);
            let mods = match round {
                0 => kick | 128 | bit | BAN_RIGHTS,
                _ => kick | 128,
            };
            assert_eq!(count(&db, &role("mods")).await, mods);
            sqlx::query("UPDATE roles SET perms = $1 WHERE server = 'old' AND name = 'mods'")
                .bind(kick | 128)
                .execute(&db)
                .await
                .unwrap();
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn data_keys_upgrade_preserves_v57_rows() {
    on_each_database("data_keys_upgrade", |url| async move {
        let db = super::open(Some(&url)).await.unwrap();
        for sql in [
            "DROP TABLE data_keys",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 1)",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('den', 'Den', 'alice', 1)",
            "UPDATE settings SET value='57' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        let pepper: String = sqlx::query_scalar("SELECT value FROM settings WHERE key='password_pepper'").fetch_one(&db).await.unwrap();
        close(&db).await;
        for round in 0..2 {
            let db = super::open(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM users WHERE username='alice'").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM servers WHERE name='den'").await, 1);
            let kept: String = sqlx::query_scalar("SELECT value FROM settings WHERE key='password_pepper'").fetch_one(&db).await.unwrap();
            assert_eq!(kept, pepper);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM data_keys").await, round);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM settings WHERE key IN ('secrets_db_kek','keys_source','keys_backed_up_at')").await, 0);
            if round == 0 {
                sqlx::query("INSERT INTO data_keys(purpose, gen, kek, wrapped, created_at) VALUES('content', 1, 'k1', 'w', 1)").execute(&db).await.unwrap();
                assert_eq!(count(&db, "SELECT COUNT(*) FROM data_keys WHERE state='active' AND retired_at IS NULL AND destroyed_at IS NULL AND id > 0").await, 1);
                for bad in [
                    "INSERT INTO data_keys(purpose, gen, kek, wrapped, created_at) VALUES('content', 1, 'k2', 'w', 1)",
                    "INSERT INTO data_keys(purpose, gen, kek, wrapped, created_at) VALUES('other', 1, 'k1', 'w', 1)",
                    "INSERT INTO data_keys(purpose, gen, kek, wrapped, state, created_at) VALUES('media', 1, 'k1', 'w', 'gone', 1)",
                ] {
                    assert!(sqlx::query(bad).execute(&db).await.is_err(), "{bad}");
                }
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn sealed_secrets_upgrade_preserves_v59_rows() {
    use crate::crypt::secrets::{SETTINGS, Sealer, open_or, sealed_name, secret_setting};
    on_each_database("sealed_secrets_upgrade", |url| async move {
        let db = super::open(Some(&url)).await.unwrap();
        for sql in [
            "ALTER TABLE outgoing_webhooks DROP COLUMN secret_sealed",
            "ALTER TABLE sso_pending DROP COLUMN data_sealed",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 1)",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('den', 'Den', 'alice', 1)",
            "INSERT INTO outgoing_webhooks(server, name, url, events, secret, created_at) VALUES('den', 'Out', 'https://example.com/', 'message.created', 'whsec_kept', 1)",
            "INSERT INTO sso_pending(id, kind, provider, data, expires_at) VALUES('kept', 'flow', 'test', '{\"a\":1}', 9999999999)",
            "UPDATE settings SET value='59' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        let mut before = Vec::new();
        for key in SETTINGS {
            let value: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = $1").bind(key).fetch_one(&db).await.unwrap();
            before.push(value);
        }
        let hook = count(&db, "SELECT id FROM outgoing_webhooks").await;
        close(&db).await;
        let mut first = None;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM users WHERE username='alice'").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM data_keys WHERE purpose='secrets'").await, 1);
            for (key, value) in SETTINGS.iter().zip(&before) {
                assert_eq!(secret_setting(&db, key).await.unwrap().as_str(), value, "{key}");
                let rows: Vec<String> = sqlx::query_scalar("SELECT key FROM settings WHERE key = $1 OR key = $2").bind(key).bind(sealed_name(key)).fetch_all(&db).await.unwrap();
                assert_eq!(rows, [sealed_name(key)], "{key} is stored sealed only");
            }
            assert_eq!(pepper(&db).await.unwrap(), before[1].as_bytes());
            let (plain, sealed): (String, Option<Vec<u8>>) = sqlx::query_as("SELECT secret, secret_sealed FROM outgoing_webhooks WHERE id = $1").bind(hook).fetch_one(&db).await.unwrap();
            assert!(plain.is_empty() && sealed.is_some(), "the hook secret is stored sealed only");
            assert_eq!(open_or(&db, "outgoing_webhooks", "secret", &hook.to_string(), sealed.clone(), plain).await.unwrap().as_str(), "whsec_kept");
            assert_eq!(first.get_or_insert(sealed.clone()), &sealed, "sealed once");
            assert_eq!(count(&db, "SELECT COUNT(*) FROM sso_pending WHERE id = 'kept' AND data = '{\"a\":1}' AND data_sealed IS NULL").await, 1);
            if round == 0 {
                let record = Sealer::of(&db).await.unwrap().seal("sso_pending", "data", "new", "{}").unwrap();
                sqlx::query("INSERT INTO sso_pending(id, kind, provider, data, data_sealed, expires_at) VALUES('new', 'flow', 'test', '', $1, 9999999999)").bind(record).execute(&db).await.unwrap();
            }
            let (data, sealed): (String, Option<Vec<u8>>) = sqlx::query_as("SELECT data, data_sealed FROM sso_pending WHERE id = 'new'").fetch_one(&db).await.unwrap();
            assert!(data.is_empty() && sealed.is_some());
            assert_eq!(open_or(&db, "sso_pending", "data", "new", sealed.clone(), data.clone()).await.unwrap().as_str(), "{}");
            assert!(open_or(&db, "sso_pending", "data", "kept", sealed, data).await.is_err());
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn room_events_upgrade_keeps_stages_and_allows_simultaneous_timed_events() {
    on_each_database("room_events_upgrade", |url| async move {
        let db = open(Some(&url)).await.unwrap();
        for sql in [
            "DROP INDEX idx_room_events_live",
            "DROP INDEX idx_room_events_timed_start",
            "DROP INDEX idx_room_events_timed_end",
            "ALTER TABLE room_events DROP COLUMN kind",
            "ALTER TABLE room_events DROP COLUMN location",
            "CREATE UNIQUE INDEX idx_room_events_live ON room_events(channel_id) WHERE status = 'live'",
            "UPDATE settings SET value='161' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        let channel: i64 = sqlx::query_scalar(
            "INSERT INTO channels(server,name,kind,created_at) VALUES('rchat','hall','voice',1) RETURNING id",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        let event: i64 = sqlx::query_scalar(
            "INSERT INTO room_events(server,channel_id,title,starts_at,status,interested,created_at,started_at,revision)
             VALUES('rchat',$1,'Opening',20,'live',1,10,21,4) RETURNING id",
        )
        .bind(channel)
        .fetch_one(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO room_event_interest(event_id,username,created_at) VALUES($1,'reader',11)")
            .bind(event).execute(&db).await.unwrap();
        sqlx::query("INSERT INTO room_event_pings(event_id,username,what,created_at) VALUES($1,'reader','live',21)")
            .bind(event).execute(&db).await.unwrap();
        close(&db).await;

        let config = crate::config::AppConfig::from_map(&[("DATABASE_URL", url.as_str())]).unwrap();
        let plan = || super::cli::execute(&config, super::cli::DbCommand::Migrate { check: true });
        let (report, code) = plan().await.unwrap();
        assert_eq!(code, 3);
        assert!(report.contains("Add column room_events.kind"));
        assert!(report.contains("Add column room_events.location"));
        assert!(report.contains("Rebuild index idx_room_events_live"));
        for round in 0..2 {
            let db = open(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM room_events e
                JOIN room_event_interest i ON i.event_id=e.id JOIN room_event_pings p ON p.event_id=e.id
                WHERE e.title='Opening' AND e.kind='stage' AND e.location IS NULL AND e.status='live'
                AND e.interested=1 AND e.started_at=21 AND e.revision=4").await, 1);
            let duplicate = sqlx::query(
                "INSERT INTO room_events(server,channel_id,title,starts_at,status,created_at)
                 VALUES('rchat',$1,'Other stage',22,'live',11)",
            )
            .bind(channel)
            .execute(&db)
            .await
            .unwrap_err();
            assert!(duplicate.as_database_error().is_some_and(|err| err.is_unique_violation()));
            if round == 0 {
                sqlx::query(
                    "INSERT INTO room_events(server,channel_id,kind,title,starts_at,ends_at,status,created_at) VALUES
                     ('rchat',$1,'voice','Coffee',21,41,'live',11), ('rchat',$1,'voice','Chat',22,42,'live',12)",
                )
                .bind(channel)
                .execute(&db)
                .await
                .unwrap();
            }
            assert_eq!(count(&db, "SELECT COUNT(*) FROM room_events WHERE status='live'").await, 3);
            if round == 1 {
                sqlx::query("DELETE FROM channels WHERE id=$1").bind(channel).execute(&db).await.unwrap();
                for table in ["room_events", "room_event_interest", "room_event_pings"] {
                    assert_eq!(count(&db, &format!("SELECT COUNT(*) FROM {table}")).await, 0);
                }
            }
            close(&db).await;
            assert_eq!(plan().await.unwrap().1, 0);
        }
    }).await;
}

#[tokio::test]
async fn scheduled_messages_upgrade_preserves_v60_rows() {
    on_each_database("scheduled_upgrade", |url| async move {
        let sqlite = !url.starts_with("postgres");
        let db = super::open(Some(&url)).await.unwrap();
        for sql in [
            "DROP TABLE scheduled_messages",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 1)",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('bob', 'Bob', 'x', 'text', 'identicon', 1)",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('den', 'Den', 'alice', 1)",
            "INSERT INTO channels(server, name, created_at) VALUES('den', 'hall', 1)",
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
            "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'kept', 2 FROM channels WHERE server = 'den'",
            "INSERT INTO messages(dm_id, author, content, created_at) SELECT id, 'bob', 'kept dm', 3 FROM dms",
            "UPDATE settings SET value='60' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        close(&db).await;
        for round in 0..2 {
            let db = super::open(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM messages WHERE content IN ('kept', 'kept dm')").await, 2);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM channels WHERE server = 'den' AND name = 'hall'").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM dms WHERE user_a = 'alice' AND user_b = 'bob'").await, 1);
            let indexes = match sqlite {
                true => "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_scheduled_user', 'idx_scheduled_next', 'idx_scheduled_finished')",
                false => "SELECT COUNT(*) FROM pg_indexes WHERE indexname IN ('idx_scheduled_user', 'idx_scheduled_next', 'idx_scheduled_finished')",
            };
            assert_eq!(count(&db, indexes).await, 3);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM scheduled_messages").await, round);
            if round == 0 {
                sqlx::query("INSERT INTO scheduled_messages(username, server, channel_id, content, due_at, next_at, created_at, updated_at) SELECT 'alice', 'den', id, 'later', 100, 100, 5, 5 FROM channels WHERE server = 'den'").execute(&db).await.unwrap();
            }
            assert_eq!(count(&db, "SELECT COUNT(*) FROM scheduled_messages WHERE status = 'waiting' AND mention_reply = 1 AND attempts = 0 AND error IS NULL AND claim IS NULL AND sent_message_id IS NULL AND finished_at IS NULL AND dm_id IS NULL AND thread_root_id IS NULL AND reply_to IS NULL AND id > 0").await, 1);
            if round == 1 {
                sqlx::query("UPDATE servers SET name = 'lair' WHERE name = 'den'").execute(&db).await.unwrap();
                assert_eq!(count(&db, "SELECT COUNT(*) FROM scheduled_messages WHERE server = 'lair'").await, 1, "the server key follows a rename");
                sqlx::query("DELETE FROM servers WHERE name = 'lair'").execute(&db).await.unwrap();
                assert_eq!(count(&db, "SELECT COUNT(*) FROM scheduled_messages WHERE server IS NULL").await, 1, "a deleted server leaves the row to fail at its time");
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn profile_pictures_upgrade_keeps_accounts_and_server_profiles() {
    on_each_database("avatar_images_upgrade", |url| async move {
        let sqlite = !url.starts_with("postgres");
        let db = super::open(Some(&url)).await.unwrap();
        for sql in [
            "DROP INDEX idx_users_avatar_image",
            "DROP INDEX idx_member_profiles_avatar_image",
            "DROP INDEX idx_servers_icon_image",
            "DROP TABLE avatar_images",
            "ALTER TABLE users DROP COLUMN avatar_image",
            "ALTER TABLE member_profiles DROP COLUMN avatar_image",
            "ALTER TABLE servers DROP COLUMN icon_image",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, avatar_color, created_at) VALUES('alice', 'Alice', 'x', 'text', 'color', '#112233', 1)",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('bob', 'Bob', 'x', 'text', 'identicon', 1)",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('den', 'Den', 'alice', 1)",
            "INSERT INTO members(server, username, joined_at) VALUES('den', 'bob', 1)",
            "INSERT INTO member_profiles(server, username, name, avatar_kind, avatar_color, updated_at) VALUES('den', 'bob', 'Robert', 'color', '#445566', 2)",
            "UPDATE settings SET value='68' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        close(&db).await;
        for round in 0..2 {
            let db = super::open(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM users WHERE username = 'alice' AND avatar_kind = 'color' AND avatar_color = '#112233'").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM member_profiles WHERE server = 'den' AND username = 'bob' AND name = 'Robert' AND avatar_kind = 'color' AND avatar_color = '#445566'").await, 1);
            let indexes = match sqlite {
                true => "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_avatar_images_owner', 'idx_users_avatar_image', 'idx_member_profiles_avatar_image', 'idx_servers_icon_image')",
                false => "SELECT COUNT(*) FROM pg_indexes WHERE indexname IN ('idx_avatar_images_owner', 'idx_users_avatar_image', 'idx_member_profiles_avatar_image', 'idx_servers_icon_image')",
            };
            assert_eq!(count(&db, indexes).await, 4);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM avatar_images").await, round);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'den' AND icon_image IS NULL").await, 1, "old servers have no picture");
            assert_eq!(count(&db, "SELECT COUNT(*) FROM avatar_images WHERE a128 IS NOT NULL OR a512 IS NOT NULL").await, 0);
            if round == 0 {
                assert_eq!(count(&db, "SELECT COUNT(*) FROM users WHERE avatar_image IS NULL").await, count(&db, "SELECT COUNT(*) FROM users").await, "old accounts have no picture");
                assert_eq!(count(&db, "SELECT COUNT(*) FROM member_profiles WHERE avatar_image IS NULL").await, 1, "old server profiles have no picture");
                sqlx::query("INSERT INTO avatar_images(id, owner, server, mime, s64, s128, s512, created_at) VALUES('aa', 'bob', 'den', 'image/png', $1, $1, $1, 5)").bind(vec![1u8, 2, 3]).execute(&db).await.unwrap();
                sqlx::query("UPDATE member_profiles SET avatar_image = 'aa' WHERE server = 'den' AND username = 'bob'").execute(&db).await.unwrap();
                sqlx::query("UPDATE users SET avatar_image = 'bb' WHERE username = 'alice'").execute(&db).await.unwrap();
            }
            assert_eq!(count(&db, "SELECT COUNT(*) FROM users WHERE username = 'alice' AND avatar_image = 'bb'").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM member_profiles WHERE avatar_image = 'aa'").await, 1);
            let bytes: Vec<u8> = sqlx::query_scalar("SELECT s128 FROM avatar_images WHERE id = 'aa'").fetch_one(&db).await.unwrap();
            assert_eq!(bytes, [1, 2, 3]);
            if round == 1 {
                sqlx::query("UPDATE servers SET name = 'lair' WHERE name = 'den'").execute(&db).await.unwrap();
                assert_eq!(count(&db, "SELECT COUNT(*) FROM avatar_images WHERE server = 'lair'").await, 1, "the server key follows a rename");
                sqlx::query("DELETE FROM servers WHERE name = 'lair'").execute(&db).await.unwrap();
                assert_eq!(count(&db, "SELECT COUNT(*) FROM avatar_images").await, 0, "a deleted server takes its pictures");
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn scheduled_messages_get_a_record_column() {
    on_each_database("scheduled_body_upgrade", |url| async move {
        let db = super::open(Some(&url)).await.unwrap();
        for sql in [
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 1)",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('den', 'Den', 'alice', 1)",
            "INSERT INTO channels(server, name, created_at) VALUES('den', 'hall', 1)",
            "ALTER TABLE scheduled_messages DROP COLUMN body",
            "INSERT INTO scheduled_messages(username, server, channel_id, content, due_at, next_at, status, error, created_at, updated_at) SELECT 'alice', 'den', id, 'later', 100, 130, 'failed', 'Slow mode kept it from sending', 5, 6 FROM channels WHERE server = 'den'",
            "UPDATE settings SET value='70' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = super::open(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM scheduled_messages WHERE username = 'alice' AND server = 'den' AND content = 'later' AND body IS NULL AND due_at = 100 AND next_at = 130 AND status = 'failed' AND error = 'Slow mode kept it from sending' AND created_at = 5 AND updated_at = 6").await,
                1,
                "{round}: the old row keeps its text and has no record"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM scheduled_messages WHERE body IS NOT NULL").await,
                round,
                "{round}"
            );
            if round == 0 {
                sqlx::query("INSERT INTO scheduled_messages(username, content, body, due_at, next_at, created_at, updated_at) VALUES('alice', '', $1, 200, 200, 7, 7)")
                    .bind(vec![0x52u8, 1, 2, 3])
                    .execute(&db)
                    .await
                    .unwrap();
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn scheduled_messages_get_file_and_poll_columns() {
    on_each_database("scheduled_extras_upgrade", |url| async move {
        let sqlite = !url.starts_with("postgres");
        let db = super::open(Some(&url)).await.unwrap();
        for sql in [
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 1)",
            "DROP INDEX idx_scheduled_media",
            "ALTER TABLE scheduled_messages DROP COLUMN media_id",
            "ALTER TABLE scheduled_messages DROP COLUMN media_spoiler",
            "ALTER TABLE scheduled_messages DROP COLUMN media_name",
            "ALTER TABLE scheduled_messages DROP COLUMN media_alt",
            "ALTER TABLE scheduled_messages DROP COLUMN poll",
            "INSERT INTO scheduled_messages(username, content, due_at, next_at, created_at, updated_at) VALUES('alice', 'later', 100, 100, 5, 5)",
            "UPDATE settings SET value='71' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = super::open(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM scheduled_messages WHERE username = 'alice' AND content = 'later' AND due_at = 100 AND body IS NULL AND media_id IS NULL AND media_spoiler = 0 AND media_name IS NULL AND media_alt IS NULL AND poll IS NULL").await,
                1,
                "{round}: the old row carries no file and no poll"
            );
            let index = match sqlite {
                true => "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_scheduled_media'",
                false => "SELECT COUNT(*) FROM pg_indexes WHERE indexname = 'idx_scheduled_media'",
            };
            assert_eq!(count(&db, index).await, 1, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM scheduled_messages WHERE media_id = 'f00d'").await,
                round,
                "{round}"
            );
            if round == 0 {
                sqlx::query("INSERT INTO scheduled_messages(username, content, media_id, media_spoiler, media_name, poll, due_at, next_at, created_at, updated_at) VALUES('alice', '', 'f00d', 1, 'cat.png', NULL, 200, 200, 7, 7)")
                    .execute(&db)
                    .await
                    .unwrap();
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn scheduled_cards_upgrade_preserves_the_earlier_drafts() {
    on_each_database("scheduled_cards_upgrade", |url| async move {
        let db = super::open(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE scheduled_messages DROP COLUMN embeds",
            "INSERT INTO scheduled_messages(username, content, due_at, next_at, created_at, updated_at) VALUES('alice', 'later', 100, 100, 5, 5)",
            "UPDATE settings SET value='86' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = super::open(Some(&url)).await.expect("reopen");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM scheduled_messages WHERE content = 'later' AND embeds IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM scheduled_messages WHERE embeds IS NOT NULL").await, round);
            if round == 0 {
                sqlx::query("INSERT INTO scheduled_messages(username, content, embeds, due_at, next_at, created_at, updated_at) VALUES('alice', '', $1, 200, 200, 6, 6)")
                    .bind(r#"[{"title":"Card"}]"#)
                    .execute(&db).await.expect("draft with card");
            }
            close(&db).await;
        }
    }).await;
}

#[test]
fn column_placeholders_fill_per_database() {
    let filled = |col: &str, sqlite: bool| match sqlite {
        true => super::migrate::column_definition(col, "INTEGER", "BLOB", "BLOB"),
        false => super::migrate::column_definition(col, "BIGINT", "BYTEA", "INTEGER[]"),
    };
    assert_eq!(filled("body {BYTES}", true), "body BLOB");
    assert_eq!(filled("body {BYTES}", false), "body BYTEA");
    assert_eq!(filled("grams {INTS}", true), "grams BLOB");
    assert_eq!(filled("grams {INTS}", false), "grams INTEGER[]");
    assert_eq!(
        filled("seal {INT} NOT NULL DEFAULT 0", true),
        "seal INTEGER NOT NULL DEFAULT 0"
    );
    assert_eq!(
        filled("seal {INT} NOT NULL DEFAULT 0", false),
        "seal BIGINT NOT NULL DEFAULT 0"
    );
}

#[tokio::test]
async fn sso_tables_migrate_onto_an_old_database() {
    let path = crate::db::temp_db_path("sso_schema_upgrade");
    let tables = [
        "sso_links",
        "sso_pending",
        "scim_group_members",
        "scim_owned_aliases",
        "scim_groups",
        "scim_users",
        "sso_user_groups",
        "sso_grants",
    ];
    let db = open(path.to_str()).await.unwrap();
    for t in tables {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {t}")))
            .execute(&db)
            .await
            .unwrap();
    }
    for stmt in [
        "DROP INDEX idx_tokens_sso",
        "DROP TRIGGER app_link_account",
        "ALTER TABLE tokens DROP COLUMN sso_sid",
        "ALTER TABLE tokens DROP COLUMN sso_provider",
        "ALTER TABLE users DROP COLUMN suspended_at",
        "UPDATE settings SET value = '43' WHERE key = 'schema_version'",
        "INSERT INTO users(username,display_name,password_hash,password_kind,avatar_kind,created_at) VALUES('alice','Alice','fixture','text','identicon',12)",
        "INSERT INTO tokens(token,username,created_at) VALUES('h:fixture','alice',17)",
    ] {
        sqlx::query(stmt).execute(&db).await.unwrap();
    }
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(count(&db,"SELECT COUNT(*) FROM users WHERE username='alice' AND display_name='Alice' AND password_hash='fixture' AND created_at=12 AND suspended_at IS NULL").await,1);
        assert_eq!(count(&db,"SELECT COUNT(*) FROM tokens WHERE username='alice' AND token='h:fixture' AND created_at=17 AND sso_provider IS NULL AND sso_sid IS NULL").await,1);
        for t in tables {
            assert_eq!(count(&db, &format!("SELECT COUNT(*) FROM {t}")).await, 0);
        }
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_tokens_sso'"
            )
            .await,
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT CAST(value AS INTEGER) FROM settings WHERE key='schema_version'"
            )
            .await,
            SCHEMA_VERSION
        );
    })
    .await;
}

#[tokio::test]
async fn sso_grant_groups_migrate_onto_an_old_database() {
    on_each_database("sso_grant_group_upgrade", |url| async move {
        let db = open(Some(&url)).await.unwrap();
        for sql in [
            "ALTER TABLE sso_grants DROP COLUMN grp",
            "UPDATE settings SET value = '44' WHERE key = 'schema_version'",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)",
            "INSERT INTO sso_grants(username, server, role_id, created_at) VALUES('alice', 'club', 0, 7)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM sso_grants WHERE username = 'alice' AND server = 'club' AND role_id = 0 AND created_at = 7 AND grp IS NULL"
                )
                .await,
                1
            );
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn guest_grant_networks_migrate_onto_an_old_database() {
    upgrade_twice(
        "grant_network_upgrade",
        &[
        "DROP INDEX idx_guest_grants_network",
        "ALTER TABLE guest_grants DROP COLUMN network",
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)",
        "INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at, password_id) VALUES('h:old', 'club', 1, 7, 3)",
        ],
        async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM guest_grants WHERE \"grant\" = 'h:old' AND server = 'club' AND created_at = 1 AND last_used_at = 7 AND password_id = 3 AND network IS NULL").await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_guest_grants_network'").await,
            1
        );
        },
    )
    .await;
}

#[tokio::test]
async fn call_log_kinds_migrate_onto_an_old_database() {
    let path = upgrade_twice(
        "call_kind_upgrade",
        &[
        "ALTER TABLE messages DROP COLUMN call_kind",
        "ALTER TABLE messages DROP COLUMN call_video",
        "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
        "INSERT INTO messages(dm_id, author, content, kind, call_answered_at, call_ended_at, call_outcome, created_at) VALUES(1, 'alice', '', 'call', 5, 9, 'completed', 4)",
        ],
        async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE kind = 'call' AND call_answered_at = 5 AND call_ended_at = 9 AND call_outcome = 'completed' AND call_kind IS NULL AND call_video IS NULL").await,
            1
        );
        sqlx::query("INSERT INTO messages(dm_id, author, content, kind, call_kind, call_video, created_at) VALUES(1, 'bob', '', 'call', 'p2p', 1, 10)")
            .execute(&db)
            .await
            .expect("new log");
        },
    )
    .await;
    let db = open(path.to_str()).await.expect("reopen");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM messages WHERE call_kind = 'p2p' AND call_video = 1"
        )
        .await,
        2
    );
    close(&db).await;
}

#[tokio::test]
async fn server_code_ids_migrate() {
    on_each_database("server_code_ids", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP INDEX idx_server_passwords_permanent",
            "DROP INDEX idx_server_passwords_identity",
            "DROP INDEX idx_server_passwords_page",
            "ALTER TABLE server_passwords DROP COLUMN kind",
            "ALTER TABLE server_passwords DROP COLUMN identity_lookup",
            "ALTER TABLE server_passwords DROP COLUMN standing",
            "ALTER TABLE servers DROP COLUMN password_scope",
            "ALTER TABLE members DROP COLUMN joined_kind",
            "UPDATE settings SET value = '158' WHERE key = 'schema_version'",
            "INSERT INTO servers(name,display_name,creator,password_hash,created_at) VALUES('vault','Vault','alice','real',8),('shut','Shut',NULL,'!none',9),('gone','Gone',NULL,'!purging',10),('open','Open',NULL,NULL,11)",
            "INSERT INTO server_passwords(server,hash,lookup,created_at) VALUES('vault','!lookup','old',2)",
            "INSERT INTO members(server,username,joined_at,joined_via) SELECT 'vault','bob',3,id FROM server_passwords WHERE lookup='old'",
            "INSERT INTO members(server,username,joined_at,joined_via) SELECT 'vault','carol',4,id FROM server_passwords WHERE lookup='old'",
            "DELETE FROM server_passwords WHERE lookup='old'",
            "INSERT INTO server_passwords(server,hash,lookup,created_at,revoked_at,code,code_lookup) VALUES('vault','!lookup','kept',2,5,'no-longer-live','code-key')",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, "SELECT COUNT(*) FROM server_passwords").await, 3);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM server_passwords WHERE kind='permanent' AND server='vault' AND lookup='legacy:' AND created_at=8 AND created_by='alice' AND revoked_at IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM members m JOIN server_passwords p ON p.id=m.joined_via AND p.server=m.server WHERE p.kind='extra' AND p.lookup='removed:' || CAST(p.id AS TEXT) AND p.uses=2 AND p.label IS NULL AND p.created_at=0 AND p.revoked_at IS NOT NULL").await, 2);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM server_passwords WHERE lookup='kept' AND code IS NULL AND standing=1 AND code_lookup='code-key'").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM audit_log WHERE action='member.join'").await, 0);
        }).await;
    }).await;
}

#[tokio::test]
async fn server_passwords_migrate_onto_an_old_database() {
    let path = crate::db::temp_db_path("pw_upgrade");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP INDEX idx_guest_grants_password",
        "DROP INDEX idx_server_passwords_server",
        "DROP TABLE server_passwords",
        "ALTER TABLE members DROP COLUMN joined_via",
        "ALTER TABLE guest_grants DROP COLUMN password_id",
        "DELETE FROM settings WHERE key IN ('password_pepper.sealed', 'relay_secret.sealed', 'p2p_secret.sealed')",
        "UPDATE settings SET value = 'old-instance' WHERE key = 'instance_id'",
        "INSERT INTO servers(name, display_name, creator, password_hash, member_count, created_at) VALUES('club', 'Club', 'alice', 'hash', 1, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'alice', 1, 0, 5)",
        "INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at) VALUES('g', 'club', 1, 1)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    let mut peppers = Vec::new();
    let mut relays = Vec::new();
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM members WHERE server = 'club' AND username = 'alice' AND joined_via IS NULL AND joined_at = 5 AND is_admin = 1").await,
            1
        );
        assert_eq!(
            count(&db, &format!("SELECT COUNT(*) FROM guest_grants WHERE \"grant\" = '{}' AND password_id IS NULL AND last_used_at = 1", secret_key("g"))).await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND password_hash = 'hash' AND member_count = 1").await,
            1
        );
        assert_eq!(count(&db, "SELECT COUNT(*) FROM server_passwords").await, 0);
        sqlx::query("INSERT INTO server_passwords(server, hash, lookup, created_at) VALUES('club', 'h', 'l', 1)")
            .execute(&db)
            .await
            .expect("new table");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM server_passwords WHERE uses = 0 AND label IS NULL AND expires_at IS NULL AND max_uses IS NULL AND revoked_at IS NULL AND used_up_at IS NULL").await,
            1
        );
        sqlx::query("DELETE FROM server_passwords")
            .execute(&db)
            .await
            .expect("clear");
        let instance: String = sqlx::query("SELECT value FROM settings WHERE key = 'instance_id'")
            .fetch_one(&db)
            .await
            .expect("instance")
            .try_get(0)
            .expect("value");
        assert_eq!(instance, "old-instance");
        let p = pepper(&db).await.expect("pepper");
        assert_eq!(p.len(), 64);
        peppers.push(p);
        let relay = crate::crypt::secrets::secret_setting(&db, "relay_secret")
            .await
            .expect("relay secret")
            .to_string();
        assert_eq!(relay.len(), 64);
        let p2p = crate::crypt::secrets::secret_setting(&db, "p2p_secret")
            .await
            .expect("p2p secret")
            .to_string();
        assert_eq!(p2p.len(), 64);
        assert_ne!(p2p, relay);
        relays.push(format!("{relay}{p2p}"));
    })
    .await;
    assert_eq!(peppers[0], peppers[1], "the pepper is inserted once");
    assert_eq!(
        relays[0], relays[1],
        "the relay and P2P secrets are inserted once"
    );
}

#[tokio::test]
async fn config_shares_table_is_added_to_an_old_database() {
    let path = crate::db::temp_db_path("share_upgrade");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP INDEX idx_config_shares_owner",
        "DROP INDEX idx_config_shares_expires",
        "DROP TABLE config_shares",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, appear_offline, created_at) VALUES('alice', 'Alice', 'h', 'text', 'identicon', 1, 5)",
        "INSERT INTO tokens(token, username, created_at) VALUES('tok', 'alice', 5)",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'alice', 'old', 7)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'config_shares'"
        )
        .await,
        0
    );
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM users WHERE username = 'alice' AND appear_offline = 1 AND created_at = 5").await,
            1
        );
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM tokens WHERE token = '{}' AND username = 'alice'",
                    secret_key("tok")
                )
            )
            .await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'old' AND created_at = 7").await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_config_shares_%'").await,
            2
        );
        sqlx::query("INSERT INTO config_shares(id, owner, blob, created_at, expires_at) VALUES('abcdefghijkl', 'alice', 'rc1.x', 1, 2)")
            .execute(&db)
            .await
            .expect("new table");
        assert!(
            sqlx::query("INSERT INTO config_shares(id, owner, blob, created_at, expires_at) VALUES('abcdefghijkl', 'bob', 'rc1.y', 1, 2)")
                .execute(&db)
                .await
                .is_err(),
            "id is the primary key"
        );
        sqlx::query("DELETE FROM config_shares")
            .execute(&db)
            .await
            .expect("clear");
    })
    .await;
}

#[tokio::test]
async fn group_mentions_are_added_to_an_old_database() {
    upgrade_twice(
        "group_upgrade",
        &[
        "DROP INDEX idx_group_pings_channel",
        "DROP INDEX idx_group_pings_message",
        "DROP INDEX idx_group_pings_created",
        "DROP INDEX idx_group_pings_role",
        "DROP INDEX idx_group_pings_server_time",
        "DROP INDEX idx_here_pings_ping",
        "DROP TABLE here_pings",
        "DROP TABLE group_pings",
        "ALTER TABLE roles DROP COLUMN mentionable",
        "ALTER TABLE messages DROP COLUMN group_mentions",
        "UPDATE settings SET value = '3' WHERE key = 'schema_version'",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'all', 1, 31, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'kick', 1, 4, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'plain', 0, 31, 1)",
        "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'old', '#ffffff', 31)",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'all', 'old @everyone', 7)",
        ],
        async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'all' AND content = 'old @everyone' AND created_at = 7 AND group_mentions IS NULL").await,
            1
        );
        assert_eq!(
            count(
                &db,
                &format!("SELECT COUNT(*) FROM roles WHERE name = 'old' AND perms = {} AND mentionable = 0", 543 | DELEGATED_RIGHTS | RESET_PROFILES | SPLIT_RIGHTS | APP_RIGHTS | BAN_RIGHTS | CREATE_RIGHTS | AUTOMATION_RIGHTS)
            )
            .await,
            1
        );
        assert_eq!(
            count(&db, "SELECT perms FROM members WHERE username = 'all'").await,
            ALL_PERMS | CREATE_RIGHTS
        );
        assert_eq!(
            count(&db, "SELECT perms FROM members WHERE username = 'kick'").await,
            516 | RESET_PROFILES | BAN_RIGHTS
        );
        assert_eq!(
            count(&db, "SELECT perms FROM members WHERE username = 'plain'").await,
            31
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND (name LIKE 'idx_group_pings_%' OR name = 'idx_here_pings_ping')").await,
            8
        );
        sqlx::query("INSERT INTO group_pings(message_id, channel_id, server, kind, actor, created_at) SELECT id, channel_id, 'rchat', 'everyone', 'all', 7 FROM messages WHERE author = 'all'")
            .execute(&db)
            .await
            .expect("new table");
        assert!(
            sqlx::query("INSERT INTO group_pings(message_id, channel_id, server, kind, actor, created_at) SELECT id, channel_id, 'rchat', 'nobody', 'all', 7 FROM messages WHERE author = 'all'")
                .execute(&db)
                .await
                .is_err(),
            "kind is checked"
        );
        sqlx::query("INSERT INTO here_pings(ping_id, username) SELECT id, 'kick' FROM group_pings")
            .execute(&db)
            .await
            .expect("here");
        sqlx::query("DELETE FROM group_pings")
            .execute(&db)
            .await
            .expect("clear");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM here_pings").await, 0);
        },
    )
    .await;
}

#[tokio::test]
async fn group_pings_read_replaces_the_inbox_markers() {
    let path = crate::db::temp_db_path("group_read");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP INDEX idx_group_pings_read_message",
        "DROP INDEX idx_group_pings_read_created",
        "DROP INDEX idx_group_pings_server_time",
        "DROP TABLE group_pings_read",
        "UPDATE settings SET value = '11' WHERE key = 'schema_version'",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'boss', '@everyone', 7)",
        "INSERT INTO group_pings(message_id, channel_id, server, kind, actor, created_at) SELECT id, channel_id, 'rchat', 'everyone', 'boss', 7 FROM messages",
        "INSERT INTO pings(username, kind, scope, server, message_id, actor, created_at, seen) SELECT 'alice', 'mention', 'c' || channel_id, 'rchat', id, 'boss', 7, 3 FROM messages",
        "INSERT INTO pings(username, kind, scope, server, message_id, actor, created_at, seen) SELECT 'alice', 'reaction', 'c' || channel_id, 'rchat', id, 'bob', 7, 1 FROM messages",
        "INSERT INTO pings(username, kind, scope, server, message_id, actor, created_at, seen) SELECT 'alice', 'mention', 'c' || channel_id, 'rchat', id, 'bob', 7, 0 FROM messages",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    for round in 0..2 {
        let db = open(path.to_str()).await.expect("upgrade");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM pings WHERE seen = 3").await,
            0,
            "markers are gone"
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM pings WHERE seen IN (0, 1)").await,
            2,
            "real pings stay"
        );
        assert_eq!(count(&db, "SELECT COUNT(*) FROM group_pings").await, 1);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_group_pings_read_message', 'idx_group_pings_read_created', 'idx_group_pings_server_time')").await,
            3
        );
        assert_eq!(
            count(
                &db,
                "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
            )
            .await,
            SCHEMA_VERSION
        );
        if round == 0 {
            sqlx::query("INSERT INTO group_pings_read(username, message_id, created_at) SELECT 'alice', id, 7 FROM messages")
                .execute(&db)
                .await
                .expect("new table");
        } else {
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM group_pings_read").await,
                1,
                "kept on a second start"
            );
            sqlx::query("DELETE FROM messages")
                .execute(&db)
                .await
                .expect("delete");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM group_pings_read").await,
                0,
                "cascades with the message"
            );
        }
        close(&db).await;
    }
}

#[tokio::test]
async fn audit_log_is_added_to_an_old_database() {
    upgrade_twice(
        "audit_upgrade",
        &[
        "DROP INDEX idx_audit_log_server",
        "DROP INDEX idx_audit_log_action",
        "DROP INDEX idx_audit_log_actor",
        "DROP INDEX idx_audit_log_created",
        "DROP TABLE audit_channels",
        "DROP TABLE audit_log",
        "UPDATE settings SET value = '4' WHERE key = 'schema_version'",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'all', 1, 63, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'zero', 1, 0, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'kick', 1, 4, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'plain', 0, 63, 1)",
        "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'old', '#ffffff', 63)",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'all', 'old', 7)",
        ],
        async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'all' AND content = 'old' AND created_at = 7").await,
            1
        );
        for (name, perms) in [
            ("all", ALL_PERMS | CREATE_RIGHTS),
            ("zero", 0),
            ("kick", 516 | RESET_PROFILES | BAN_RIGHTS),
            ("plain", 63),
        ] {
            assert_eq!(
                count(
                    &db,
                    &format!("SELECT perms FROM members WHERE username = '{name}'")
                )
                .await,
                perms,
                "{name}"
            );
        }
        assert_eq!(
            count(&db, "SELECT perms FROM roles WHERE name = 'old'").await,
            575 | DELEGATED_RIGHTS
                | RESET_PROFILES
                | SPLIT_RIGHTS
                | APP_RIGHTS
                | BAN_RIGHTS
                | CREATE_RIGHTS
                | AUTOMATION_RIGHTS
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_audit_log_%'").await,
            5
        );
        sqlx::query(
            "INSERT INTO audit_log(server, action, created_at) VALUES('rchat', 'member.kick', 1)",
        )
        .execute(&db)
        .await
        .expect("new table");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM audit_log WHERE actor IS NULL AND staff = 0 AND target_staff = 0 AND details = '{}' AND target_kind IS NULL").await,
            1
        );
        sqlx::query("INSERT INTO audit_channels(entry_id, channel_id) SELECT id, 5 FROM audit_log WHERE action = 'member.kick'")
            .execute(&db)
            .await
            .expect("channel refs");
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM audit_channels WHERE channel_id = 5 AND private = 0"
            )
            .await,
            1
        );
        assert!(
            sqlx::query("INSERT INTO audit_log(server, action, created_at) VALUES('nowhere', 'member.kick', 1)")
                .execute(&db)
                .await
                .is_err(),
            "server is a foreign key"
        );
        sqlx::query("DELETE FROM audit_log")
            .execute(&db)
            .await
            .expect("clear");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM audit_channels").await,
            0,
            "channel refs go with their entry"
        );
        },
    )
    .await;
}

#[tokio::test]
async fn timeouts_are_added_to_an_old_database() {
    upgrade_twice(
        "timeout_upgrade",
        &[
        "DROP INDEX idx_member_timeouts_until",
        "DROP TABLE member_timeouts",
        "UPDATE settings SET value = '6' WHERE key = 'schema_version'",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'all', 1, 127, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'zero', 1, 0, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'kick', 1, 4, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'plain', 0, 127, 1)",
        "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'old', '#ffffff', 127)",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'all', 'old', 7)",
        ],
        async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'all' AND content = 'old' AND created_at = 7").await,
            1
        );
        for (name, perms) in [
            ("all", ALL_PERMS | CREATE_RIGHTS),
            ("zero", 0),
            ("kick", 516 | RESET_PROFILES | BAN_RIGHTS),
            ("plain", 127),
        ] {
            assert_eq!(
                count(
                    &db,
                    &format!("SELECT perms FROM members WHERE username = '{name}'")
                )
                .await,
                perms,
                "{name}"
            );
        }
        assert_eq!(
            count(&db, "SELECT perms FROM roles WHERE name = 'old'").await,
            639 | DELEGATED_RIGHTS
                | RESET_PROFILES
                | SPLIT_RIGHTS
                | APP_RIGHTS
                | BAN_RIGHTS
                | CREATE_RIGHTS
                | AUTOMATION_RIGHTS
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_member_timeouts_until'").await,
            1
        );
        sqlx::query("INSERT INTO member_timeouts(server, username, until, created_at) VALUES('rchat', 'plain', 9, 1)")
            .execute(&db)
            .await
            .expect("new table");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM member_timeouts WHERE reason IS NULL AND set_by IS NULL AND until = 9").await,
            1
        );
        assert!(
            sqlx::query("INSERT INTO member_timeouts(server, username, until, created_at) VALUES('nowhere', 'plain', 9, 1)")
                .execute(&db)
                .await
                .is_err(),
            "server is a foreign key"
        );
        sqlx::query("DELETE FROM member_timeouts")
            .execute(&db)
            .await
            .expect("clear");
        },
    )
    .await;
}

#[tokio::test]
async fn webhooks_are_added_to_an_old_database() {
    upgrade_twice(
        "webhook_upgrade",
        &[
        "DROP INDEX idx_webhooks_server",
        "DROP INDEX idx_webhooks_channel",
        "DROP INDEX idx_outgoing_webhooks_server",
        "DROP INDEX idx_webhook_deliveries_due",
        "DROP INDEX idx_webhook_deliveries_hook",
        "DROP INDEX idx_webhook_deliveries_created",
        "DROP TABLE webhook_deliveries",
        "DROP TABLE outgoing_webhooks",
        "DROP TABLE application_webhooks",
        "DROP TABLE webhooks",
        "ALTER TABLE messages DROP COLUMN webhook_id",
        "ALTER TABLE messages DROP COLUMN webhook_name",
        "ALTER TABLE messages DROP COLUMN webhook_avatar",
        "ALTER TABLE messages DROP COLUMN webhook_embeds",
        "DELETE FROM settings WHERE key = 'outgoing_webhooks'",
        "UPDATE settings SET value = '13' WHERE key = 'schema_version'",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'all', 1, 255, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'zero', 1, 0, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'kick', 1, 4, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'plain', 0, 255, 1)",
        "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'old', '#ffffff', 255)",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'all', 'old', 7)",
        ],
        async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'all' AND content = 'old' AND created_at = 7 AND webhook_id IS NULL AND webhook_name IS NULL AND webhook_avatar IS NULL AND webhook_embeds IS NULL").await,
            1
        );
        for (name, perms) in [
            ("all", ALL_PERMS | CREATE_RIGHTS),
            ("zero", 0),
            ("kick", 516 | RESET_PROFILES | BAN_RIGHTS),
            ("plain", 255),
        ] {
            assert_eq!(
                count(
                    &db,
                    &format!("SELECT perms FROM members WHERE username = '{name}'")
                )
                .await,
                perms,
                "{name}"
            );
        }
        assert_eq!(
            count(&db, "SELECT perms FROM roles WHERE name = 'old'").await,
            767 | DELEGATED_RIGHTS
                | RESET_PROFILES
                | SPLIT_RIGHTS
                | APP_RIGHTS
                | BAN_RIGHTS
                | CREATE_RIGHTS
                | AUTOMATION_RIGHTS
        );
        for index in [
            "idx_webhooks_server",
            "idx_webhooks_channel",
            "idx_outgoing_webhooks_server",
            "idx_webhook_deliveries_due",
            "idx_webhook_deliveries_hook",
            "idx_webhook_deliveries_created",
            "idx_application_webhooks_grant",
        ] {
            assert_eq!(index_count(&db, index).await, 1, "{index}");
        }
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM settings WHERE key = 'outgoing_webhooks' AND value = '0'"
            )
            .await,
            1,
            "outgoing webhooks start off"
        );
        let cid = count(&db, "SELECT id FROM channels WHERE server = 'rchat'").await;
        sqlx::query("INSERT INTO webhooks(server, channel_id, name, token_hash, created_at) VALUES('rchat', $1, 'Hook', 'h', 1)")
            .bind(cid)
            .execute(&db)
            .await
            .expect("new table");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM webhooks WHERE avatar_kind = 'identicon' AND creator_mentions = 0 AND avatar_color IS NULL AND last_used_at IS NULL").await,
            1
        );
        sqlx::query("INSERT INTO outgoing_webhooks(server, name, url, events, secret, created_at) VALUES('rchat', 'Out', 'https://example.com/', 'message.created', 's', 1)")
            .execute(&db)
            .await
            .expect("outgoing table");
        sqlx::query("INSERT INTO webhook_deliveries(hook_id, event, next_at, created_at) VALUES((SELECT id FROM outgoing_webhooks), 'ping', 1, 1)")
            .execute(&db)
            .await
            .expect("deliveries table");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM webhook_deliveries WHERE status = 'pending' AND attempts = 0 AND claimed_at = 0").await,
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM outgoing_webhooks WHERE enabled = 1 AND failures = 0"
            )
            .await,
            1
        );
        assert!(
            sqlx::query("INSERT INTO webhooks(server, channel_id, name, token_hash, created_at) VALUES('nowhere', $1, 'Hook', 'h', 1)")
                .bind(cid)
                .execute(&db)
                .await
                .is_err(),
            "server is a foreign key"
        );
        sqlx::query("DELETE FROM outgoing_webhooks")
            .execute(&db)
            .await
            .expect("clear outgoing");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM webhook_deliveries").await,
            0
        );
        sqlx::query("DELETE FROM webhooks")
            .execute(&db)
            .await
            .expect("clear");
        },
    )
    .await;
}

#[tokio::test]
async fn pings_table_is_added_to_an_old_database() {
    let path = crate::db::temp_db_path("ping_upgrade");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP INDEX idx_pings_user",
        "DROP INDEX idx_pings_message",
        "DROP INDEX idx_pings_created",
        "DROP INDEX idx_pings_seen",
        "DROP INDEX idx_pings_actor",
        "DROP TABLE pings",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'alice', 'hi @bob', 7)",
        "INSERT INTO read_state(username, scope, last_read) VALUES('bob', 'c1', 3)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'pings'"
        )
        .await,
        0
    );
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'hi @bob' AND created_at = 7").await,
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM read_state WHERE username = 'bob' AND last_read = 3"
            )
            .await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_pings_%'").await,
            7
        );
        sqlx::query("INSERT INTO pings(username, kind, scope, server, message_id, actor, created_at) SELECT 'bob', 'mention', 'c' || channel_id, 'rchat', id, 'alice', 8 FROM messages WHERE author = 'alice'")
            .execute(&db)
            .await
            .expect("ping on an old message");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM pings WHERE seen = 0 AND emoji IS NULL AND thread_root_id IS NULL AND kind = 'mention'").await,
            1
        );
        assert!(
            sqlx::query("INSERT INTO pings(username, kind, scope, message_id, actor, created_at) VALUES('bob', 'other', 'c1', 1, 'alice', 8)")
                .execute(&db)
                .await
                .is_err(),
            "kind is checked"
        );
        sqlx::query("DELETE FROM pings")
            .execute(&db)
            .await
            .expect("clear");
    })
    .await;
    let db = open(path.to_str()).await.expect("reopen");
    for stmt in [
        "DROP TABLE pings",
        "CREATE TABLE pings(id INTEGER PRIMARY KEY AUTOINCREMENT, username TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('mention','reply','reaction')), scope TEXT NOT NULL, server TEXT REFERENCES servers(name) ON DELETE CASCADE ON UPDATE CASCADE, message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE, actor TEXT NOT NULL, emoji TEXT, created_at INTEGER NOT NULL, seen INTEGER NOT NULL DEFAULT 0)",
        "INSERT INTO pings(username, kind, scope, message_id, actor, created_at) SELECT 'bob', 'mention', 'c1', id, 'alice', 9 FROM messages WHERE author = 'alice'",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM pings WHERE created_at = 9 AND thread_root_id IS NULL AND seen = 0").await,
            1,
            "a pings table without thread_root_id gains the column"
        );
    })
    .await;
}

#[tokio::test]
async fn edited_at_is_added_to_an_old_database() {
    let path = crate::db::temp_db_path("edit_upgrade");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "ALTER TABLE messages DROP COLUMN edited_at",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'alice', 'old message', 7)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name = 'edited_at'"
        )
        .await,
        0
    );
    close(&db).await;
    for round in 0..2 {
        let db = open(path.to_str()).await.expect("upgrade");
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name = 'edited_at'"
            )
            .await,
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND created_at = 7"
            )
            .await,
            1
        );
        let old: i64 =
            sqlx::query("SELECT id FROM messages WHERE author = 'alice' AND created_at = 7")
                .fetch_one(&db)
                .await
                .expect("old")
                .try_get(0)
                .expect("id");
        let loaded =
            crate::api::messages::load_message(&db, old, crate::api::messages::Quotes::Skip)
                .await
                .expect("load")
                .expect("old message");
        match round {
            0 => {
                assert_eq!(loaded.content, "old message");
                assert_eq!(loaded.edited_at, None);
                sqlx::query(
                    "UPDATE messages SET content = 'edited old', edited_at = 9 WHERE id = $1",
                )
                .bind(old)
                .execute(&db)
                .await
                .expect("edit an old message");
            }
            _ => {
                assert_eq!(loaded.content, "edited old");
                assert_eq!(loaded.edited_at, Some(9), "the edit survives a restart");
            }
        }
        close(&db).await;
    }
}

#[tokio::test]
async fn forward_columns_are_added_to_an_old_database() {
    let path = crate::db::temp_db_path("fwd_upgrade");
    let cols = "('fwd_author', 'fwd_created_at', 'fwd_source_id', 'fwd_origin', 'fwd_dropped')";
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP INDEX idx_messages_fwd_author",
        "DROP TRIGGER messages_media_release",
        "ALTER TABLE messages DROP COLUMN fwd_author",
        "ALTER TABLE messages DROP COLUMN fwd_created_at",
        "ALTER TABLE messages DROP COLUMN fwd_source_id",
        "ALTER TABLE messages DROP COLUMN fwd_origin",
        "ALTER TABLE messages DROP COLUMN fwd_dropped",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'alice', 'old message', 7)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    let present =
        format!("SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name IN {cols}");
    assert_eq!(count(&db, &present).await, 0);
    close(&db).await;
    for round in 0..2 {
        let db = open(path.to_str()).await.expect("upgrade");
        assert_eq!(count(&db, &present).await, 5);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('idx_messages_fwd_author', 'messages_media_release')"
            )
            .await,
            2,
            "the release trigger comes back once the forward columns exist"
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'old message' AND created_at = 7 AND fwd_author IS NULL AND fwd_created_at IS NULL AND fwd_source_id IS NULL AND fwd_origin IS NULL AND fwd_dropped IS NULL").await,
            1
        );
        let old: i64 = sqlx::query("SELECT id FROM messages WHERE content = 'old message'")
            .fetch_one(&db)
            .await
            .expect("old")
            .try_get(0)
            .expect("id");
        let loaded =
            crate::api::messages::load_message(&db, old, crate::api::messages::Quotes::Skip)
                .await
                .expect("load")
                .expect("old message");
        assert!(loaded.forward.is_none());
        if round == 0 {
            sqlx::query("INSERT INTO messages(channel_id, author, content, fwd_author, fwd_created_at, fwd_source_id, fwd_origin, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'bob', 'old message', 'alice', 7, $1, '#general · RChat', 8)")
                .bind(old)
                .execute(&db)
                .await
                .expect("forward an old message");
        }
        let copy: i64 = sqlx::query("SELECT id FROM messages WHERE author = 'bob'")
            .fetch_one(&db)
            .await
            .expect("copy")
            .try_get(0)
            .expect("id");
        let fwd = crate::api::messages::load_message(&db, copy, crate::api::messages::Quotes::Skip)
            .await
            .expect("load")
            .expect("copy")
            .forward
            .expect("forward survives a restart");
        assert_eq!((fwd.source_id, fwd.created_at), (old, 7));
        assert_eq!(fwd.origin.as_deref(), Some("#general - RChat"));
        assert_eq!(fwd.origin_channel.as_deref(), Some("general"));
        assert_eq!(fwd.origin_server.as_deref(), Some("RChat"));
        close(&db).await;
    }
}

#[tokio::test]
async fn pin_columns_are_added_to_an_old_database() {
    let path = crate::db::temp_db_path("pin_upgrade");
    let cols = "('pinned_at', 'pinned_by', 'pin_message_id')";
    let indexes = "('idx_messages_channel_pins', 'idx_messages_dm_pins')";
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP INDEX idx_messages_channel_pins",
        "DROP INDEX idx_messages_dm_pins",
        "DROP INDEX idx_messages_pin_notice",
        "ALTER TABLE messages DROP COLUMN pinned_at",
        "ALTER TABLE messages DROP COLUMN pinned_by",
        "ALTER TABLE messages DROP COLUMN pin_message_id",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'alice', 'old message', 7)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    let present =
        format!("SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name IN {cols}");
    let indexed = format!("SELECT COUNT(*) FROM sqlite_master WHERE name IN {indexes}");
    assert_eq!(count(&db, &present).await, 0);
    assert_eq!(count(&db, &indexed).await, 0);
    close(&db).await;
    for round in 0..2 {
        let db = open(path.to_str()).await.expect("upgrade");
        assert_eq!(count(&db, &present).await, 3);
        assert_eq!(count(&db, &indexed).await, 2);
        let old: i64 = sqlx::query("SELECT id FROM messages WHERE content = 'old message'")
            .fetch_one(&db)
            .await
            .expect("old")
            .try_get(0)
            .expect("id");
        if round == 0 {
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'old message' AND created_at = 7 AND kind = 'user' AND pinned_at IS NULL AND pinned_by IS NULL AND pin_message_id IS NULL").await,
                1
            );
            let loaded =
                crate::api::messages::load_message(&db, old, crate::api::messages::Quotes::Skip)
                    .await
                    .expect("load")
                    .expect("old message");
            assert_eq!((loaded.pinned_at, loaded.pin_message_id), (None, None));
            sqlx::query("UPDATE messages SET pinned_at = 9000, pinned_by = 'bob' WHERE id = $1")
                .bind(old)
                .execute(&db)
                .await
                .expect("pin an old message");
            sqlx::query("INSERT INTO messages(channel_id, author, content, kind, pin_message_id, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'bob', '', 'pin', $1, 9)")
                .bind(old)
                .execute(&db)
                .await
                .expect("pin notice");
        }
        let loaded =
            crate::api::messages::load_message(&db, old, crate::api::messages::Quotes::Skip)
                .await
                .expect("load")
                .expect("old message");
        assert_eq!(loaded.content, "old message");
        assert_eq!(loaded.pinned_at, Some(9), "the pin survives a restart");
        let notice: i64 = sqlx::query("SELECT id FROM messages WHERE kind = 'pin'")
            .fetch_one(&db)
            .await
            .expect("notice")
            .try_get(0)
            .expect("id");
        let notice =
            crate::api::messages::load_message(&db, notice, crate::api::messages::Quotes::Skip)
                .await
                .expect("load")
                .expect("notice");
        assert_eq!(notice.pin_message_id, Some(old));
        close(&db).await;
    }
}

#[tokio::test]
async fn system_message_columns_are_added_to_an_old_database() {
    let path = crate::db::temp_db_path("system_upgrade");
    let cols = "('system_channel_id', 'join_messages', 'leave_messages')";
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP INDEX idx_messages_system",
        "ALTER TABLE servers DROP COLUMN system_channel_id",
        "ALTER TABLE servers DROP COLUMN join_messages",
        "ALTER TABLE servers DROP COLUMN leave_messages",
        "INSERT INTO servers(name, display_name, creator, banner_color, created_at) VALUES('old', 'Old', 'alice', '#123456', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'talk', 'voice', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'chat', 'text', 3)",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('old', 'alice', 1, 3)",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE name = 'chat'), 'alice', 'old message', 7)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    let present = format!("SELECT COUNT(*) FROM pragma_table_info('servers') WHERE name IN {cols}");
    let indexed = "SELECT COUNT(*) FROM sqlite_master WHERE name = 'idx_messages_system'";
    assert_eq!(count(&db, &present).await, 0);
    assert_eq!(count(&db, indexed).await, 0);
    close(&db).await;
    for round in 0..2 {
        let db = open(path.to_str()).await.expect("upgrade");
        assert_eq!(count(&db, &present).await, 3);
        assert_eq!(count(&db, indexed).await, 1);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM servers WHERE system_channel_id IS NULL AND join_messages = 1 AND leave_messages = 1").await,
            2,
            "existing servers default to on, in the default channel"
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'old' AND display_name = 'Old' AND creator = 'alice' AND banner_color = '#123456' AND created_at = 3").await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'old message' AND kind = 'user' AND created_at = 7").await,
            1
        );
        if round == 0 {
            let mut conn = db.acquire().await.expect("conn");
            let posted = crate::api::system_messages::post_system(
                &mut conn,
                "old",
                "bob",
                crate::api::system_messages::SystemKind::Join,
                now(),
            )
            .await
            .expect("post");
            assert!(posted.is_some());
        }
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages m JOIN channels c ON c.id = m.channel_id WHERE c.name = 'chat' AND m.kind = 'join' AND m.author = 'bob' AND m.content = ''").await,
            1,
            "the join goes to the first text channel and survives a restart"
        );
        close(&db).await;
    }
}

#[tokio::test]
async fn channel_restrictions_are_added_to_an_old_database() {
    let path = crate::db::temp_db_path("restrict_upgrade");
    let cols = "('restrict_view', 'restrict_send')";
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "ALTER TABLE channels DROP COLUMN restrict_view",
        "ALTER TABLE channels DROP COLUMN restrict_send",
        "DELETE FROM settings WHERE key = 'restrict_backfill_v1'",
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('old', 'Old', 'alice', 3)",
        "INSERT INTO channels(server, name, kind, slowmode_seconds, created_at) VALUES('old', 'open', 'text', 30, 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'private', 'text', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'talk', 'voice', 3)",
        "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES((SELECT id FROM channels WHERE name = 'private'), 'u:bob', 1, 0, 1)",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('old', 'alice', 1, 3)",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE name = 'private'), 'alice', 'old secret', 7)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    let present =
        format!("SELECT COUNT(*) FROM pragma_table_info('channels') WHERE name IN {cols}");
    assert_eq!(count(&db, &present).await, 0);
    close(&db).await;
    for round in 0..2 {
        let db = open(path.to_str()).await.expect("upgrade");
        assert_eq!(count(&db, &present).await, 2);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM channels WHERE restrict_send = 0").await,
            4
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM channels WHERE restrict_view = 0 AND name IN ('general', 'open', 'talk')").await,
            3,
            "channels without rules stay open"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM channels WHERE name = 'private' AND restrict_view = 1"
            )
            .await,
            1 - round,
            "channels that had rules stay private; the backfill runs once"
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM channels WHERE name = 'open' AND slowmode_seconds = 30 AND created_at = 3").await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM channel_perms WHERE subject = 'u:bob' AND can_view = 1 AND can_send = 0").await,
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM messages WHERE content = 'old secret' AND created_at = 7"
            )
            .await,
            1
        );
        if round == 0 {
            let cid = count(&db, "SELECT id FROM channels WHERE name = 'private'").await;
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {} FROM channel_perms cp WHERE cp.channel_id = $1",
                perm_columns("cp")
            )))
            .bind(cid)
            .fetch_all(&db)
            .await
            .expect("rules");
            let rows = rows
                .iter()
                .map(|r| perm_row(r, 0))
                .collect::<sqlx::Result<Vec<_>>>()
                .expect("rows");
            let restrict = Restrict {
                view: true,
                send: false,
            };
            let access = |name: &str| {
                let member = Standing::of(
                    rchat_perms::eval::Who::Member { roles: 0 },
                    vec![format!("u:{name}")],
                );
                let everyone = rchat_perms::eval::DEFAULT_EVERYONE;
                ChannelAccess::fixture(channel_mask(
                    &rows, &member, None, everyone, restrict, false, false,
                ))
            };
            let (carol, bob) = (access("carol"), access("bob"));
            assert!(!carol.view(), "the old private channel is still hidden");
            assert!(bob.view() && !bob.send() && bob.history());
            sqlx::query("UPDATE channels SET restrict_view = 0 WHERE name = 'private'")
                .execute(&db)
                .await
                .expect("admin opens it");
        }
        close(&db).await;
    }
}

#[tokio::test]
async fn p2p_hashes_and_the_p2p_switch_are_added_to_an_old_database() {
    let path = crate::db::temp_db_path("p2p_upgrade");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "ALTER TABLE messages DROP COLUMN media_sha256",
        "DELETE FROM settings WHERE key = 'p2p_attachments'",
        "INSERT INTO settings(key, value) VALUES('asset_uploads', '0') ON CONFLICT(key) DO UPDATE SET value = '0'",
        "INSERT INTO messages(author, content, media_id, media_filename, media_kind, media_hoster, media_size, media_mime, created_at) VALUES('alice', 'old file', 'ab', 'a.png', 'p2p', 'alice', 3, 'image/png', 7)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    let present = "SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name = 'media_sha256'";
    assert_eq!(count(&db, present).await, 0);
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(count(&db, present).await, 1);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'old file' AND media_id = 'ab' AND media_kind = 'p2p' AND media_size = 3 AND media_sha256 IS NULL AND created_at = 7").await,
            1,
            "old P2P rows stay, without a hash (unverified)"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM settings WHERE key = 'p2p_attachments' AND value = '1'"
            )
            .await,
            1,
            "P2P attachments are on after an upgrade"
        );
        let settings = crate::api::Settings::load(&db).await;
        assert!(settings.p2p_attachments && !settings.asset_uploads && !settings.text_only());
    })
    .await;
}

#[tokio::test]
async fn restrict_backfill_survives_an_interrupted_upgrade() {
    let path = crate::db::temp_db_path("restrict_marker");
    let marker = "SELECT COUNT(*) FROM settings WHERE key = 'restrict_backfill_v1'";
    let private = "SELECT restrict_view FROM channels WHERE name = 'private'";
    let db = open(path.to_str()).await.expect("open");
    assert_eq!(count(&db, marker).await, 1, "a fresh database is marked");
    for stmt in [
        "DELETE FROM settings WHERE key = 'restrict_backfill_v1'",
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('old', 'Old', 'alice', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'open', 'text', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'private', 'text', 3)",
        "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES((SELECT id FROM channels WHERE name = 'private'), 'u:bob', 1, 0, 1)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert_eq!(count(&db, private).await, 0, "column added, backfill lost");
    close(&db).await;
    let db = open(path.to_str()).await.expect("reboot");
    assert_eq!(
        count(&db, private).await,
        1,
        "the missing marker runs the backfill"
    );
    assert_eq!(
        count(
            &db,
            "SELECT restrict_view FROM channels WHERE name = 'open'"
        )
        .await,
        0
    );
    assert_eq!(count(&db, marker).await, 1);
    sqlx::query("UPDATE channels SET restrict_view = 0 WHERE name = 'private'")
        .execute(&db)
        .await
        .expect("admin opens it");
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(count(&db, private).await, 0, "the admin's opening survives");
        assert_eq!(count(&db, marker).await, 1);
    })
    .await;
}

#[tokio::test]
async fn the_sweep_keeps_the_newest_seen_pings_of_recipients_above_the_cap() {
    let path = crate::db::temp_db_path("pings_kept");
    let db = open(path.to_str()).await.expect("open");
    let t = now();
    let mid = count(&db, "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'hi', 1 FROM channels WHERE server = 'rchat' RETURNING id").await;
    for (user, n) in [("bob", PINGS_KEPT + 600), ("carol", 5)] {
        sqlx::query(sqlx::AssertSqlSafe(format!("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {n}) INSERT INTO pings(username, kind, scope, message_id, actor, emoji, created_at, seen) SELECT '{user}', 'reaction', 'c1', $2, 'alice', 'x', $1, 1 FROM n")))
            .bind(t)
            .bind(mid)
            .execute(&db)
            .await
            .expect("seen pings");
    }
    let newest = count(&db, "SELECT MAX(id) FROM pings WHERE username = 'bob'").await;
    let swept = sweep_stale(&db, &Limits::default()).await.expect("sweep");
    assert_eq!(swept.pings, 600);
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM pings WHERE username = 'bob'").await,
        PINGS_KEPT
    );
    assert_eq!(
        count(&db, "SELECT MAX(id) FROM pings WHERE username = 'bob'").await,
        newest,
        "the newest are kept"
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM pings WHERE username = 'carol'").await,
        5
    );
    assert_eq!(
        sweep_stale(&db, &Limits::default())
            .await
            .expect("again")
            .pings,
        0
    );
    close(&db).await;
}

#[tokio::test]
async fn rules_from_an_older_binary_restrict_their_channel_on_the_next_start() {
    let path = crate::db::temp_db_path("restrict_set");
    let view = |name: &str| format!("SELECT restrict_view FROM channels WHERE name = '{name}'");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'opened', 'text', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'legacy', 'text', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'later', 'voice', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'plain', 'text', 3)",
        "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history, restrict_set) VALUES((SELECT id FROM channels WHERE name = 'opened'), 'u:bob', 0, 0, 0, 1)",
        "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES((SELECT id FROM channels WHERE name = 'legacy'), 'u:bob', 1, 1, 1)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    let db = open(path.to_str()).await.expect("after the old binary");
    assert_eq!(
        count(&db, &view("legacy")).await,
        1,
        "a rule an older binary wrote after the first backfill restricts its channel"
    );
    assert_eq!(
        count(&db, &view("opened")).await,
        0,
        "a channel with only marked rules stays open"
    );
    assert_eq!(count(&db, &view("plain")).await, 0);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM channel_perms WHERE restrict_set = 0"
        )
        .await,
        0
    );
    for stmt in [
        "UPDATE channels SET restrict_view = 0 WHERE name = 'legacy'",
        "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES((SELECT id FROM channels WHERE name = 'later'), 'u:bob', 1, 1, 1)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(
            count(&db, &view("legacy")).await,
            0,
            "an admin who opens it after the upgrade keeps it open"
        );
        assert_eq!(count(&db, &view("later")).await, 1, "voice channels too");
        assert_eq!(count(&db, &view("opened")).await, 0);
    })
    .await;
}

#[tokio::test]
async fn restrict_marks_are_added_to_a_database_that_was_already_upgraded() {
    upgrade_twice(
        "restrict_mark",
        &[
        "ALTER TABLE channel_perms DROP COLUMN restrict_set",
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 3)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'opened', 'text', 3)",
        "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES((SELECT id FROM channels WHERE name = 'opened'), 'u:bob', 0, 1, 1)",
        "UPDATE settings SET value = '1' WHERE key = 'schema_version'",
        ],
        async |db: Db| {
        assert_eq!(
            count(
                &db,
                "SELECT restrict_view FROM channels WHERE name = 'opened'"
            )
            .await,
            0,
            "rules from a binary that knew restrict_view keep an opened channel open"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM channel_perms WHERE restrict_set = 1"
            )
            .await,
            1
        );
        },
    )
    .await;
}

#[tokio::test]
async fn reply_columns_are_added_to_an_old_database() {
    let path = crate::db::temp_db_path("reply_upgrade");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "ALTER TABLE messages DROP COLUMN reply_mention",
        "ALTER TABLE messages DROP COLUMN reply_to",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'alice', 'old message', 7)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name IN ('reply_to', 'reply_mention')").await,
        0
    );
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'old message' AND created_at = 7 AND reply_to IS NULL AND reply_mention = 0").await,
            1
        );
        let old: i64 = sqlx::query("SELECT id FROM messages WHERE content = 'old message'")
            .fetch_one(&db)
            .await
            .expect("old")
            .try_get(0)
            .expect("id");
        let loaded = crate::api::messages::load_message(
            &db,
            old,
            crate::api::messages::Quotes::Since(&crate::api::access::HistoryFloor::NONE),
        )
        .await
        .expect("load")
        .expect("old message");
        assert!(loaded.reply_to.is_none());
        sqlx::query("INSERT INTO messages(channel_id, author, content, reply_to, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'bob', 'new reply', $1, 8)")
            .bind(old)
            .execute(&db)
            .await
            .expect("reply to an old message");
        let reply: i64 = sqlx::query("SELECT id FROM messages WHERE content = 'new reply'")
            .fetch_one(&db)
            .await
            .expect("reply")
            .try_get(0)
            .expect("id");
        let quoted = crate::api::messages::load_message(
            &db,
            reply,
            crate::api::messages::Quotes::Since(&crate::api::access::HistoryFloor::NONE),
        )
        .await
        .expect("load")
        .expect("reply")
        .reply_to
        .expect("quote");
        assert_eq!(quoted.id, old);
        assert_eq!(quoted.content, "old message");
        assert!(!quoted.deleted && !quoted.mention);
        sqlx::query("DELETE FROM messages WHERE content = 'new reply'")
            .execute(&db)
            .await
            .expect("clear");
    })
    .await;
}

#[tokio::test]
async fn reactions_table_is_added_to_an_old_database() {
    let path = crate::db::temp_db_path("reaction_upgrade");
    let db = open(path.to_str()).await.expect("open");
    for stmt in [
        "DROP INDEX idx_reactions_agg",
        "DROP INDEX idx_reactions_username",
        "DROP TABLE reactions",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'alice', 'old message', 7)",
        "INSERT INTO pings(username, kind, scope, message_id, actor, created_at) SELECT 'alice', 'mention', 'c1', id, 'bob', 8 FROM messages WHERE content = 'old message'",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'reactions'"
        )
        .await,
        0
    );
    close(&db).await;
    for round in 0..2 {
        let db = open(path.to_str()).await.expect("upgrade");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'old message' AND created_at = 7").await,
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM pings WHERE username = 'alice' AND created_at = 8"
            )
            .await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_reactions_%'").await,
            2
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM reactions").await,
            round,
            "rows survive a restart"
        );
        if round == 0 {
            sqlx::query("INSERT INTO reactions(message_id, username, emoji, created_at) SELECT id, 'bob', '👍', 9 FROM messages WHERE content = 'old message'")
                .execute(&db)
                .await
                .expect("react to an old message");
            assert!(
                sqlx::query("INSERT INTO reactions(message_id, username, emoji, created_at) SELECT id, 'bob', '👍', 10 FROM messages WHERE content = 'old message'")
                    .execute(&db)
                    .await
                    .is_err(),
                "one row per user and emoji"
            );
        }
        close(&db).await;
    }
    let db = open(path.to_str()).await.expect("reopen");
    sqlx::query("DELETE FROM messages WHERE content = 'old message'")
        .execute(&db)
        .await
        .expect("delete");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM reactions").await,
        0,
        "cascade"
    );
    close(&db).await;
}

#[tokio::test]
async fn ended_passwords_keep_their_ids_but_lose_their_codes() {
    let (state, path) = temp_state("sweep_passwords").await;
    let db = &state.db;
    sqlx::query("UPDATE servers SET password_hash = '!none' WHERE name = 'rchat'")
        .execute(db)
        .await
        .expect("protect");
    let t = now();
    let old = t - SERVER_PASSWORD_KEEP - 10;
    let recent = t - 86400;
    let mut ids = Vec::new();
    for (expires, revoked, used_up) in [
        (Some(old), None, None),
        (None, Some(old), None),
        (None, None, Some(old)),
        (Some(recent), None, None),
        (None, Some(recent), None),
        (None, None, None),
    ] {
        let id: i64 = sqlx::query("INSERT INTO server_passwords(server, hash, lookup, created_at, expires_at, revoked_at, used_up_at, code, link_code) VALUES('rchat', 'h', $1, 0, $2, $3, $4, 'standing', 'member') RETURNING id")
            .bind(format!("l{}", ids.len()))
            .bind(expires)
            .bind(revoked)
            .bind(used_up)
            .fetch_one(db)
            .await
            .expect("password")
            .try_get(0)
            .expect("id");
        ids.push(id);
    }
    for (grant, id) in [("dead", ids[4]), ("live", ids[5])] {
        sqlx::query("INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at, password_id) VALUES($1, 'rchat', $2, $2, $3)")
            .bind(grant)
            .bind(t)
            .bind(id)
            .execute(db)
            .await
            .expect("grant");
    }
    let swept = sweep_stale(db, &state.limits).await.expect("sweep");
    assert_eq!((swept.server_passwords, swept.guest_grants), (5, 1));
    assert_eq!(count(db, "SELECT COUNT(*) FROM server_passwords").await, 6);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM server_passwords WHERE code IS NULL AND link_code = ''"
        )
        .await,
        5
    );
    assert_eq!(
        sweep_stale(db, &state.limits)
            .await
            .expect("again")
            .server_passwords,
        0
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM guest_grants WHERE \"grant\" = 'live'"
        )
        .await,
        1
    );
    done(state, path).await;
}

#[tokio::test]
async fn in_memory_databases_read_from_the_writer() {
    let db = open(Some("sqlite::memory:")).await.expect("memory");
    sqlx::query("INSERT INTO settings(key, value) VALUES('probe', '1')")
        .execute(&db)
        .await
        .expect("write");
    let state = crate::state::AppState::new(
        db.clone(),
        crate::ws::Hub::new(),
        None,
        None,
        crate::instance::Instance::ephemeral(),
    );
    assert_eq!(
        count(
            &state.read(),
            "SELECT COUNT(*) FROM settings WHERE key = 'probe'"
        )
        .await,
        1
    );
    close(&db).await;
}

#[tokio::test]
async fn purge_deletes_in_batches() {
    let (state, path) = temp_state("purge_batches").await;
    let db = &state.db;
    let cid = general_id(db).await;
    sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1203) INSERT INTO messages(channel_id, author, content, created_at) SELECT $1, CASE WHEN i % 3 = 0 THEN 'keep' ELSE 'gone' END, 'x', i FROM n")
        .bind(cid)
        .execute(db)
        .await
        .expect("seed");
    let purged = purge_messages(db, "author = $1", "gone")
        .await
        .expect("purge");
    assert_eq!(purged, 802);
    assert_eq!(count(db, "SELECT COUNT(*) FROM messages").await, 401);
    done(state, path).await;
}

#[test]
fn sqlite_keeps_one_writer_and_trigger_versions_track_definitions() {
    assert_eq!(writer_connections(true, Some(8)), 1);
    assert_eq!(writer_connections(true, None), 1);
    assert_eq!(writer_connections(false, Some(20)), 20);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    assert_eq!(writer_connections(false, None), default_pool(cores));
    assert_eq!(
        [1, 4, 8, 12, 16, 64].map(default_pool),
        [8, 8, 16, 24, 32, 32],
        "two per core, from 8 to 32"
    );
    let v = trigger_version(POSTGRES_TRIGGERS);
    assert_eq!(v, trigger_version(POSTGRES_TRIGGERS));
    assert_eq!(v.len(), 16);
    assert_ne!(v, trigger_version(&POSTGRES_TRIGGERS[1..]));
}

#[tokio::test]
async fn stale_rows_are_swept() {
    let (state, path) = temp_state("sweep_stale").await;
    let db = &state.db;
    let t = now();
    let old = t - 200 * 86400;
    for (sql, at) in [
        (
            "INSERT INTO tokens(token, username, created_at) VALUES('ancient', 'a', $1)",
            old,
        ),
        (
            "INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at) VALUES('g1', 'rchat', $1, $1)",
            old,
        ),
        (
            "INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at) VALUES('g2', 'rchat', $1, $1)",
            t,
        ),
        (
            "INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at) VALUES('g3', 'rchat', $1, $1 + 86400 * 199)",
            old,
        ),
        (
            "INSERT INTO login_attempts(username, day, count, last_at) VALUES('a', '1', 1, $1)",
            old,
        ),
        (
            "INSERT INTO change_attempts(session, day, failures, last_at) VALUES('a', '1', 1, $1)",
            old,
        ),
        (
            "INSERT INTO change_attempts(session, day, failures, last_at) VALUES('b', '1', 1, $1)",
            t,
        ),
        (
            "INSERT INTO embeds(url, fetched_at) VALUES('https://old.example/', $1)",
            old,
        ),
        (
            "INSERT INTO embeds(url, fetched_at) VALUES('https://kept.example/', $1)",
            old,
        ),
        (
            "INSERT INTO config_shares(id, owner, blob, created_at, expires_at) VALUES('oldlinkaaaaa', 'a', 'rc1.x', 0, $1)",
            old,
        ),
        (
            "INSERT INTO config_shares(id, owner, blob, created_at, expires_at) VALUES('nowlinkaaaaa', 'a', 'rc1.x', 0, $1)",
            t - 1,
        ),
        (
            "INSERT INTO config_shares(id, owner, blob, created_at, expires_at) VALUES('livelinkaaaa', 'a', 'rc1.x', 0, $1 + 600)",
            t,
        ),
        (
            "INSERT INTO audit_log(server, actor, action, created_at) VALUES('rchat', 'a', 'member.ban', $1)",
            t - Limits::default().audit_keep_secs() - 1,
        ),
        (
            "INSERT INTO audit_log(server, actor, action, created_at) VALUES('rchat', 'a', 'member.kick', $1)",
            t - Limits::default().audit_keep_secs() + 60,
        ),
        (
            "INSERT INTO member_timeouts(server, username, until, created_at) VALUES('rchat', 'gone', $1, 0)",
            t - TIMEOUT_KEEP - 1,
        ),
        (
            "INSERT INTO member_timeouts(server, username, until, created_at) VALUES('rchat', 'ended', $1, 0)",
            t - 5,
        ),
        (
            "INSERT INTO member_timeouts(server, username, until, created_at) VALUES('rchat', 'live', $1, 0)",
            t + 600,
        ),
        (
            "INSERT INTO bulk_delete_jobs(username, scope, status, created_at, finished_at) VALUES('a', 'c1', 'done', 0, $1)",
            t - crate::api::bulk_delete::JOB_KEEP - 1,
        ),
        (
            "INSERT INTO bulk_delete_jobs(username, scope, status, created_at, finished_at) VALUES('a', 'c2', 'cancelled', 0, $1)",
            t - 60,
        ),
        (
            "INSERT INTO bulk_delete_jobs(username, scope, status, created_at, finished_at, claimed_at) VALUES('a', 'c3', 'running', 0, NULL, $1)",
            t - crate::api::bulk_delete::JOB_KEEP - 1,
        ),
        (
            "INSERT INTO recovery_challenges(nonce, username, expires_at) VALUES('used-up', 'a', $1)",
            t - 1,
        ),
        (
            "INSERT INTO recovery_challenges(nonce, username, expires_at) VALUES('waiting', 'a', $1)",
            t,
        ),
        (
            "INSERT INTO member_notes(server, username, note, left_at, created_at) VALUES('rchat', 'long_gone', 'old', $1, 0)",
            t - crate::db::ONBOARDING_LEFT_KEEP - 1,
        ),
        (
            "INSERT INTO member_onboarding(server, username, left_at, created_at) VALUES('rchat', 'long_gone', $1, 0)",
            t - crate::db::ONBOARDING_LEFT_KEEP - 1,
        ),
        (
            "INSERT INTO member_onboarding(server, username, left_at, created_at) VALUES('rchat', 'just_left', $1, 0)",
            t - 60,
        ),
        (
            "INSERT INTO member_onboarding(server, username, left_at, hold_kind, created_at) VALUES('rchat', 'held', $1, 'moderator', 0)",
            t - crate::db::ONBOARDING_LEFT_KEEP - 1,
        ),
        (
            "INSERT INTO member_onboarding(server, username, left_at, created_at) VALUES('rchat', 'here', NULL, $1)",
            old,
        ),
    ] {
        sqlx::query(sql).bind(at).execute(db).await.expect(sql);
    }
    let cid = general_id(db).await;
    let mid: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'a', 'x', 1) RETURNING id")
        .bind(cid)
        .fetch_one(db)
        .await
        .expect("msg")
        .try_get(0)
        .expect("id");
    sqlx::query(
        "INSERT INTO message_embeds(message_id, ord, url) VALUES($1, 0, 'https://kept.example/')",
    )
    .bind(mid)
    .execute(db)
    .await
    .expect("embed ref");
    for (seen, at) in [(1, t), (0, old), (0, t)] {
        sqlx::query("INSERT INTO pings(username, kind, scope, message_id, actor, created_at, seen) VALUES('b', 'mention', 'c1', $1, 'a', $2, $3)")
            .bind(mid)
            .bind(at)
            .bind(seen)
            .execute(db)
            .await
            .expect("ping");
    }
    for (id, at) in [("expired", t - 1), ("waiting", t)] {
        sqlx::query("INSERT INTO sso_pending(id, kind, provider, data, expires_at) VALUES($1,'flow','test','{}',$2)").bind(id).bind(at).execute(db).await.expect("pending");
    }
    for (who, at) in [("old", t - 8 * 86_400), ("new", t - 86_400)] {
        sqlx::query("INSERT INTO notices(username, kind, text, created_at) VALUES($1, 'automation', 'Hi', $2)").bind(who).bind(at).execute(db).await.expect("notice");
    }
    sqlx::query("INSERT INTO servers(name, display_name, created_at) VALUES('kept', 'Kept', 1) ON CONFLICT DO NOTHING").execute(db).await.expect("server");
    for (who, at) in [("gone_long", t - 31 * 86_400), ("gone_lately", t - 86_400)] {
        sqlx::query("INSERT INTO role_memory(server, username, roles, left_at) VALUES('kept', $1, '[1]', $2)").bind(who).bind(at).execute(db).await.expect("memory");
    }
    for (note, delivered) in [
        ("old", Some(t - 31 * 86_400)),
        ("lately", Some(t - 86_400)),
        ("waiting", None),
    ] {
        sqlx::query("INSERT INTO reminders(username, due_at, note, created_at, delivered_at) VALUES('someone', $1, $2, 1, $3)").bind(t).bind(note).bind(delivered).execute(db).await.expect("reminder");
    }
    let swept = sweep_stale_at(db, &state.limits, t).await.expect("sweep");
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM reminders WHERE note IN ('lately', 'waiting')"
        )
        .await,
        2,
        "recent and waiting reminders stay"
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM role_memory WHERE username = 'gone_lately'"
        )
        .await,
        1,
        "roles kept within ROLE_MEMORY_DAYS stay"
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM notices WHERE username = 'new'").await,
        1,
        "a notice younger than NOTICES_KEEP_DAYS stays"
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM sso_pending WHERE id = 'waiting'").await,
        1
    );
    assert_eq!(
        swept,
        Swept {
            guest_grants: 1,
            server_passwords: 0,
            login_attempts: 1,
            password_attempts: 1,
            embeds: 1,
            pings: 1,
            config_shares: 2,
            move_grants: 0,
            audit_log: 1,
            member_timeouts: 1,
            server_bans: 0,
            bulk_delete_jobs: 1,
            scheduled_messages: 0,
            webhook_deliveries: 0,
            recovery_challenges: 1,
            sso_pending: 1,
            reports: 0,
            p2p_backups: 0,
            p2p_listings: 0,
            p2p_hook_posts: 0,
            p2p_out_deliveries: 0,
            member_onboarding: 1,
            member_notes: 1,
            member_counts: 0,
            avatar_images: 0,
            e2ee_keypackages: 0,
            e2ee_challenges: 0,
            e2ee_handshakes: 0,
            e2ee_welcomes: 0,
            e2ee_expired: 0,
            expired_messages: 0,
            automations: 0,
            automation_cards: 0,
            notices: 1,
            role_memory: 1,
            reminders: 1,
        }
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM member_onboarding WHERE username IN ('just_left', 'held', 'here')"
        )
        .await,
        3,
        "a recent leave, a hold and a member who stays are kept"
    );
    assert_eq!(count(db, "SELECT COUNT(*) FROM member_onboarding").await, 3);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM recovery_challenges WHERE nonce = 'waiting'"
        )
        .await,
        count(db, "SELECT COUNT(*) FROM recovery_challenges").await
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM recovery_challenges").await,
        1
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM member_timeouts WHERE username IN ('ended', 'live')"
        )
        .await,
        count(db, "SELECT COUNT(*) FROM member_timeouts").await
    );
    assert_eq!(count(db, "SELECT COUNT(*) FROM member_timeouts").await, 2);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM audit_log WHERE action = 'member.kick'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM config_shares WHERE id = 'livelinkaaaa'"
        )
        .await,
        count(db, "SELECT COUNT(*) FROM config_shares").await
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM tokens WHERE token = 'ancient'").await,
        1
    );
    assert_eq!(count(db, "SELECT COUNT(*) FROM guest_grants").await, 2);
    assert_eq!(count(db, "SELECT COUNT(*) FROM embeds").await, 1);
    assert_eq!(
        count(
            db,
            &format!("SELECT COUNT(*) FROM pings WHERE seen = 0 AND created_at = {t}")
        )
        .await,
        1
    );
    done(state, path).await;
}

#[tokio::test]
async fn interaction_touches_are_coalesced() {
    let (state, path) = temp_state("touch_coalesce").await;
    let db = &state.db;
    touch_interaction(db, "rchat", "a").await.expect("touch");
    sqlx::query("UPDATE interactions SET last_at = 5")
        .execute(db)
        .await
        .expect("age");
    touch_interaction(db, "rchat", "a")
        .await
        .expect("touch again");
    assert_eq!(count(db, "SELECT last_at FROM interactions").await, 5);
    touch_interaction(db, "rchat", "b")
        .await
        .expect("other user");
    assert_eq!(count(db, "SELECT COUNT(*) FROM interactions").await, 2);
    done(state, path).await;
}

#[tokio::test]
async fn secrets_are_hashed_in_place_and_newer_databases_are_refused() {
    let path = crate::db::temp_db_path("secret_upgrade");
    let db = open(path.to_str()).await.expect("open");
    for stmt in late_indexes(true) {
        let name = stmt
            .split_whitespace()
            .take_while(|word| *word != "ON")
            .last()
            .expect("index name")
            .to_string();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX {name}")))
            .execute(&db)
            .await
            .expect("drop index");
    }
    for stmt in [
        "DELETE FROM settings WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'h', 'text', 'identicon', 5)",
        "INSERT INTO tokens(token, username, created_at) VALUES('raw-token', 'alice', 5)",
        "INSERT INTO servers(name, display_name, creator, password_hash, created_at) VALUES('club', 'Club', 'alice', 'hash', 1)",
        "INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at) VALUES('raw-grant', 'club', 1, 1)",
        "INSERT INTO server_passwords(server, hash, lookup, created_by, created_at) VALUES('club', '$argon2id$v=19$old', 'lookup', 'alice', 1)",
    ] {
        sqlx::query(stmt).execute(&db).await.expect(stmt);
    }
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        let user = sqlx::query("SELECT u.username FROM tokens t JOIN users u ON u.username = t.username WHERE t.token = $1")
            .bind(secret_key("raw-token"))
            .fetch_optional(&db)
            .await
            .expect("lookup");
        assert!(user.is_some(), "the old login still works");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM tokens WHERE token = 'raw-token'").await,
            0
        );
        assert_eq!(
            count(&db, &format!("SELECT COUNT(*) FROM guest_grants WHERE \"grant\" = '{}' AND server = 'club' AND last_used_at = 1", secret_key("raw-grant"))).await,
            1
        );
        assert_eq!(
            count(&db, &format!("SELECT COUNT(*) FROM server_passwords WHERE hash = '{NO_EXTRA_HASH}' AND lookup = 'lookup'")).await,
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_server_passwords_revoked', 'idx_server_passwords_expires', 'idx_server_passwords_used_up', 'idx_users_display_lower', 'idx_reactions_agg', 'idx_pings_kept', 'idx_messages_pin_notice', 'idx_messages_system_channel')").await,
            8
        );
    })
    .await;
    let db = open(path.to_str()).await.expect("open");
    sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
        .bind((SCHEMA_VERSION + 1).to_string())
        .execute(&db)
        .await
        .expect("newer");
    close(&db).await;
    let refused = open(path.to_str())
        .await
        .map(|_| ())
        .expect_err("older build");
    assert!(refused.to_string().contains("schema version"), "{refused}");
}

#[tokio::test]
async fn file_names_stored_before_the_upload_limits_are_cleaned_once() {
    let path = crate::db::temp_db_path("file_name_upgrade");
    let db = open(path.to_str()).await.expect("open");
    let long = format!("{}\u{202e}gnp.exe", "a".repeat(300));
    for (name, kind) in [
        (long.as_str(), "server"),
        ("evil\u{202e}gnp.exe", "server"),
        ("fine.txt", "server"),
        (long.as_str(), "p2p"),
    ] {
        sqlx::query("INSERT INTO messages(channel_id, author, content, media_id, media_filename, media_kind, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'alice', '', 'm', $1, $2, 1)")
            .bind(name)
            .bind(kind)
            .execute(&db)
            .await
            .expect("message");
    }
    sqlx::query("UPDATE settings SET value = '16' WHERE key = 'schema_version'")
        .execute(&db)
        .await
        .expect("old version");
    close(&db).await;
    reopen_twice(path.to_str(), async |db: Db| {
        let names: Vec<String> =
            sqlx::query_scalar("SELECT media_filename FROM messages ORDER BY id")
                .fetch_all(&db)
                .await
                .expect("names");
        assert_eq!(names[0].len(), 255);
        assert_eq!(names[0], format!("{}.exe", "a".repeat(251)));
        assert_eq!(names[1], "evilgnp.exe");
        assert_eq!(names[2], "fine.txt");
        assert_eq!(names[3], long, "P2P names stay as sent");
    })
    .await;
}

async fn old_report_perms(db: &Db) {
    for stmt in [
        "UPDATE settings SET value = '17' WHERE key = 'schema_version'",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'all', 1, 511, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'zero', 1, 0, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'kick', 1, 4, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'chan', 1, 1, 1)",
        "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'plain', 0, 511, 1)",
        "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'mod', '#ffffff', 4)",
        "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'chanrole', '#ffffff', 1)",
        "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'settingsrole', '#ffffff', 8)",
        "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'rolesadmin', '#ffffff', 16)",
        "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'full', '#ffffff', 511)",
        "INSERT INTO messages(channel_id, author, content, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'all', 'old', 7)",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
}

async fn upgraded_report_perms(db: &Db, mod_perms: i64) {
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM messages WHERE author = 'all' AND content = 'old' AND created_at = 7").await,
        1
    );
    for (name, perms) in [
        ("all", ALL_PERMS | CREATE_RIGHTS),
        ("zero", 0),
        ("kick", 516 | RESET_PROFILES | BAN_RIGHTS),
        ("chan", 1 | Perm::BypassSlowmode as i64 | APP_RIGHTS),
        ("plain", 511),
    ] {
        assert_eq!(
            count(
                db,
                &format!("SELECT perms FROM members WHERE username = '{name}'")
            )
            .await,
            perms,
            "{name}"
        );
    }
    for (name, perms) in [
        ("mod", mod_perms),
        ("chanrole", 1 | Perm::BypassSlowmode as i64 | APP_RIGHTS),
        ("full", ALL_PERMS | CREATE_RIGHTS),
        (
            "settingsrole",
            8 | 4096 | 8192 | CREATE_RIGHTS | AUTOMATION_RIGHTS,
        ),
        ("rolesadmin", 16 | 16384 | 32768),
    ] {
        assert_eq!(
            count(
                db,
                &format!("SELECT perms FROM roles WHERE name = '{name}'")
            )
            .await,
            perms,
            "{name}"
        );
    }
    assert_eq!(
        count(
            db,
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
        )
        .await,
        SCHEMA_VERSION
    );
}

async fn report_perms_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_report_perms(&db).await;
    close(&db).await;
    reopen_twice(Some(url), async |db: Db| {
        upgraded_report_perms(&db, 516 | RESET_PROFILES | BAN_RIGHTS).await;
    })
    .await;
    let db = open(Some(url)).await.expect("open");
    sqlx::query("UPDATE roles SET perms = 4 WHERE name = 'mod'")
        .execute(&db)
        .await
        .expect("taken away by hand");
    close(&db).await;
    let db = open(Some(url)).await.expect("restart");
    upgraded_report_perms(&db, 4).await;
    close(&db).await;
}

#[tokio::test]
async fn manage_reports_is_granted_on_upgrade() {
    let path = crate::db::temp_db_path("reports_perm_upgrade");
    report_perms_upgrade(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("reports_perm").await {
        report_perms_upgrade(&pg.url).await;
        drop(pg);
    }
}

async fn old_recovery_db(db: &Db) {
    for stmt in [
        "DROP INDEX idx_recovery_challenges_expires",
        "DROP TABLE recovery_challenges",
        "ALTER TABLE users DROP COLUMN recovery_pub",
        "ALTER TABLE users DROP COLUMN recovery_set_at",
        "UPDATE settings SET value = '18' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'old-hash', 'text', 'identicon', 7)",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
}

async fn upgraded_recovery_db(db: &Db, key: Option<&str>) {
    let row = sqlx::query("SELECT password_hash, created_at, recovery_pub, recovery_set_at FROM users WHERE username = 'alice'")
        .fetch_one(db)
        .await
        .expect("alice");
    let kept: (String, i64, Option<String>, Option<i64>) = (
        row.try_get(0).expect("password_hash"),
        row.try_get(1).expect("created_at"),
        row.try_get(2).expect("recovery_pub"),
        row.try_get(3).expect("recovery_set_at"),
    );
    assert_eq!(
        kept,
        (
            "old-hash".to_string(),
            7,
            key.map(str::to_string),
            key.map(|_| 9)
        )
    );
    let user = get_user(db, "alice").await.expect("load").expect("alice");
    assert_eq!(
        (user.recovery_pub.as_deref(), user.recovery_set_at),
        (key, key.map(|_| 9))
    );
    let index = match is_sqlite(db) {
        true => {
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_recovery_challenges_expires'"
        }
        false => {
            "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = 'idx_recovery_challenges_expires'"
        }
    };
    assert_eq!(count(db, index).await, 1);
    sqlx::query(
        "INSERT INTO recovery_challenges(nonce, username, expires_at) VALUES('n1', 'alice', 9)",
    )
    .execute(db)
    .await
    .expect("new table");
    sqlx::query("DELETE FROM recovery_challenges")
        .execute(db)
        .await
        .expect("clear");
    assert_eq!(
        count(
            db,
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
        )
        .await,
        SCHEMA_VERSION
    );
}

async fn recovery_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_recovery_db(&db).await;
    close(&db).await;
    reopen_twice(Some(url), async |db: Db| {
        upgraded_recovery_db(&db, None).await;
    })
    .await;
    let db = open(Some(url)).await.expect("open");
    sqlx::query(
        "UPDATE users SET recovery_pub = 'key', recovery_set_at = 9 WHERE username = 'alice'",
    )
    .execute(&db)
    .await
    .expect("set a key");
    close(&db).await;
    let db = open(Some(url)).await.expect("restart");
    upgraded_recovery_db(&db, Some("key")).await;
    close(&db).await;
}

#[tokio::test]
async fn recovery_columns_are_added_to_an_old_database() {
    let path = crate::db::temp_db_path("recovery_upgrade");
    recovery_upgrade(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("recovery_upgrade").await {
        recovery_upgrade(&pg.url).await;
        drop(pg);
    }
}

async fn old_instance_audit_db(db: &Db) {
    for stmt in [
        "DROP INDEX idx_instance_audit_actor",
        "DROP INDEX idx_instance_audit_target",
        "DROP TABLE instance_audit",
        "UPDATE settings SET value = '19' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, recovery_pub, recovery_set_at) VALUES('alice', 'Alice', 'old-hash', 'text', 'identicon', 7, 'key', 9)",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('bob', 'Bob', 'bob-hash', 'words', 'identicon', 8)",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
}

async fn upgraded_instance_audit_db(db: &Db, rows: i64) {
    let users = sqlx::query("SELECT username, display_name, password_hash, password_kind, created_at, recovery_pub, recovery_set_at FROM users WHERE username IN ('alice', 'bob') ORDER BY username")
        .fetch_all(db)
        .await
        .expect("users");
    type Kept = (
        String,
        String,
        String,
        String,
        i64,
        Option<String>,
        Option<i64>,
    );
    let kept: Vec<Kept> = users
        .iter()
        .map(|r| {
            (
                r.try_get(0).expect("username"),
                r.try_get(1).expect("display_name"),
                r.try_get(2).expect("password_hash"),
                r.try_get(3).expect("password_kind"),
                r.try_get(4).expect("created_at"),
                r.try_get(5).expect("recovery_pub"),
                r.try_get(6).expect("recovery_set_at"),
            )
        })
        .collect();
    let s = |v: &str| v.to_string();
    assert_eq!(
        kept,
        vec![
            (
                s("alice"),
                s("Alice"),
                s("old-hash"),
                s("text"),
                7,
                Some(s("key")),
                Some(9)
            ),
            (s("bob"), s("Bob"), s("bob-hash"), s("words"), 8, None, None),
        ]
    );
    for index in ["idx_instance_audit_actor", "idx_instance_audit_target"] {
        let sql = match is_sqlite(db) {
            true => format!(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = '{index}'"
            ),
            false => format!(
                "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = '{index}'"
            ),
        };
        assert_eq!(count(db, &sql).await, 1, "{index}");
    }
    assert_eq!(count(db, "SELECT COUNT(*) FROM instance_audit").await, rows);
    crate::api::instance_audit::record(
        db,
        "alice",
        "test.action",
        Some("bob"),
        serde_json::json!({"k": 1}),
    )
    .await
    .expect("new table");
    let row = sqlx::query(
        "SELECT actor, action, target, detail FROM instance_audit ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(db)
    .await
    .expect("row");
    let got: (Option<String>, String, Option<String>, String) = (
        row.try_get(0).expect("actor"),
        row.try_get(1).expect("action"),
        row.try_get(2).expect("target"),
        row.try_get(3).expect("detail"),
    );
    assert_eq!(
        got,
        (
            Some(s("alice")),
            s("test.action"),
            Some(s("bob")),
            s("{\"k\":1}")
        )
    );
    assert_eq!(
        count(
            db,
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
        )
        .await,
        SCHEMA_VERSION
    );
}

async fn instance_audit_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_instance_audit_db(&db).await;
    close(&db).await;
    for run in 0..2 {
        let db = open(Some(url)).await.expect("upgrade");
        upgraded_instance_audit_db(&db, run).await;
        close(&db).await;
    }
}

#[tokio::test]
async fn instance_audit_is_added_to_an_old_database() {
    const { assert!(SCHEMA_VERSION >= 20) };
    let path = crate::db::temp_db_path("instance_audit_upgrade");
    instance_audit_upgrade(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("instance_audit_upgrade").await {
        instance_audit_upgrade(&pg.url).await;
        drop(pg);
    }
}

const OLD_USER: &str = "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES";

async fn old_username_keys_db(db: &Db) {
    for stmt in [
        "DROP INDEX idx_users_username_key".to_string(),
        "DROP INDEX idx_users_username_key_alt".to_string(),
        "ALTER TABLE users DROP COLUMN username_key".to_string(),
        "ALTER TABLE users DROP COLUMN username_key_alt".to_string(),
        "UPDATE settings SET value = '22' WHERE key = 'schema_version'".to_string(),
        format!("{OLD_USER}('alice', 'Alice', 'a-hash', 'text', 'identicon', 7)"),
        format!("{OLD_USER}('carol', 'alice', 'c-hash', 'words', 'identicon', 8)"),
        format!("{OLD_USER}('b\u{43e}b', 'B\u{43e}b', 'b-hash', 'text', 'identicon', 9)"),
        format!("{OLD_USER}('\u{2110}an', '\u{2110}an', 'i-hash', 'text', 'identicon', 10)"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
}

async fn upgraded_username_keys_db(db: &Db) {
    let users = sqlx::query("SELECT username, display_name, password_hash, password_kind, created_at, username_key, username_key_alt FROM users WHERE created_at BETWEEN 7 AND 10 ORDER BY created_at")
        .fetch_all(db)
        .await
        .expect("users");
    type Kept = (
        String,
        String,
        String,
        String,
        i64,
        Option<String>,
        Option<String>,
    );
    let kept: Vec<Kept> = users
        .iter()
        .map(|r| {
            (
                r.try_get(0).expect("username"),
                r.try_get(1).expect("display_name"),
                r.try_get(2).expect("password_hash"),
                r.try_get(3).expect("password_kind"),
                r.try_get(4).expect("created_at"),
                r.try_get(5).expect("username_key"),
                r.try_get(6).expect("username_key_alt"),
            )
        })
        .collect();
    let s = |v: &str| v.to_string();
    assert_eq!(
        kept,
        vec![
            (
                s("alice"),
                s("Alice"),
                s("a-hash"),
                s("text"),
                7,
                Some(s("alice")),
                None
            ),
            (
                s("carol"),
                s("alice"),
                s("c-hash"),
                s("words"),
                8,
                Some(s("carol")),
                None
            ),
            (
                s("b\u{43e}b"),
                s("B\u{43e}b"),
                s("b-hash"),
                s("text"),
                9,
                Some(s("bob")),
                None
            ),
            (
                s("\u{2110}an"),
                s("\u{2110}an"),
                s("i-hash"),
                s("text"),
                10,
                Some(s("ian")),
                Some(s("lan"))
            ),
        ]
    );
    let carol = get_user(db, "carol").await.expect("load").expect("carol");
    assert_eq!(carol.display_name, "alice", "a name from before the rule");
    for index in ["idx_users_username_key", "idx_users_username_key_alt"] {
        let sql = match is_sqlite(db) {
            true => format!(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = '{index}'"
            ),
            false => format!(
                "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = '{index}'"
            ),
        };
        assert_eq!(count(db, &sql).await, 1, "{index}");
    }
    for (name, me, taken) in [
        ("Alice", "carol", true),
        ("Bob", "carol", true),
        ("Ian", "carol", true),
        ("lan", "carol", true),
        ("alice", "alice", false),
        ("Erin", "carol", false),
    ] {
        assert_eq!(
            crate::api::names::passes_for_another(db, name, me)
                .await
                .expect("lookup"),
            taken,
            "{name} for {me}"
        );
    }
    assert_eq!(
        count(
            db,
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
        )
        .await,
        SCHEMA_VERSION
    );
}

async fn username_keys_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_username_keys_db(&db).await;
    close(&db).await;
    reopen_twice(Some(url), async |db: Db| {
        upgraded_username_keys_db(&db).await;
    })
    .await;
    let db = open(Some(url)).await.expect("open");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "{OLD_USER}('dave', 'Dave', 'd-hash', 'text', 'identicon', 11)"
    )))
    .execute(&db)
    .await
    .expect("an account written without keys");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM users WHERE username = 'dave' AND username_key IS NULL AND username_key_alt IS NULL"
        )
        .await,
        1
    );
    close(&db).await;
    let db = open(Some(url)).await.expect("restart");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM users WHERE username = 'dave' AND username_key = 'dave' AND username_key_alt IS NULL"
        )
        .await,
        1
    );
    upgraded_username_keys_db(&db).await;
    // Keys made by the current rule are left alone; keys of another version are made again.
    let stale = "UPDATE users SET username_key = 'stale', username_key_alt = 'stale' WHERE username = 'dave'";
    let kept = "SELECT COUNT(*) FROM users WHERE username = 'dave' AND username_key = 'stale' AND username_key_alt = 'stale'";
    let made = "SELECT COUNT(*) FROM users WHERE username = 'dave' AND username_key = 'dave' AND username_key_alt IS NULL";
    let version = format!(
        "SELECT COUNT(*) FROM settings WHERE key = 'username_key_version' AND value = '{}'",
        crate::api::names::KEY_VERSION
    );
    assert_eq!(count(&db, &version).await, 1);
    sqlx::query(stale).execute(&db).await.expect("stale keys");
    close(&db).await;
    let db = open(Some(url)).await.expect("same version");
    assert_eq!(count(&db, kept).await, 1);
    sqlx::query("UPDATE settings SET value = '0' WHERE key = 'username_key_version'")
        .execute(&db)
        .await
        .expect("an older version");
    close(&db).await;
    let db = open(Some(url)).await.expect("another version");
    assert_eq!((count(&db, made).await, count(&db, &version).await), (1, 1));
    upgraded_username_keys_db(&db).await;
    // Keys of version 1 hold hidden characters.
    sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key) VALUES('zed\u{200b}', 'Zed', 'z-hash', 'text', 'identicon', 12, 'zed\u{200b}')")
        .execute(&db)
        .await
        .expect("an account keyed by version 1");
    sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key) VALUES('kay\u{1d159}', 'Kay', 'k-hash', 'text', 'identicon', 13, 'kay\u{1d159}')")
        .execute(&db)
        .await
        .expect("a blank symbol kept by version 1");
    sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key, username_key_alt) VALUES('\u{ab87}ia', 'Mia', 'm-hash', 'text', 'identicon', 14, 'mia', '\u{28d}ia')")
        .execute(&db)
        .await
        .expect("a key of version 1 that is not its own key");
    sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key) VALUES('\u{3b2}en', '\u{392}en', 'b-hash', 'text', 'identicon', 15, 'ssen')")
        .execute(&db)
        .await
        .expect("a Greek capital Beta, keyed by version 1 in lower case");
    sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key) VALUES('tia', 'TIA', 't-hash', 'text', 'identicon', 16, 'tia')")
        .execute(&db)
        .await
        .expect("a capital I, keyed by version 1 in lower case");
    sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key, username_key_alt) VALUES('d\u{ab74}n', 'D\u{13a4}N', 'd-hash', 'text', 'identicon', 17, 'do''n', 'don')")
        .execute(&db)
        .await
        .expect("a Cherokee capital, keyed by version 1 in lower case");
    sqlx::query("UPDATE settings SET value = '1' WHERE key = 'username_key_version'")
        .execute(&db)
        .await
        .expect("version 1");
    for name in ["Zed", "Mia", "\u{39c}IA", "Ben", "tla"] {
        assert!(
            !crate::api::names::passes_for_another(&db, name, "carol")
                .await
                .expect("lookup"),
            "{name}"
        );
    }
    close(&db).await;
    let db = open(Some(url)).await.expect("version 1 keys");
    assert_eq!(
        (
            count(&db, "SELECT COUNT(*) FROM users WHERE username = 'zed\u{200b}' AND username_key = 'zed' AND username_key_alt IS NULL").await,
            count(&db, "SELECT COUNT(*) FROM users WHERE username = 'kay\u{1d159}' AND username_key = 'kay' AND username_key_alt IS NULL").await,
            count(&db, "SELECT COUNT(*) FROM users WHERE username = '\u{ab87}ia' AND username_key = 'rnia' AND username_key_alt = '\u{28d}ia'").await,
            count(&db, &version).await
        ),
        (1, 1, 1, 1)
    );
    let capitals = "SELECT COUNT(*) FROM users WHERE username IN ('\u{3b2}en', 'tia') AND username_key_alt IN ('ben', 'tla')";
    assert_eq!(count(&db, capitals).await, 2, "keyed by the name as shown");
    let small = "SELECT COUNT(*) FROM users WHERE username = 'd\u{ab74}n' AND username_key = 'do''n' AND username_key_alt = 'don'";
    assert_eq!(count(&db, small).await, 1, "and by its lower case");
    for name in ["Zed", "Mia", "\u{39c}IA", "Ben", "tla", "Don"] {
        assert!(
            crate::api::names::passes_for_another(&db, name, "carol")
                .await
                .expect("lookup"),
            "{name}: its visible spelling"
        );
    }
    upgraded_username_keys_db(&db).await;
    // Keys of version 2 read a long s as s and a lunate sigma as a sigma.
    sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key) VALUES('\u{17f}red', '\u{17f}red', 'f-hash', 'text', 'identicon', 18, 'sred')")
        .execute(&db)
        .await
        .expect("a long s, keyed by version 2");
    sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key, username_key_alt) VALUES('\u{3f2}hris', '\u{3f9}hris', 'c-hash', 'text', 'identicon', 19, 'ohris', '\u{283}hris')")
        .execute(&db)
        .await
        .expect("a lunate sigma, keyed by version 2");
    sqlx::query("UPDATE settings SET value = '2' WHERE key = 'username_key_version'")
        .execute(&db)
        .await
        .expect("version 2");
    close(&db).await;
    let db = open(Some(url)).await.expect("version 2 keys");
    assert_eq!(
        (
            count(&db, "SELECT COUNT(*) FROM users WHERE username = '\u{17f}red' AND username_key = 'fred' AND username_key_alt IS NULL").await,
            count(&db, "SELECT COUNT(*) FROM users WHERE username = '\u{3f2}hris' AND username_key = 'chris' AND username_key_alt IS NULL").await,
            count(&db, &version).await
        ),
        (1, 1, 1),
        "a long s is an f, a lunate sigma a c"
    );
    for (name, alike) in [
        ("Fred", true),
        ("Chris", true),
        ("sred", false),
        ("ohris", false),
    ] {
        assert_eq!(
            crate::api::names::passes_for_another(&db, name, "carol")
                .await
                .expect("lookup"),
            alike,
            "{name}"
        );
    }
    let fred = get_user(&db, "\u{17f}red")
        .await
        .expect("load")
        .expect("a long s");
    assert_eq!(fred.password_hash, "f-hash", "the account stays as it is");
    upgraded_username_keys_db(&db).await;
    close(&db).await;
}

#[tokio::test]
async fn username_keys_are_added_to_an_old_database() {
    const { assert!(SCHEMA_VERSION >= 23) };
    const { assert!(crate::api::names::KEY_VERSION >= 3) };
    let path = crate::db::temp_db_path("username_keys_upgrade");
    username_keys_upgrade(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("username_keys_upgrade").await {
        username_keys_upgrade(&pg.url).await;
        drop(pg);
    }
}

async fn old_banned_keys_db(db: &Db) {
    for stmt in [
        "DROP INDEX idx_banned_usernames_username_key".to_string(),
        "DROP INDEX idx_banned_usernames_username_key_alt".to_string(),
        "ALTER TABLE banned_usernames DROP COLUMN username_key".to_string(),
        "ALTER TABLE banned_usernames DROP COLUMN username_key_alt".to_string(),
        "UPDATE settings SET value = '32' WHERE key = 'schema_version'".to_string(),
        "UPDATE settings SET value = '1' WHERE key = 'username_key_version'".to_string(),
        "INSERT INTO servers(name, display_name, creator, member_count, created_at, members_visible) VALUES('club', 'Club', 'mallory', 0, 7, 0)".to_string(),
        "INSERT INTO banned_usernames(username) VALUES('eve')".to_string(),
        "INSERT INTO banned_usernames(username) VALUES('m\u{430}llory')".to_string(),
        "INSERT INTO banned_usernames(username) VALUES('\u{2110}an')".to_string(),
        "INSERT INTO banned_usernames(username) VALUES('\u{432}ic')".to_string(),
        "INSERT INTO banned_usernames(username) VALUES('\u{ab81}ose')".to_string(),
        format!("{OLD_USER}('mallory', 'Mallory', 'm-hash', 'text', 'identicon', 7)"),
        format!("{OLD_USER}('\u{432}ic', '\u{412}ic', '!purging', 'text', 'identicon', 8)"),
        format!("{OLD_USER}('\u{ab81}ose', '\u{13b1}ose', '!purging', 'text', 'identicon', 9)"),
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key, username_key_alt) VALUES('d\u{ab74}n', 'D\u{13a4}N', 'd-hash', 'text', 'identicon', 10, 'do''n', 'don')".to_string(),
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key, username_key_alt) VALUES('\u{ab74}livia', '\u{13a4}lIvia', 'o-hash', 'text', 'identicon', 11, 'o''livia', 'olivia')".to_string(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
}

async fn banned_keys(db: &Db) -> Vec<(String, Option<String>, Option<String>)> {
    let mut rows: Vec<_> =
        sqlx::query("SELECT username, username_key, username_key_alt FROM banned_usernames")
            .fetch_all(db)
            .await
            .expect("banned names")
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("username"),
                    r.try_get(1).expect("username_key"),
                    r.try_get(2).expect("username_key_alt"),
                )
            })
            .collect();
    rows.sort();
    rows
}

async fn upgraded_banned_keys_db(db: &Db, extra: &[&str]) {
    let old = [
        "eve",
        "m\u{430}llory",
        "\u{2110}an",
        "\u{432}ic",
        "\u{ab81}ose",
    ];
    let mut want: Vec<_> = old
        .iter()
        .chain(extra)
        .map(|name| {
            let shown = match *name {
                "\u{432}ic" => "\u{412}ic",
                "\u{ab81}ose" => "\u{13b1}ose",
                name => name,
            };
            let (key, alt) = crate::api::names::username_keys(name, shown);
            (name.to_string(), Some(key), alt)
        })
        .collect();
    want.sort();
    assert_eq!(banned_keys(db).await, want);
    let s = |v: &str| Some(v.to_string());
    assert_eq!(
        (want[0].1.clone(), want[0].2.clone()),
        (s("eve"), None),
        "{want:?}"
    );
    assert_eq!(
        want.iter()
            .find(|(name, _, _)| name == "\u{2110}an")
            .map(|(_, key, alt)| (key.clone(), alt.clone())),
        Some((s("ian"), s("lan")))
    );
    assert_eq!(
        want.iter()
            .find(|(name, _, _)| name == "\u{ab81}ose")
            .and_then(|(_, _, alt)| alt.clone()),
        s("rose"),
        "the lower case of a Cherokee capital"
    );
    let mallory = get_user(db, "mallory")
        .await
        .expect("load")
        .expect("mallory");
    assert_eq!(
        (
            mallory.display_name.as_str(),
            mallory.password_hash.as_str()
        ),
        ("Mallory", "m-hash"),
        "an account that passes for a banned name stays as it is"
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM users WHERE username = 'd\u{ab74}n' AND username_key = 'do''n' AND username_key_alt = 'don'"
        )
        .await,
        1,
        "an account typed with a Cherokee capital keeps the look of its lower case"
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM servers WHERE name = 'club' AND members_visible = 0"
        )
        .await,
        1,
        "a server keeps its member privacy"
    );
    let olivia = get_user(db, "\u{ab74}livia")
        .await
        .expect("load")
        .expect("an account with three looks");
    assert_eq!(
        (olivia.display_name.as_str(), olivia.password_hash.as_str()),
        ("\u{13a4}lIvia", "o-hash"),
        "an account with three looks stays as it is"
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM users WHERE username = '\u{ab74}livia' AND username_key = 'o''livia' AND username_key_alt = 'o''llvia'"
        )
        .await,
        1,
        "an account with three looks keeps its key and its look as shown"
    );
    let shown = crate::api::names::sign_in_account(db, "\u{13a4}lIvia")
        .await
        .expect("load")
        .map(|user| user.username);
    assert_eq!(
        shown.as_deref(),
        Some("\u{ab74}livia"),
        "an account with three looks signs in by the name as shown"
    );
    for index in [
        "idx_banned_usernames_username_key",
        "idx_banned_usernames_username_key_alt",
    ] {
        let sql = match is_sqlite(db) {
            true => format!(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = '{index}'"
            ),
            false => format!(
                "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = '{index}'"
            ),
        };
        assert_eq!(count(db, &sql).await, 1, "{index}");
    }
    use crate::api::names::{Refusal, refusal};
    let mut conn = db.acquire().await.expect("connection");
    for (name, answer) in [
        ("EVE", Some(Refusal::Banned)),
        ("\u{435}ve", Some(Refusal::Banned)),
        ("Ian", Some(Refusal::Banned)),
        ("lan", Some(Refusal::Banned)),
        ("MALLORY", Some(Refusal::Banned)),
        ("Mall0ry", Some(Refusal::Banned)),
        ("Bic", Some(Refusal::Banned)),
        ("rose", Some(Refusal::Banned)),
        ("ROSE", Some(Refusal::Banned)),
        ("Don", Some(Refusal::Taken)),
        ("Evan", None),
    ] {
        assert_eq!(
            refusal(&mut conn, &name.to_lowercase(), name)
                .await
                .expect("lookup"),
            answer,
            "{name}"
        );
    }
    drop(conn);
    assert_eq!(
        count(
            db,
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
        )
        .await,
        SCHEMA_VERSION
    );
}

async fn banned_keys_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_banned_keys_db(&db).await;
    close(&db).await;
    reopen_twice(Some(url), async |db: Db| {
        upgraded_banned_keys_db(&db, &[]).await;
    })
    .await;
    let db = open(Some(url)).await.expect("open");
    sqlx::query("INSERT INTO banned_usernames(username) VALUES('trent')")
        .execute(&db)
        .await
        .expect("a name banned without keys");
    sqlx::query("UPDATE banned_usernames SET username_key = 'stale', username_key_alt = 'stale' WHERE username = 'eve'")
        .execute(&db)
        .await
        .expect("keys of another version");
    sqlx::query("UPDATE settings SET value = '0' WHERE key = 'username_key_version'")
        .execute(&db)
        .await
        .expect("an older version");
    close(&db).await;
    let db = open(Some(url)).await.expect("restart");
    upgraded_banned_keys_db(&db, &["trent"]).await;
    sqlx::query(
        "INSERT INTO banned_usernames(username, username_key) VALUES('ned\u{200b}', 'ned\u{200b}')",
    )
    .execute(&db)
    .await
    .expect("a name keyed by version 1");
    sqlx::query("UPDATE settings SET value = '1' WHERE key = 'username_key_version'")
        .execute(&db)
        .await
        .expect("version 1");
    close(&db).await;
    let db = open(Some(url)).await.expect("version 1 keys");
    upgraded_banned_keys_db(&db, &["trent", "ned\u{200b}"]).await;
    let mut conn = db.acquire().await.expect("connection");
    assert_eq!(
        crate::api::names::refusal(&mut conn, "ned", "Ned")
            .await
            .expect("lookup"),
        Some(crate::api::names::Refusal::Banned),
        "the visible spelling of a banned name"
    );
    drop(conn);
    sqlx::query("INSERT INTO banned_usernames(username, username_key) VALUES('\u{17f}ue', 'sue')")
        .execute(&db)
        .await
        .expect("a long s, keyed by version 2");
    sqlx::query("UPDATE settings SET value = '2' WHERE key = 'username_key_version'")
        .execute(&db)
        .await
        .expect("version 2");
    close(&db).await;
    let db = open(Some(url)).await.expect("version 2 keys");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM banned_usernames WHERE username = '\u{17f}ue' AND username_key = 'fue' AND username_key_alt IS NULL"
        )
        .await,
        1,
        "a long s is an f"
    );
    upgraded_banned_keys_db(&db, &["trent", "ned\u{200b}", "\u{17f}ue"]).await;
    let mut conn = db.acquire().await.expect("connection");
    for (name, answer) in [
        ("FUE", Some(crate::api::names::Refusal::Banned)),
        ("Sue", None),
    ] {
        assert_eq!(
            crate::api::names::refusal(&mut conn, &name.to_lowercase(), name)
                .await
                .expect("lookup"),
            answer,
            "{name}"
        );
    }
    drop(conn);
    close(&db).await;
}

#[tokio::test]
async fn banned_name_keys_are_added_to_an_old_database() {
    const { assert!(SCHEMA_VERSION >= 33) };
    let path = crate::db::temp_db_path("banned_keys_upgrade");
    banned_keys_upgrade(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("banned_keys_upgrade").await {
        banned_keys_upgrade(&pg.url).await;
        drop(pg);
    }
}

async fn old_p2p_backups_db(db: &Db) {
    for stmt in [
        "DROP INDEX idx_p2p_backups_updated".to_string(),
        "DROP TABLE p2p_backups".to_string(),
        "DROP TABLE p2p_backup_seq".to_string(),
        "UPDATE settings SET value = '27' WHERE key = 'schema_version'".to_string(),
        format!("{OLD_USER}('alice', 'Alice', 'a-hash', 'text', 'identicon', 7)"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
}

async fn upgraded_p2p_backups_db(db: &Db, round: i64) {
    let alice = sqlx::query("SELECT username, display_name, password_hash, password_kind, created_at, recovery_pub FROM users WHERE username = 'alice'")
        .fetch_one(db)
        .await
        .expect("alice");
    let kept: (String, String, String, String, i64, Option<String>) = (
        alice.try_get(0).expect("username"),
        alice.try_get(1).expect("display_name"),
        alice.try_get(2).expect("password_hash"),
        alice.try_get(3).expect("password_kind"),
        alice.try_get(4).expect("created_at"),
        alice.try_get(5).expect("recovery_pub"),
    );
    let s = |v: &str| v.to_string();
    assert_eq!(
        kept,
        (s("alice"), s("Alice"), s("a-hash"), s("text"), 7, None)
    );
    let index = match is_sqlite(db) {
        true => {
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_p2p_backups_updated'"
        }
        false => {
            "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = 'idx_p2p_backups_updated'"
        }
    };
    assert_eq!(count(db, index).await, 1);
    for table in ["p2p_backups", "p2p_backup_seq"] {
        assert_eq!(
            count(db, &format!("SELECT COUNT(*) FROM {table}")).await,
            round,
            "{table}"
        );
    }
    let version = round + 1;
    sqlx::query("INSERT INTO p2p_backups(username, ik, version, size, updated_at, data) VALUES('alice', 'k', $1, 3, $2, $3)")
        .bind(version)
        .bind(100 + version)
        .bind(vec![0u8, 255, version as u8])
        .execute(db)
        .await
        .expect("a version");
    sqlx::query("INSERT INTO p2p_backup_seq(username, ik, latest) VALUES('alice', 'k', $1) ON CONFLICT(username, ik) DO UPDATE SET latest = excluded.latest")
        .bind(version)
        .execute(db)
        .await
        .expect("its number");
    let row = sqlx::query("SELECT b.data, b.size, b.updated_at, s.latest FROM p2p_backups b JOIN p2p_backup_seq s ON s.username = b.username AND s.ik = b.ik WHERE b.version = $1")
        .bind(version)
        .fetch_one(db)
        .await
        .expect("stored");
    let got: (Vec<u8>, i64, i64, i64) = (
        row.try_get(0).expect("data"),
        row.try_get(1).expect("size"),
        row.try_get(2).expect("updated_at"),
        row.try_get(3).expect("latest"),
    );
    assert_eq!(
        got,
        (vec![0, 255, version as u8], 3, 100 + version, version)
    );
    assert_eq!(
        count(
            db,
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
        )
        .await,
        SCHEMA_VERSION
    );
}

async fn p2p_backups_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_p2p_backups_db(&db).await;
    close(&db).await;
    for round in 0..2 {
        let db = open(Some(url)).await.expect("upgrade");
        upgraded_p2p_backups_db(&db, round).await;
        close(&db).await;
    }
}

#[tokio::test]
async fn p2p_backups_tables_are_added_to_an_old_database() {
    const { assert!(SCHEMA_VERSION >= 28) };
    let path = crate::db::temp_db_path("p2p_backups_upgrade");
    p2p_backups_upgrade(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("p2p_backups_upgrade").await {
        p2p_backups_upgrade(&pg.url).await;
        drop(pg);
    }
}

async fn old_p2p_identities_db(db: &Db) {
    for stmt in [
        "DROP TABLE p2p_identities".to_string(),
        "UPDATE settings SET value = '30' WHERE key = 'schema_version'".to_string(),
        format!("{OLD_USER}('alice', 'Alice', 'a-hash', 'text', 'identicon', 7)"),
        "INSERT INTO p2p_backups(username, ik, version, size, updated_at, data) VALUES('alice', 'k', 1, 3, 101, 'abc')".to_string(),
        "INSERT INTO p2p_backup_seq(username, ik, latest) VALUES('alice', 'k', 1)".to_string(),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
}

async fn upgraded_p2p_identities_db(db: &Db, round: i64) {
    let alice = sqlx::query("SELECT u.display_name, u.password_hash, u.created_at, b.size, b.updated_at, s.latest FROM users u JOIN p2p_backups b ON b.username = u.username JOIN p2p_backup_seq s ON s.username = u.username AND s.ik = b.ik WHERE u.username = 'alice'")
        .fetch_one(db)
        .await
        .expect("alice");
    let kept: (String, String, i64, i64, i64, i64) = (
        alice.try_get(0).expect("display_name"),
        alice.try_get(1).expect("password_hash"),
        alice.try_get(2).expect("created_at"),
        alice.try_get(3).expect("size"),
        alice.try_get(4).expect("updated_at"),
        alice.try_get(5).expect("latest"),
    );
    assert_eq!(
        kept,
        ("Alice".to_string(), "a-hash".to_string(), 7, 3, 101, 1)
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM p2p_identities").await,
        round
    );
    let ik = format!("k{round}");
    let record = format!(r#"{{"cr":{{"n":0}},"chain":[{round}]}}"#);
    sqlx::query(
        "INSERT INTO p2p_identities(username, ik, record, updated_at) VALUES('alice', $1, $2, $3)",
    )
    .bind(&ik)
    .bind(&record)
    .bind(200 + round)
    .execute(db)
    .await
    .expect("a record");
    let again = sqlx::query(
        "INSERT INTO p2p_identities(username, ik, record, updated_at) VALUES('alice', $1, 'x', 1)",
    )
    .bind(&ik)
    .execute(db)
    .await;
    assert!(again.is_err(), "one record per account and identity");
    let row = sqlx::query(
        "SELECT record, updated_at FROM p2p_identities WHERE username = 'alice' AND ik = $1",
    )
    .bind(&ik)
    .fetch_one(db)
    .await
    .expect("stored");
    let got: (String, i64) = (
        row.try_get(0).expect("record"),
        row.try_get(1).expect("updated_at"),
    );
    assert_eq!(got, (record, 200 + round));
    assert_eq!(
        count(
            db,
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
        )
        .await,
        SCHEMA_VERSION
    );
}

async fn p2p_identities_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_p2p_identities_db(&db).await;
    close(&db).await;
    for round in 0..2 {
        let db = open(Some(url)).await.expect("upgrade");
        upgraded_p2p_identities_db(&db, round).await;
        close(&db).await;
    }
}

#[tokio::test]
async fn the_p2p_identities_table_is_added_to_an_old_database() {
    const { assert!(SCHEMA_VERSION >= 31) };
    let path = crate::db::temp_db_path("p2p_identities_upgrade");
    p2p_identities_upgrade(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("p2p_identities_upgrade").await {
        p2p_identities_upgrade(&pg.url).await;
        drop(pg);
    }
}

#[tokio::test]
async fn open_with_uses_the_configured_options() {
    let path = temp_db_path("open_with");
    let opts = DbOptions {
        limits: crate::limits::Limits {
            database_read_connections: Some(3),
            ..Default::default()
        },
        pepper: Some(crate::secret::Secret::new("configured".into())),
        config_file: Default::default(),
        sso: Default::default(),
        ring: None,
        signing_key_set: false,
        controls: Some(
            ControlSeeds::of(&[
                ("GUESTS_ENABLED", " Off "),
                ("P2P_ATTACHMENTS", "off"),
                ("OUTGOING_WEBHOOKS", "on"),
            ])
            .expect("controls"),
        ),
        light_commits: LightCommits::Sync,
        web_only: false,
    };
    let db = open_with(path.to_str(), &opts).await.expect("open");
    assert_eq!(pepper(&db).await.expect("pepper"), b"configured");
    assert_eq!(reader(&db).options().get_max_connections(), 3);
    for (key, on) in [
        ("guests_enabled", false),
        ("p2p_attachments", false),
        ("outgoing_webhooks", true),
    ] {
        assert_eq!(setting_on(&db, key).await.expect(key), on, "{key}");
    }
    let stored: String = sqlx::query("SELECT value FROM settings WHERE key = 'password_pepper'")
        .fetch_one(&db)
        .await
        .expect("stored pepper")
        .try_get(0)
        .expect("value");
    assert_ne!(stored, "configured");
    close(&db).await;
    let db = open(path.to_str()).await.expect("reopen");
    assert_eq!(pepper(&db).await.expect("pepper"), stored.into_bytes());
    assert!(!setting_on(&db, "guests_enabled").await.expect("kept"));
    close(&db).await;
}

/// An old database: no feature switch rows and no env records yet, older switches set away from
/// their defaults, and a message.
async fn old_feature_settings(db: &Db) {
    use crate::api::features::{Feature, Registration};
    let keys: Vec<String> = Feature::ALL
        .into_iter()
        .map(|f| format!("'{}'", f.key()))
        .chain([format!("'{}'", Registration::KEY)])
        .collect();
    for stmt in [
        format!("DELETE FROM settings WHERE key IN ({})", keys.join(", ")),
        "DELETE FROM settings WHERE key LIKE 'env%'".to_string(),
        "UPDATE settings SET value = '0' WHERE key = 'guests_enabled'".to_string(),
        "UPDATE settings SET value = '1' WHERE key = 'outgoing_webhooks'".to_string(),
        "UPDATE settings SET value = '0' WHERE key = 'profanity_links'".to_string(),
        "UPDATE settings SET value = '1' WHERE key = 'profanity_filter'".to_string(),
        format!(
            "INSERT INTO messages(channel_id, author, content, created_at) VALUES({}, 'alice', 'old', 7)",
            general_id(db).await
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM settings WHERE key = 'p2p' OR key = 'registration'"
        )
        .await,
        0
    );
}

/// The switches hold the env's values, and nothing older changed.
async fn seeded_feature_settings(db: &Db, round: usize) {
    use crate::api::Settings;
    use crate::api::features::{Feature, Registration};
    let s = Settings::load(db).await;
    for f in Feature::ALL {
        let want = match f {
            Feature::P2p | Feature::Widgets | Feature::PasswordLogin => false,
            Feature::E2ee | Feature::Sfu => true,
            _ => f.default_on(),
        };
        assert_eq!(s.on(f), want, "{f:?} after start {round}");
        assert_eq!(
            count(
                db,
                &format!(
                    "SELECT COUNT(*) FROM settings WHERE key = '{}' AND value = '{}'",
                    f.key(),
                    u8::from(want)
                )
            )
            .await,
            1,
            "{f:?} is stored once"
        );
    }
    assert_eq!(s.registration, Registration::Sso, "after start {round}");
    assert_eq!(s.upload_expiry_max_days, 0, "after start {round}");
    assert!(!s.guests_enabled && s.outgoing_webhooks && !s.profanity_targets.links);
    assert!(s.profanity_filter && s.profanity_targets.messages);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'old' AND created_at = 7"
        )
        .await,
        1
    );
}

/// A release that adds switches writes their env values at its first start, records the env of
/// the older ones without touching what the admin page chose, and changes nothing at the next
/// start with the same env.
#[tokio::test]
async fn new_switches_take_the_env_on_an_old_database_and_older_ones_stay() {
    let env = env_opts(&[
        ("FEATURE_P2P", "off"),
        ("WIDGETS", "off"),
        ("AUTH_PASSWORD_LOGIN", "off"),
        ("E2EE", "on"),
        ("FEATURE_SFU", "on"),
        ("AUTH_REGISTRATION", "sso"),
        ("GUESTS_ENABLED", "on"),
        ("OUTGOING_WEBHOOKS", "off"),
        ("PROFANITY_TARGETS", "all"),
        ("UPLOAD_EXPIRY_MAX_DAYS", "30"),
    ]);
    let path = temp_db_path("feature_seeds");
    let db = open(path.to_str()).await.expect("open");
    old_feature_settings(&db).await;
    close(&db).await;
    for round in 0..2 {
        let db = open_with(path.to_str(), &env).await.expect("upgrade");
        seeded_feature_settings(&db, round).await;
        assert_eq!(take_config_start(&db).changes, [], "start {round}");
        close(&db).await;
    }
    if let Some(pg) = crate::api::test_util::pg_temp("feature_seeds").await {
        let db = open(Some(pg.url.as_str())).await.expect("open postgres");
        old_feature_settings(&db).await;
        close(&db).await;
        for round in 0..2 {
            let db = open_with(Some(pg.url.as_str()), &env)
                .await
                .expect("upgrade postgres");
            seeded_feature_settings(&db, round).await;
            close(&db).await;
        }
        drop(pg);
    }
}

const OTHER_INSTANCES: &str = "client_other_instances";

/// The switch as stored (one value per row) and as `GET /api/settings` sends it.
async fn other_instances(db: &Db) -> (Vec<String>, serde_json::Value) {
    let stored = sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(OTHER_INSTANCES)
        .fetch_all(db)
        .await
        .expect("rows")
        .iter()
        .map(|r| r.try_get::<String, _>(0).expect("value"))
        .collect();
    let sent = serde_json::to_value(crate::api::Settings::load(db).await).expect("json");
    (stored, sent[OTHER_INSTANCES].clone())
}

/// A database from before the switch: no row for it, no env records, other settings changed,
/// and a message.
async fn before_other_instances(db: &Db) {
    for stmt in [
        format!("DELETE FROM settings WHERE key = '{OTHER_INSTANCES}'"),
        "DELETE FROM settings WHERE key LIKE 'env%'".to_string(),
        "UPDATE settings SET value = '0' WHERE key = 'p2p'".to_string(),
        "UPDATE settings SET value = '0' WHERE key = 'guests_enabled'".to_string(),
        "UPDATE settings SET value = 'sso' WHERE key = 'registration'".to_string(),
        format!(
            "INSERT INTO messages(channel_id, author, content, created_at) VALUES({}, 'alice', 'old', 7)",
            general_id(db).await
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
}

async fn other_instances_upgrade(fresh: Option<&str>, off: Option<&str>, old: Option<&str>) {
    use crate::api::features::Registration;
    let seeded_off = env_opts(&[("FEATURE_CLIENT_OTHER_INSTANCES", "off")]);
    let unset = env_opts(&[]);
    let on = (vec!["1".to_string()], serde_json::json!(true));

    let db = open(fresh).await.expect("fresh");
    assert_eq!(other_instances(&db).await, on, "a fresh database");
    close(&db).await;

    let db = open_with(off, &seeded_off).await.expect("fresh, off");
    assert_eq!(
        other_instances(&db).await,
        (vec!["0".to_string()], serde_json::json!(false)),
        "the env seed"
    );
    close(&db).await;

    let db = open(old).await.expect("old");
    before_other_instances(&db).await;
    assert_eq!(other_instances(&db).await.0, Vec::<String>::new());
    close(&db).await;
    let off = (vec!["0".to_string()], serde_json::json!(false));
    let rounds = [
        (&unset, &on, "the default"),
        (&unset, &on, "the default again"),
        (&seeded_off, &off, "set in the env later, it applies"),
        (&seeded_off, &off, "and stays"),
    ];
    for (round, (opts, want, why)) in rounds.into_iter().enumerate() {
        let db = open_with(old, opts).await.expect("upgrade");
        assert_eq!(&other_instances(&db).await, want, "start {round}: {why}");
        let s = crate::api::Settings::load(&db).await;
        assert!(!s.p2p && !s.guests_enabled && s.password_login, "{round}");
        assert_eq!(s.registration, Registration::Sso, "after start {round}");
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'old' AND created_at = 7"
            )
            .await,
            1
        );
        close(&db).await;
    }
}

#[tokio::test]
async fn the_other_instances_switch_is_seeded_on_new_and_old_databases() {
    let paths = [
        "other_instances_fresh",
        "other_instances_off",
        "other_instances_old",
    ]
    .map(crate::db::temp_db_path);
    let [fresh, off, old] = &paths;
    other_instances_upgrade(fresh.to_str(), off.to_str(), old.to_str()).await;
    let pg = |tag| crate::api::test_util::pg_temp(tag);
    if let (Some(fresh), Some(off), Some(old)) = (
        pg("other_instances_fresh").await,
        pg("other_instances_off").await,
        pg("other_instances_old").await,
    ) {
        other_instances_upgrade(Some(&fresh.url), Some(&off.url), Some(&old.url)).await;
        drop((fresh, off, old));
    }
}

async fn old_upload_expiry_db(db: &Db) {
    let now = now();
    let release: &[&str] = match is_sqlite(db) {
        true => &["DROP TRIGGER messages_media_release"],
        false => &[
            "DROP TRIGGER messages_media_release ON messages",
            "DROP FUNCTION rchat_media_release()",
            "DELETE FROM settings WHERE key = 'trigger_version'",
        ],
    };
    for stmt in release.iter().map(|s| s.to_string()).chain([
        "DROP INDEX idx_media_default_expiry".to_string(),
        "DROP INDEX idx_media_timed_expiry".to_string(),
        "DROP INDEX idx_media_kept".to_string(),
        "DROP INDEX idx_media_kept_by".to_string(),
        "DROP INDEX idx_media_uploader".to_string(),
        "DROP INDEX idx_media_charged_to".to_string(),
        "DROP INDEX idx_media_charged_server".to_string(),
        "DROP INDEX idx_servers_upload_expiry_by".to_string(),
        "ALTER TABLE media DROP COLUMN kept_by".to_string(),
        "ALTER TABLE servers DROP COLUMN upload_expiry_by".to_string(),
        "ALTER TABLE media DROP COLUMN ttl".to_string(),
        "ALTER TABLE servers DROP COLUMN upload_expiry".to_string(),
        "UPDATE settings SET value = '20' WHERE key = 'schema_version'".to_string(),
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)".to_string(),
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 7)".to_string(),
        format!(
            "INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at) VALUES('{}', 'old.txt', 'text/plain', 1, NULL, 'alice', {})",
            "a".repeat(32),
            now - 2 * 86400
        ),
        format!(
            "INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at) VALUES('{}', 'new.txt', 'text/plain', 1, NULL, 'alice', {})",
            "b".repeat(32),
            now - 60
        ),
    ]) {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
    for (id, at) in [("a", now - 2 * 86400), ("b", now - 60)] {
        sqlx::query("INSERT INTO messages(channel_id, author, content, media_id, media_filename, media_kind, media_expires_at, created_at) SELECT id, 'alice', '', $1, 'f.txt', 'server', $2, $3 FROM channels WHERE server = 'club'")
            .bind(id.repeat(32))
            .bind(at + 86400)
            .bind(at)
            .execute(db)
            .await
            .expect("message with a file");
    }
}

async fn upgraded_upload_expiry_db(db: &Db, choice: Option<i64>) {
    assert_eq!(count(db, STORED_SCHEMA).await, SCHEMA_VERSION);
    let stored: Option<i64> = sqlx::query("SELECT upload_expiry FROM servers WHERE name = 'club'")
        .fetch_one(db)
        .await
        .expect("club")
        .try_get(0)
        .expect("upload_expiry");
    assert_eq!(stored, choice);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM servers WHERE upload_expiry IS NULL AND name <> 'club'"
        )
        .await,
        count(db, "SELECT COUNT(*) FROM servers WHERE name <> 'club'").await
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM media WHERE ttl IS NULL").await,
        count(db, "SELECT COUNT(*) FROM media").await
    );
    let (indexes, trigger) = match is_sqlite(db) {
        true => (
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_media_default_expiry', 'idx_media_timed_expiry', 'idx_media_kept')",
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = 'messages_media_release'",
        ),
        false => (
            "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname IN ('idx_media_default_expiry', 'idx_media_timed_expiry', 'idx_media_kept')",
            "SELECT COUNT(*) FROM pg_trigger WHERE tgname = 'messages_media_release'",
        ),
    };
    assert_eq!(count(db, indexes).await, 3);
    assert_eq!(count(db, trigger).await, 1);
    assert_eq!(
        count(
            db,
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
        )
        .await,
        SCHEMA_VERSION
    );
}

const STORED_SCHEMA: &str =
    "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'";

async fn upload_expiry_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_upload_expiry_db(&db).await;
    assert!(
        count(&db, STORED_SCHEMA).await < SCHEMA_VERSION,
        "the old database is at 20, the instance audit log"
    );
    close(&db).await;
    reopen_twice(Some(url), async |db: Db| {
        upgraded_upload_expiry_db(&db, None).await;
    })
    .await;
    let db = open(Some(url)).await.expect("open");
    crate::api::media::sweep(&db, None).await.expect("sweep");
    assert_eq!(
        count(
            &db,
            &format!("SELECT COUNT(*) FROM media WHERE id = '{}'", "a".repeat(32))
        )
        .await,
        0,
        "an old file past the default time goes"
    );
    assert_eq!(
        count(
            &db,
            &format!("SELECT COUNT(*) FROM media WHERE id = '{}'", "b".repeat(32))
        )
        .await,
        1,
        "a new one stays"
    );
    sqlx::query("UPDATE servers SET upload_expiry = 0 WHERE name = 'club'")
        .execute(&db)
        .await
        .expect("keep files");
    close(&db).await;
    let db = open(Some(url)).await.expect("restart");
    upgraded_upload_expiry_db(&db, Some(0)).await;
    close(&db).await;
}

#[tokio::test]
async fn upload_expiry_columns_are_added_to_an_old_database() {
    let path = crate::db::temp_db_path("upload_expiry_upgrade");
    upload_expiry_upgrade(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("upload_expiry_upgrade").await {
        upload_expiry_upgrade(&pg.url).await;
        drop(pg);
    }
}

/// The database options of an env given as pairs, as the server reads them at start.
fn env_opts(pairs: &[(&str, &str)]) -> DbOptions {
    crate::config::AppConfig::from_map(pairs)
        .expect("config")
        .db_options()
}

async fn stored(db: &Db, key: &str) -> Option<String> {
    sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(db)
        .await
        .expect("setting")
        .map(|r| r.try_get(0).expect("value"))
}

/// What the admin page does: writes `value` over the stored one.
async fn page_sets(db: &Db, key: &str, value: &str) {
    let n = sqlx::query("UPDATE settings SET value = $1 WHERE key = $2")
        .bind(value)
        .bind(key)
        .execute(db)
        .await
        .expect("page change")
        .rows_affected();
    assert_eq!(n, 1, "{key} is stored");
}

/// One start with the env `pairs`: what it did to `keys` (stored value, record), and the
/// changes it reports.
async fn start(
    url: &str,
    pairs: &[(&str, &str)],
    keys: &[&str],
) -> (Vec<(Option<String>, Option<String>)>, Vec<ConfigChange>) {
    let db = open_with(Some(url), &env_opts(pairs)).await.expect("start");
    let mut seen = Vec::new();
    for key in keys {
        seen.push((
            stored(&db, key).await,
            stored(&db, &format!("env:{key}")).await,
        ));
    }
    let changes = take_config_start(&db).changes;
    assert_eq!(stored(&db, "env:records").await.as_deref(), Some("1"));
    close(&db).await;
    (seen, changes)
}

/// Runs `body` on a fresh SQLite file and, when `TEST_POSTGRES_URL` is set, on a fresh Postgres
/// database.
async fn on_each_database<F, Fut>(tag: &str, body: F)
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let path = temp_db_path(tag);
    body(path.to_str().expect("path").to_string()).await;
    if let Some(pg) = crate::api::test_util::pg_temp(tag).await {
        body(pg.url.clone()).await;
        drop(pg);
    }
}

/// The instance audit log as (actor, action, target, detail), oldest first.
async fn config_audit(db: &Db) -> Vec<(Option<String>, String, Option<String>, serde_json::Value)> {
    sqlx::query("SELECT actor, action, target, detail FROM instance_audit ORDER BY id")
        .fetch_all(db)
        .await
        .expect("audit")
        .iter()
        .map(|r| {
            let detail: String = r.try_get(3).expect("detail");
            (
                r.try_get(0).expect("actor"),
                r.try_get(1).expect("action"),
                r.try_get(2).expect("target"),
                serde_json::from_str(&detail).expect("json"),
            )
        })
        .collect()
}

fn pair(value: &str, record: Option<&str>) -> (Option<String>, Option<String>) {
    (Some(value.to_string()), record.map(str::to_string))
}

fn change(key: &'static str, from: &str, to: &str) -> ConfigChange {
    ConfigChange {
        key,
        from: from.to_string(),
        to: to.to_string(),
        flips: false,
    }
}

#[tokio::test]
async fn a_set_env_value_is_written_and_recorded_at_the_first_start() {
    on_each_database("env_first", |url| async move {
        let env = [("FEATURE_P2P", "off"), ("AUTH_REGISTRATION", "closed")];
        let keys = ["p2p", "registration", "sfu", "asset_uploads"];
        for round in 0..2 {
            let (seen, changes) = start(&url, &env, &keys).await;
            assert_eq!(
                seen,
                [
                    pair("0", Some("0")),
                    pair("closed", Some("closed")),
                    pair("0", None),
                    pair("1", None),
                ],
                "start {round}"
            );
            assert_eq!(changes, [], "start {round}: a first value is not a change");
        }
    })
    .await;
}

#[tokio::test]
async fn unset_controls_hold_their_defaults_without_records() {
    use crate::api::controls::Control;
    on_each_database("env_unset", |url| async move {
        for round in 0..2 {
            let db = open_with(Some(&url), &env_opts(&[])).await.expect("start");
            for c in Control::all() {
                let rows: std::collections::HashMap<String, String> = {
                    let mut rows = std::collections::HashMap::new();
                    for key in c.keys() {
                        if let Some(value) = stored(&db, key).await {
                            rows.insert(key.to_string(), value);
                        }
                    }
                    rows
                };
                assert_eq!(rows.len(), c.keys().len(), "{}: every row", c.key);
                assert_eq!(
                    c.read(&rows).as_deref(),
                    Some(c.default),
                    "{} after start {round}",
                    c.key
                );
            }
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM settings WHERE key LIKE 'env:%' AND key <> 'env:records'"
                )
                .await,
                0
            );
            assert_eq!(take_config_start(&db).changes, []);
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn an_unchanged_env_value_leaves_a_page_change_standing() {
    on_each_database("env_unchanged", |url| async move {
        let env = [("FEATURE_P2P", "off"), ("AUTH_REGISTRATION", "open")];
        let keys = ["p2p", "registration"];
        start(&url, &env, &keys).await;
        let db = open_with(Some(&url), &env_opts(&env)).await.expect("run");
        page_sets(&db, "p2p", "1").await;
        page_sets(&db, "registration", "sso").await;
        close(&db).await;
        for round in 0..2 {
            let (seen, changes) = start(&url, &env, &keys).await;
            assert_eq!(
                seen,
                [pair("1", Some("0")), pair("sso", Some("open"))],
                "start {round}"
            );
            assert_eq!(changes, [], "start {round}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_changed_env_value_is_applied_once() {
    on_each_database("env_changed", |url| async move {
        let keys = ["registration", "p2p", "sfu"];
        let first = [("AUTH_REGISTRATION", "open"), ("FEATURE_P2P", "on")];
        start(&url, &first, &keys).await;
        let db = open_with(Some(&url), &env_opts(&first)).await.expect("run");
        page_sets(&db, "registration", "sso").await;
        page_sets(&db, "p2p", "0").await;
        page_sets(&db, "sfu", "1").await;
        sqlx::query("UPDATE settings SET value = '0' WHERE key = 'env_at:registration'")
            .execute(&db)
            .await
            .expect("an old record");
        close(&db).await;

        let second = [
            ("AUTH_REGISTRATION", "closed"),
            ("FEATURE_P2P", "on"),
            ("FEATURE_SFU", "off"),
        ];
        let (seen, changes) = start(&url, &second, &keys).await;
        assert_eq!(
            seen,
            [
                pair("closed", Some("closed")),
                pair("0", Some("1")),
                pair("0", Some("0")),
            ],
            "the changed value and the newly set one are written, the unchanged one is not"
        );
        assert_eq!(
            changes,
            [
                change("registration", "sso", "closed"),
                change("sfu", "1", "0")
            ]
        );

        let db = open_with(Some(&url), &env_opts(&second))
            .await
            .expect("run");
        let row = |key: &str, from: &str, to: &str| {
            (
                None,
                "settings.config".to_string(),
                Some(key.to_string()),
                serde_json::json!({"key": key, "from": from, "to": to, "by": "config"}),
            )
        };
        assert_eq!(
            config_audit(&db).await,
            [
                row("registration", "sso", "closed"),
                row("sfu", "on", "off")
            ],
            "the audit log notes what the config changed, with no actor"
        );
        page_sets(&db, "registration", "open").await;
        close(&db).await;
        for round in 0..2 {
            let (seen, changes) = start(&url, &second, &keys).await;
            assert_eq!(seen[0], pair("open", Some("closed")), "start {round}");
            assert_eq!(changes, [], "start {round}: config is applied once");
        }
    })
    .await;
}

#[tokio::test]
async fn a_start_soon_after_another_value_is_flagged() {
    on_each_database("env_flips", |url| async move {
        let keys = ["registration"];
        start(&url, &[("AUTH_REGISTRATION", "open")], &keys).await;
        let (seen, changes) = start(&url, &[("AUTH_REGISTRATION", "closed")], &keys).await;
        assert_eq!(seen, [pair("closed", Some("closed"))]);
        assert_eq!(
            changes,
            [ConfigChange {
                flips: true,
                ..change("registration", "open", "closed")
            }],
            "another copy recorded open in the last 10 minutes"
        );
        let closed = env_opts(&[("AUTH_REGISTRATION", "closed")]);
        let db = open_with(Some(&url), &closed).await.expect("run");
        let recent = now() - 540;
        page_sets(&db, "env_at:registration", &recent.to_string()).await;
        close(&db).await;
        let sso = [("AUTH_REGISTRATION", "sso")];
        let (_, changes) = start(&url, &sso, &keys).await;
        assert!(changes[0].flips, "9 minutes ago is recent");
        let db = open_with(Some(&url), &env_opts(&sso)).await.expect("run");
        let old = now() - 660;
        page_sets(&db, "env_at:registration", &old.to_string()).await;
        close(&db).await;
        let (_, changes) = start(&url, &[("AUTH_REGISTRATION", "open")], &keys).await;
        assert_eq!(changes, [change("registration", "sso", "open")]);
    })
    .await;
}

#[tokio::test]
async fn the_first_start_with_records_only_records() {
    on_each_database("env_upgrade", |url| async move {
        let env = [
            ("FEATURE_P2P", "on"),
            ("AUTH_REGISTRATION", "open"),
            ("GUESTS_ENABLED", "true"),
            ("PROFANITY_TARGETS", "all"),
        ];
        let keys = [
            "p2p",
            "registration",
            "guests_enabled",
            "profanity_links",
            "sfu",
        ];
        let db = open_with(Some(&url), &env_opts(&env)).await.expect("old");
        for (key, value) in [
            ("p2p", "0"),
            ("registration", "sso"),
            ("guests_enabled", "0"),
            ("profanity_links", "0"),
            ("sfu", "1"),
        ] {
            page_sets(&db, key, value).await;
        }
        sqlx::query("DELETE FROM settings WHERE key LIKE 'env%'")
            .execute(&db)
            .await
            .expect("an old release has no records");
        sqlx::query(
            "INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'alice', 'old', 7)",
        )
        .bind(general_id(&db).await)
        .execute(&db)
        .await
        .expect("old message");
        close(&db).await;

        for round in 0..2 {
            let (seen, changes) = start(&url, &env, &keys).await;
            assert_eq!(
                seen,
                [
                    pair("0", Some("1")),
                    pair("sso", Some("open")),
                    pair("0", Some("1")),
                    pair("0", None),
                    pair("1", None),
                ],
                "start {round}: the page's values stay and the env is recorded"
            );
            assert_eq!(changes, [], "start {round}");
        }
        let db = open_with(Some(&url), &env_opts(&env)).await.expect("run");
        assert_eq!(
            stored(&db, "env:profanity_targets").await.as_deref(),
            Some("all")
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'old' AND created_at = 7"
            )
            .await,
            1
        );
        page_sets(&db, "env_at:registration", "0").await;
        assert_eq!(config_audit(&db).await, [], "recording changes nothing");
        close(&db).await;

        let mut changed = env;
        changed[1] = ("AUTH_REGISTRATION", "closed");
        let (seen, changes) = start(&url, &changed, &keys).await;
        assert_eq!(
            seen,
            [
                pair("0", Some("1")),
                pair("closed", Some("closed")),
                pair("0", Some("1")),
                pair("0", None),
                pair("1", None),
            ],
            "only the changed variable applies"
        );
        assert_eq!(changes, [change("registration", "sso", "closed")]);
    })
    .await;
}

#[tokio::test]
async fn an_unset_env_value_drops_its_record() {
    on_each_database("env_dropped", |url| async move {
        let keys = ["p2p"];
        let off = [("FEATURE_P2P", "off")];
        start(&url, &off, &keys).await;
        for round in 0..2 {
            let (seen, changes) = start(&url, &[], &keys).await;
            assert_eq!(seen, [pair("0", None)], "start {round}: the value stays");
            assert_eq!(changes, []);
        }
        let db = open(Some(&url)).await.expect("run");
        assert_eq!(stored(&db, "env_at:p2p").await, None);
        page_sets(&db, "p2p", "1").await;
        close(&db).await;
        let (seen, changes) = start(&url, &off, &keys).await;
        assert_eq!(
            seen,
            [pair("0", Some("0"))],
            "set again, it applies though it is the old value"
        );
        assert_eq!(changes, [change("p2p", "1", "0")]);
    })
    .await;
}

#[tokio::test]
async fn pinned_controls_follow_the_env_at_every_start() {
    on_each_database("env_pinned", |url| async move {
        let keys = ["p2p", "registration"];
        let pinned = [
            ("FEATURE_P2P", "off"),
            ("AUTH_REGISTRATION", "open"),
            ("SETTINGS_PINNED", "FEATURE_P2P"),
        ];
        let (seen, changes) = start(&url, &pinned, &keys).await;
        assert_eq!(seen, [pair("0", Some("0")), pair("open", Some("open"))]);
        assert_eq!(changes, []);
        for round in 0..2 {
            let db = open_with(Some(&url), &env_opts(&pinned))
                .await
                .expect("run");
            assert_eq!(stored(&db, "env:pinned").await.as_deref(), Some("p2p"));
            page_sets(&db, "p2p", "1").await;
            page_sets(&db, "registration", "sso").await;
            close(&db).await;
            let (seen, changes) = start(&url, &pinned, &keys).await;
            assert_eq!(
                seen,
                [pair("0", Some("0")), pair("sso", Some("open"))],
                "start {round}: the pinned one goes back, the other stays"
            );
            assert_eq!(changes, [change("p2p", "1", "0")], "start {round}");
        }
        let all = [
            ("FEATURE_P2P", "off"),
            ("AUTH_REGISTRATION", "open"),
            ("SETTINGS_PINNED", "all"),
        ];
        let (seen, _) = start(&url, &all, &keys).await;
        assert_eq!(seen, [pair("0", Some("0")), pair("open", Some("open"))]);
        let db = open_with(Some(&url), &env_opts(&all)).await.expect("run");
        assert_eq!(
            stored(&db, "env:pinned").await.as_deref(),
            Some("registration,p2p")
        );
        page_sets(&db, "p2p", "1").await;
        close(&db).await;
        let unpinned = [("FEATURE_P2P", "off"), ("AUTH_REGISTRATION", "open")];
        let (seen, changes) = start(&url, &unpinned, &keys).await;
        assert_eq!(seen[0], pair("1", Some("0")), "no pin, so the page wins");
        assert_eq!(changes, []);
        let db = open_with(Some(&url), &env_opts(&unpinned))
            .await
            .expect("run");
        assert_eq!(stored(&db, "env:pinned").await, None);
        close(&db).await;
    })
    .await;
}

#[tokio::test]
async fn profanity_targets_follow_the_same_rules_row_by_row() {
    on_each_database("env_targets", |url| async move {
        let keys = [
            "profanity_messages",
            "profanity_links",
            "profanity_bios",
            "profanity_targets",
        ];
        let some = [("PROFANITY_TARGETS", "messages,links")];
        let (seen, _) = start(&url, &some, &keys).await;
        assert_eq!(
            seen,
            [
                pair("1", None),
                pair("1", None),
                pair("0", None),
                (None, Some("messages,links".to_string())),
            ]
        );
        let db = open_with(Some(&url), &env_opts(&some)).await.expect("run");
        page_sets(&db, "profanity_bios", "1").await;
        sqlx::query("DELETE FROM settings WHERE key = 'profanity_usernames'")
            .execute(&db)
            .await
            .expect("a target from a later release");
        close(&db).await;
        let (seen, changes) = start(&url, &some, &keys).await;
        assert_eq!(seen[2], pair("1", None), "the page's change stays");
        assert_eq!(changes, []);
        let db = open_with(Some(&url), &env_opts(&some)).await.expect("run");
        assert_eq!(
            stored(&db, "profanity_usernames").await.as_deref(),
            Some("0"),
            "a missing row takes the env value"
        );
        page_sets(&db, "env_at:profanity_targets", "0").await;
        close(&db).await;
        let (seen, changes) = start(&url, &[("PROFANITY_TARGETS", "none")], &keys).await;
        assert_eq!(
            seen,
            [
                pair("0", None),
                pair("0", None),
                pair("0", None),
                (None, Some("none".to_string())),
            ]
        );
        assert_eq!(
            changes,
            [change("profanity_targets", "messages,links,bios", "none")]
        );
    })
    .await;
}

/// Every row the controls and the server config's records keep, in key order.
async fn control_table(db: &Db) -> Vec<(String, String)> {
    use crate::api::controls::Control;
    let keys: Vec<&str> = Control::all().iter().flat_map(|c| c.keys()).collect();
    sqlx::query("SELECT key, value FROM settings ORDER BY key")
        .fetch_all(db)
        .await
        .expect("settings")
        .iter()
        .map(|r| {
            (
                r.try_get::<String, _>(0).expect("key"),
                r.try_get::<String, _>(1).expect("value"),
            )
        })
        .filter(|(key, _)| key.starts_with("env") || keys.contains(&key.as_str()))
        .collect()
}

#[tokio::test]
async fn a_tool_open_leaves_the_controls_and_their_records_alone() {
    use crate::api::features::Registration;
    on_each_database("env_tool", |url| async move {
        let db = super::open(Some(&url))
            .await
            .expect("a tool, before any start");
        assert_eq!(
            control_table(&db).await,
            [],
            "it writes no control and no record"
        );
        let read = crate::api::Settings::load(&db).await;
        assert!(read.p2p && read.registration == Registration::Open);
        assert_eq!(take_config_start(&db), ConfigStart::default());
        close(&db).await;

        let env = [
            ("FEATURE_P2P", "off"),
            ("AUTH_REGISTRATION", "closed"),
            ("SETTINGS_PINNED", "FEATURE_P2P"),
        ];
        let keys = ["p2p", "registration"];
        let (seen, changes) = start(&url, &env, &keys).await;
        assert_eq!(
            seen,
            [pair("0", Some("0")), pair("closed", Some("closed"))],
            "the first server start after it still takes its env"
        );
        assert_eq!(changes, []);
        let db = open_with(Some(&url), &env_opts(&env)).await.expect("run");
        page_sets(&db, "registration", "sso").await;
        let before = control_table(&db).await;
        assert!(before.contains(&("env:pinned".to_string(), "p2p".to_string())));
        close(&db).await;

        for round in 0..2 {
            let db = super::open(Some(&url)).await.expect("a tool");
            assert_eq!(control_table(&db).await, before, "tool open {round}");
            assert_eq!(take_config_start(&db), ConfigStart::default());
            close(&db).await;
        }
        let (seen, changes) = start(&url, &env, &keys).await;
        assert_eq!(
            seen,
            [pair("0", Some("0")), pair("sso", Some("closed"))],
            "the next server start finds its records, so the page's choice stands"
        );
        assert_eq!(changes, []);
    })
    .await;
}

#[tokio::test]
async fn a_start_that_leaves_a_recently_set_value_unset_is_reported() {
    on_each_database("env_forgotten", |url| async move {
        let both = [("FEATURE_P2P", "off"), ("AUTH_REGISTRATION", "closed")];
        let one = [("AUTH_REGISTRATION", "closed")];
        start(&url, &both, &[]).await;
        for (round, forgotten) in [vec!["p2p"], vec![]].into_iter().enumerate() {
            let db = open_with(Some(&url), &env_opts(&one)).await.expect("start");
            let started = take_config_start(&db);
            assert_eq!(
                started.forgotten, forgotten,
                "start {round} without FEATURE_P2P"
            );
            assert_eq!(started.changes, []);
            close(&db).await;
        }
        start(&url, &both, &[]).await;
        let db = open_with(Some(&url), &env_opts(&both)).await.expect("run");
        let old = now() - 660;
        page_sets(&db, "env_at:p2p", &old.to_string()).await;
        close(&db).await;
        let db = open_with(Some(&url), &env_opts(&one)).await.expect("start");
        assert_eq!(
            take_config_start(&db),
            ConfigStart::default(),
            "a value another start set 11 minutes ago is not reported"
        );
        assert_eq!(stored(&db, "env:p2p").await, None);
        close(&db).await;
    })
    .await;
}

/// A database from before the controls `keys` existed: no rows for them and no env records, an
/// older switch changed in the admin page, and a message.
async fn before_controls(url: &str, keys: &[&str]) {
    let db = open(Some(url)).await.expect("old");
    for key in keys {
        sqlx::query("DELETE FROM settings WHERE key = $1")
            .bind(*key)
            .execute(&db)
            .await
            .expect("no row yet");
    }
    sqlx::query("DELETE FROM settings WHERE key LIKE 'env%'")
        .execute(&db)
        .await
        .expect("no records yet");
    page_sets(&db, "p2p", "0").await;
    sqlx::query(
        "INSERT INTO messages(channel_id, author, content, created_at) SELECT $1, 'alice', 'old', 7 WHERE NOT EXISTS(SELECT 1 FROM messages WHERE author = 'alice' AND content = 'old')",
    )
    .bind(general_id(&db).await)
    .execute(&db)
    .await
    .expect("old message");
    close(&db).await;
}

/// What an upgrade must leave alone: the page's older choice and the message.
async fn kept_through_the_upgrade(url: &str, env: &[(&str, &str)]) {
    let db = open_with(Some(url), &env_opts(env)).await.expect("run");
    assert!(!crate::api::Settings::load(&db).await.p2p);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM messages WHERE author = 'alice' AND content = 'old' AND created_at = 7"
        )
        .await,
        1
    );
    close(&db).await;
}

/// New controls on an old database: with the env silent they get their defaults; set in the env
/// at the release's first start they take the env value; set later, the env value applies as a
/// change. `set` is (env name, env value, stored value) per key.
async fn controls_reach_an_old_database(
    tag: &str,
    keys: &'static [&'static str],
    defaults: &'static [&'static str],
    set: &'static [(&'static str, &'static str, &'static str)],
) {
    on_each_database(tag, |url| async move {
        let env: Vec<(&str, &str)> = set.iter().map(|(name, value, _)| (*name, *value)).collect();
        let from_env: Vec<_> = set
            .iter()
            .map(|(_, _, stored)| pair(stored, Some(stored)))
            .collect();
        before_controls(&url, keys).await;
        for round in 0..2 {
            let (seen, changes) = start(&url, &env, keys).await;
            assert_eq!(seen, from_env, "start {round}: the env value");
            assert_eq!(changes, [], "start {round}");
        }
        kept_through_the_upgrade(&url, &env).await;

        before_controls(&url, keys).await;
        let silent: Vec<_> = defaults.iter().map(|d| pair(d, None)).collect();
        for round in 0..2 {
            let (seen, changes) = start(&url, &[], keys).await;
            assert_eq!(seen, silent, "start {round}: the defaults");
            assert_eq!(changes, [], "start {round}");
        }
        let (seen, changes) = start(&url, &env, keys).await;
        assert_eq!(seen, from_env, "set later, the env applies");
        let want: Vec<ConfigChange> = keys
            .iter()
            .zip(defaults)
            .zip(set)
            .filter(|((_, default), (_, _, stored))| **default != *stored)
            .map(|((key, default), (_, _, stored))| change(key, default, stored))
            .collect();
        assert_eq!(changes, want);
        kept_through_the_upgrade(&url, &env).await;
    })
    .await;
}

#[tokio::test]
async fn the_upload_expiry_cap_reaches_an_old_database() {
    controls_reach_an_old_database(
        "cap_control",
        &["upload_expiry_max_days"],
        &["0"],
        &[("UPLOAD_EXPIRY_MAX_DAYS", " 30 ", "30")],
    )
    .await;
}

#[tokio::test]
async fn server_creation_controls_are_added_to_an_old_database() {
    controls_reach_an_old_database(
        "creation_controls",
        &["server_creation", "server_creators"],
        &["everyone", ""],
        &[
            ("SERVER_CREATION", "some", "some"),
            ("SERVER_CREATORS", " bob, lobby:Staff ", "bob,lobby:Staff"),
        ],
    )
    .await;
}

#[tokio::test]
async fn the_proof_of_work_controls_are_added_to_an_old_database() {
    controls_reach_an_old_database(
        "pow_controls",
        &crate::api::trust::settings::KEYS,
        &[
            "1", "both", "1", "0", "", "1048576", "4194304", "33554432", "16", "3600", "3000",
            "43200", "30000", "900", "10", "", "", "0", "0", "7", "0",
        ],
        &[
            ("FEATURE_POW", "off", "0"),
            ("POW_WHO", "Guests", "guests"),
            ("POW_SIGNIN", "off", "0"),
            ("FEATURE_POW_PAGES", "on", "1"),
            (
                "POW_CLASSES",
                r#"{"search":{"cost":8}}"#,
                r#"{"search":{"cost":8}}"#,
            ),
            ("POW_WORK", "2048", "2048"),
            ("POW_WORK_SIGNIN", "4096", "4096"),
            ("POW_WORK_MAX", " 8192 ", "8192"),
            ("POW_K", "8", "8"),
            ("POW_GUEST_LIFE_SECS", "600", "600"),
            ("POW_GUEST_BUDGET", "500", "500"),
            ("POW_ACCOUNT_LIFE_SECS", "7200", "7200"),
            ("POW_ACCOUNT_BUDGET", "9000", "9000"),
            ("POW_SIGNIN_LIFE_SECS", "120", "120"),
            ("POW_SIGNIN_ATTEMPTS", "3", "3"),
            (
                "POW_EXEMPT_RANGES",
                "10.0.0.0/8, 192.0.2.10",
                "10.0.0.0/8,192.0.2.10",
            ),
            ("POW_SUSPECT_RANGES", "198.51.100.0/24", "198.51.100.0/24"),
            ("POW_EXEMPT_ACCOUNT_DAYS", "30", "30"),
            ("POW_EXEMPT_SSO", "on", "1"),
            ("POW_PAGE_DAYS", "30", "30"),
            ("POW_PAGE_BIND_ADDRESS", "on", "1"),
        ],
    )
    .await;
}

/// Every `settings` row but those of `keys` and the env records, and the row count of each
/// table that holds what people made.
async fn outside_controls(db: &Db, keys: &[&str]) -> (Vec<(String, String)>, Vec<i64>) {
    let rows: Vec<(String, String)> = sqlx::query("SELECT key, value FROM settings ORDER BY key")
        .fetch_all(db)
        .await
        .expect("settings")
        .iter()
        .map(|r| (r.try_get(0).expect("key"), r.try_get(1).expect("value")))
        .filter(|(key, _): &(String, String)| !keys.contains(&key.as_str()))
        .filter(|(key, _)| !key.starts_with("env"))
        .collect();
    let mut counts = Vec::new();
    for table in ["users", "servers", "channels", "messages", "members"] {
        counts.push(count(db, &format!("SELECT COUNT(*) FROM {table}")).await);
    }
    (rows, counts)
}

#[tokio::test]
async fn an_upgrade_seeds_the_proof_of_work_rows_once_and_changes_nothing_else() {
    use crate::api::trust::settings::KEYS;
    on_each_database("pow_seed", |url| async move {
        before_controls(&url, &KEYS).await;
        // Inspect the old rows without seeding any controls before the first start.
        let db = super::open(Some(&url)).await.expect("old");
        assert_eq!(stored(&db, "pow").await, None);
        let before = outside_controls(&db, &KEYS).await;
        assert!(
            before
                .0
                .iter()
                .any(|(key, value)| key == "schema_version"
                    && *value == SCHEMA_VERSION.to_string())
        );
        close(&db).await;
        for round in 0..2 {
            let db = open_with(Some(&url), &env_opts(&[])).await.expect("start");
            assert_eq!(outside_controls(&db, &KEYS).await, before, "start {round}");
            assert_eq!(stored(&db, "pow").await.as_deref(), Some("1"));
            assert_eq!(stored(&db, "pow_who").await.as_deref(), Some("both"));
            assert_eq!(stored(&db, "pow_signin").await.as_deref(), Some("1"));
            for key in KEYS {
                let default = crate::api::controls::Control::find(key)
                    .expect("control")
                    .default;
                assert_eq!(
                    stored(&db, key).await.as_deref(),
                    Some(default),
                    "{key} after start {round}"
                );
            }
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM settings WHERE key LIKE 'pow%'").await,
                21
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM settings WHERE key LIKE 'trust%'").await,
                0
            );
            close(&db).await;
        }
        let db = super::open(Some(&url)).await.expect("admin");
        page_sets(&db, "pow", "0").await;
        close(&db).await;
        let db = open_with(Some(&url), &env_opts(&[]))
            .await
            .expect("restart");
        assert_eq!(stored(&db, "pow").await.as_deref(), Some("0"));
        close(&db).await;
    })
    .await;
}

#[tokio::test]
async fn server_joining_controls_are_added_to_an_old_database() {
    controls_reach_an_old_database(
        "joining_controls",
        &["server_joining", "server_search"],
        &["everyone", "1"],
        &[
            ("SERVER_JOINING", "invites", "invites"),
            ("SERVER_SEARCH", "off", "0"),
        ],
    )
    .await;
}

#[tokio::test]
async fn dm_and_friend_controls_are_added_to_an_old_database() {
    controls_reach_an_old_database(
        "dm_controls",
        &["dm_creation", "friend_requests"],
        &["everyone", "1"],
        &[
            ("DM_CREATION", "friends", "friends"),
            ("FEATURE_FRIEND_REQUESTS", "off", "0"),
        ],
    )
    .await;
}

async fn set_schema_version(url: &str, value: Option<&str>) {
    use sqlx::Connection;
    let mut conn = sqlx::AnyConnection::connect(url).await.expect("connect");
    let sql = match value {
        Some(v) => format!("UPDATE settings SET value = '{v}' WHERE key = 'schema_version'"),
        None => "DELETE FROM settings WHERE key = 'schema_version'".to_string(),
    };
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(&mut conn)
        .await
        .expect("set schema_version");
    conn.close().await.expect("close");
}

async fn stored_versions(url: &str) {
    let stored = |url: &str| {
        let url = url.to_string();
        async move { stored_schema_version(Some(&url)).await.expect("read") }
    };
    let db = open(Some(url)).await.expect("open");
    close(&db).await;
    assert_eq!(stored(url).await, Some(SCHEMA_VERSION));
    set_schema_version(url, Some("7")).await;
    assert_eq!(stored(url).await, Some(7));
    let newer = SCHEMA_VERSION + 980;
    set_schema_version(url, Some(&newer.to_string())).await;
    assert_eq!(stored(url).await, Some(newer));
    assert!(
        open(Some(url)).await.is_err(),
        "a newer database is refused"
    );
    assert_eq!(stored(url).await, Some(newer), "and left as it was");
    set_schema_version(url, None).await;
    assert_eq!(stored(url).await, Some(0), "before versions were stored");
}

#[tokio::test]
async fn the_stored_schema_version_is_read_without_creating_a_database() {
    let path = crate::db::temp_db_path("stored_version");
    let files = || ["", "-wal", "-shm"].map(|suffix| format!("{}{suffix}", path.display()));
    let plain = path.to_str().expect("path");
    let url = format!("sqlite://{plain}?mode=rwc");
    for asked in [plain, url.as_str()] {
        assert_eq!(
            stored_schema_version(Some(asked)).await.expect("no file"),
            None
        );
        for file in files() {
            assert!(!std::path::Path::new(&file).exists(), "{file} was created");
        }
    }
    std::fs::write(&path, b"").expect("empty file");
    assert_eq!(
        stored_schema_version(Some(plain)).await.expect("empty"),
        None
    );
    assert_eq!(std::fs::metadata(&path).expect("kept").len(), 0);
    std::fs::remove_file(&path).expect("remove the empty file");
    assert_eq!(
        stored_schema_version(Some("sqlite::memory:"))
            .await
            .expect("memory"),
        None
    );
    stored_versions(&url).await;
    let before = std::fs::read(&path).expect("database file");
    assert_eq!(
        stored_schema_version(Some(plain)).await.expect("plain"),
        Some(0)
    );
    assert_eq!(std::fs::read(&path).expect("database file"), before);
    std::fs::write(&path, b"not a database, just some text in a file").expect("garbage");
    assert!(stored_schema_version(Some(plain)).await.is_err());
    if let Some(pg) = crate::api::test_util::pg_temp("stored_version").await {
        assert_eq!(
            stored_schema_version(Some(&pg.url)).await.expect("empty"),
            None
        );
        stored_versions(&pg.url).await;
        drop(pg);
    }
}

#[tokio::test]
async fn an_instance_has_accounts_once_one_exists() {
    let (state, path) = temp_state("has_accounts").await;
    assert!(!has_accounts(&state.db).await.expect("none"));
    sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'h', 'text', 'identicon', 1)")
        .execute(&state.db)
        .await
        .expect("user");
    assert!(has_accounts(&state.db).await.expect("one"));
    done(state, path).await;
}

#[tokio::test]
async fn a_stopped_database_is_forgotten() {
    let path = crate::db::temp_db_path("db_forget");
    let last_at = |db: Db| async move {
        count(
            &db,
            "SELECT COALESCE(MAX(last_at), 0) FROM interactions WHERE server = 'rchat' AND username = 'alice'",
        )
        .await
    };
    let db = open(path.to_str()).await.expect("open");
    queue_grant_touches(&db, ["some-grant".to_string()]);
    assert!(grant_touch_queued(&db, "some-grant"));
    touch_interaction(&db, "rchat", "alice")
        .await
        .expect("touch");
    sqlx::query("UPDATE interactions SET last_at = 5")
        .execute(&db)
        .await
        .expect("age");
    touch_interaction(&db, "rchat", "alice")
        .await
        .expect("touch");
    assert_eq!(
        last_at(db.clone()).await,
        5,
        "a recent touch is not written twice"
    );
    forget(&db);
    close(&db).await;
    assert!(!grant_touch_queued(&db, "some-grant"));
    let again = open(path.to_str()).await.expect("open again");
    assert_eq!(pool_key(&db), pool_key(&again));
    assert!(!grant_touch_queued(&again, "some-grant"));
    touch_interaction(&again, "rchat", "alice")
        .await
        .expect("touch");
    assert!(
        last_at(again.clone()).await > 5,
        "the database that is open now gets the touch"
    );
    close(&again).await;
}

/// A database from before a deleted account took its name off the servers it made: `gone` made
/// `relic`, owned a webhook whose file is still charged to it and was pinged by an `@here`, and
/// no such account exists. `reborn` made `heir` and was deleted too, but someone registered the
/// name again later; `skewed` made `drift` on a copy whose clock ran ahead.
async fn stale_creator_db(db: &Db) {
    let user = |name: &str, hash: &str, at: i64| {
        format!(
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('{name}', '{name}', '{hash}', 'text', 'identicon', {at})"
        )
    };
    let server = |name: &str, creator: &str, at: i64| {
        format!(
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('{name}', '{name}', '{creator}', {at})"
        )
    };
    let hook_file = |id: &str, owner: &str| {
        format!(
            "INSERT INTO media(id, filename, mime, size, uploader, uploaded_at, charged_to, charged_server) VALUES('{id}', 'h.txt', 'text/plain', 1, '@webhook:1', 1, '{owner}', 'relic')"
        )
    };
    let here = |content: &str, at: i64, to: &str| {
        [
            format!(
                "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alive', '{content}', {at} FROM channels WHERE server = 'home'"
            ),
            format!(
                "INSERT INTO group_pings(message_id, channel_id, server, kind, actor, created_at) SELECT id, channel_id, 'home', 'here', 'alive', {at} FROM messages WHERE content = '{content}'"
            ),
            format!(
                "INSERT INTO here_pings(ping_id, username) SELECT g.id, u.name FROM group_pings g JOIN messages m ON m.id = g.message_id, (SELECT 'gone' AS name UNION ALL SELECT 'reborn' UNION ALL SELECT 'skewed' UNION ALL SELECT 'leaving' UNION ALL SELECT '{to}') u WHERE m.content = '{content}'"
            ),
        ]
    };
    for stmt in [
        "DELETE FROM settings WHERE key = 'creator_cleanup_v1'".to_string(),
        user("alive", "x", 1),
        user("leaving", "!purging", 1),
        user("reborn", "x", 1602),
        user("skewed", "x", 1600),
        server("relic", "gone", 1),
        server("home", "alive", 1),
        server("limbo", "leaving", 1),
        server("heir", "reborn", 1000),
        server("drift", "skewed", 1000),
        hook_file("h1", "gone"),
        hook_file("h2", "alive"),
        hook_file("h3", "reborn"),
        "INSERT INTO channels(server, name, created_at) VALUES('home', 'general', 1)".to_string(),
    ]
    .into_iter()
    .chain(here("old", 1000, "alive"))
    .chain(here("new", 2000, "nobody"))
    {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
}

async fn stale_creators_cleared(url: &str) {
    let db = open(Some(url)).await.expect("open");
    stale_creator_db(&db).await;
    close(&db).await;
    for round in 0..2 {
        let db = open(Some(url)).await.expect("start");
        let creator = |server: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query("SELECT creator FROM servers WHERE name = $1")
                    .bind(server)
                    .fetch_one(&db)
                    .await
                    .expect("server")
                    .try_get::<Option<String>, _>(0)
                    .expect("creator")
            }
        };
        assert_eq!(
            creator("relic").await,
            None,
            "start {round}: no account has that name"
        );
        assert_eq!(creator("home").await.as_deref(), Some("alive"));
        assert_eq!(
            creator("limbo").await.as_deref(),
            Some("leaving"),
            "an account still being deleted is cleared by its own purge"
        );
        assert_eq!(creator("rchat").await, None);
        assert_eq!(
            creator("heir").await,
            None,
            "start {round}: an account made after the server did not make it"
        );
        assert_eq!(
            creator("drift").await.as_deref(),
            Some("skewed"),
            "ten minutes are left for clocks that differ between copies"
        );
        for (id, owner) in [("h1", None), ("h2", Some("alive")), ("h3", None)] {
            let charged: Option<String> = sqlx::query(
                "SELECT charged_to FROM media WHERE id = $1 AND uploader = '@webhook:1'",
            )
            .bind(id)
            .fetch_one(&db)
            .await
            .expect("file")
            .try_get(0)
            .expect("charged_to");
            assert_eq!(charged.as_deref(), owner, "start {round}: file {id}");
        }
        let pinged: Vec<String> = sqlx::query("SELECT m.content || ':' || h.username FROM here_pings h JOIN group_pings g ON g.id = h.ping_id JOIN messages m ON m.id = g.message_id ORDER BY 1")
            .fetch_all(&db)
            .await
            .expect("here pings")
            .iter()
            .map(|r| r.try_get(0).expect("row"))
            .collect();
        assert_eq!(
            pinged,
            [
                "new:leaving",
                "new:reborn",
                "new:skewed",
                "old:alive",
                "old:leaving",
                "old:skewed"
            ],
            "start {round}: only pings to an account that existed then are kept"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM settings WHERE key = 'creator_cleanup_v1'"
            )
            .await,
            1
        );
        close(&db).await;
    }
}

#[tokio::test]
async fn stale_creators_are_cleared_once_on_an_old_database() {
    let path = crate::db::temp_db_path("creator_cleanup");
    stale_creators_cleared(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("creator_cleanup").await {
        stale_creators_cleared(&pg.url).await;
        drop(pg);
    }
}

/// The release trigger of schemas 21 and 22, before `media.kept_by`.
const OLD_RELEASE_BODY: &str = "UPDATE messages SET media_expires_at = (SELECT uploaded_at + 86400 FROM media WHERE id = old.media_id) WHERE media_id = old.media_id AND media_kind = 'server' AND media_removed = 0 AND EXISTS(SELECT 1 FROM media WHERE id = old.media_id AND ttl IS NOT NULL); UPDATE media SET ttl = NULL WHERE id = old.media_id AND ttl IS NOT NULL;";

fn kept_id(c: &str) -> String {
    c.repeat(32)
}

/// Whether `table` has `column`.
async fn has_column(db: &Db, table: &str, column: &str) -> bool {
    let sql = match is_sqlite(db) {
        true => {
            format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = '{column}'")
        }
        false => format!(
            "SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = '{table}' AND column_name = '{column}'"
        ),
    };
    count(db, &sql).await > 0
}

/// A schema 21 database, before kept files were counted: alice's
/// `club` keeps files until removed, `den`, whose creator has no account, for a week, with
/// files kept under that schema (one forwarded to `plain`, one from a webhook), files at the
/// default and one in a DM. `heir` keeps files too, but its creator's name was registered again
/// after it was made; `drift` was made on a copy whose clock ran ahead of the one its creator
/// registered on.
async fn old_kept_db(db: &Db) {
    let now = now();
    let day = 86400;
    for column in ["username_key", "username_key_alt"] {
        if !has_column(db, "users", column).await {
            for stmt in [
                format!("ALTER TABLE users ADD COLUMN {column} TEXT"),
                format!("CREATE INDEX idx_users_{column} ON users({column})"),
            ] {
                sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
                    .execute(db)
                    .await
                    .expect(&stmt);
            }
        }
    }
    let release: Vec<String> = match is_sqlite(db) {
        true => vec![
            "DROP TRIGGER messages_media_release".to_string(),
            format!(
                "CREATE TRIGGER messages_media_release AFTER DELETE ON messages WHEN old.media_id IS NOT NULL AND old.media_kind = 'server' AND old.fwd_created_at IS NULL BEGIN {OLD_RELEASE_BODY} END"
            ),
        ],
        false => vec![
            format!(
                "CREATE OR REPLACE FUNCTION rchat_media_release() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN {OLD_RELEASE_BODY} RETURN NULL; END $f$"
            ),
            "UPDATE settings SET value = 'schema 21' WHERE key = 'trigger_version'".to_string(),
        ],
    };
    let media = |id: &str, size: i64, uploader: &str, age: i64, ttl: &str, charged: &str| {
        format!(
            "INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at, ttl, charged_to, charged_server) VALUES('{}', 'f.txt', 'text/plain', {size}, NULL, '{uploader}', {}, {ttl}, {charged})",
            kept_id(id),
            now - age
        )
    };
    let user = |name: &str, at: i64| {
        format!(
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, username_key, username_key_alt) VALUES('{name}', '{name}', 'x', 'text', 'identicon', {at}, '{name}', '{name}')"
        )
    };
    for stmt in release.into_iter().chain([
        "DROP INDEX idx_media_kept_by".to_string(),
        "DROP INDEX idx_media_uploader".to_string(),
        "DROP INDEX idx_media_charged_to".to_string(),
        "DROP INDEX idx_media_charged_server".to_string(),
        "DROP INDEX idx_servers_upload_expiry_by".to_string(),
        "ALTER TABLE media DROP COLUMN kept_by".to_string(),
        "ALTER TABLE servers DROP COLUMN upload_expiry_by".to_string(),
        "UPDATE settings SET value = '21' WHERE key = 'schema_version'".to_string(),
        user("alice", 1),
        user("bob", 1),
        user("late", 608),
        user("ahead", 607),
        "INSERT INTO servers(name, display_name, creator, created_at, upload_expiry) VALUES('club', 'Club', 'alice', 7, 0)".to_string(),
        "INSERT INTO servers(name, display_name, creator, created_at, upload_expiry) VALUES('heir', 'Heir', 'late', 7, 0)".to_string(),
        "INSERT INTO servers(name, display_name, creator, created_at, upload_expiry) VALUES('drift', 'Drift', 'ahead', 7, 0)".to_string(),
        "INSERT INTO servers(name, display_name, creator, created_at, upload_expiry) VALUES('den', 'Den', 'ghost', 7, 604800)".to_string(),
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('plain', 'Plain', 'alice', 7)".to_string(),
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 7)".to_string(),
        "INSERT INTO channels(server, name, created_at) VALUES('den', 'general', 7)".to_string(),
        "INSERT INTO channels(server, name, created_at) VALUES('plain', 'general', 7)".to_string(),
        "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')".to_string(),
        media("a", 5, "alice", 3 * day, "0", "NULL, NULL"),
        media("b", 7, "bob", 2 * day, "604800", "NULL, NULL"),
        media("c", 13, "@webhook:1", 2 * day, "0", "'alice', 'club'"),
        media("d", 2, "alice", 60, "NULL", "NULL, NULL"),
        media("e", 3, "alice", 60, "NULL", "NULL, NULL"),
    ]) {
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
    let post = |id: &str, place: &str, author: &str, expires: Option<i64>, fwd: Option<i64>| {
        let sql = format!(
            "INSERT INTO messages(channel_id, dm_id, author, content, media_id, media_filename, media_kind, media_expires_at, fwd_created_at, created_at) SELECT {place}, $1, '', $2, 'f.txt', 'server', $3, $4, $5"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(author.to_string())
            .bind(kept_id(id))
            .bind(expires)
            .bind(fwd)
            .bind(now)
            .execute(db)
    };
    let channel =
        |server: &str| format!("(SELECT id FROM channels WHERE server = '{server}'), NULL");
    let dm = "NULL, (SELECT id FROM dms WHERE user_a = 'alice')";
    for (id, place, author, expires, fwd) in [
        ("a", channel("club"), "alice", None, None),
        ("a", channel("plain"), "bob", None, Some(now - 3 * day)),
        ("b", channel("den"), "bob", Some(now + 5 * day), None),
        ("c", channel("club"), "@webhook:1", None, None),
        ("d", channel("plain"), "alice", Some(now - 60 + day), None),
        ("e", dm.to_string(), "alice", Some(now - 60 + day), None),
    ] {
        post(id, &place, author, expires, fwd)
            .await
            .expect("message with a file");
    }
}

async fn kept_by_of(db: &Db, id: &str) -> Option<String> {
    sqlx::query("SELECT kept_by FROM media WHERE id = $1")
        .bind(kept_id(id))
        .fetch_one(db)
        .await
        .expect("media")
        .try_get(0)
        .expect("kept_by")
}

async fn upgraded_kept_db(db: &Db) {
    use crate::api::media::{Charge, check_budget};
    assert_eq!(count(db, STORED_SCHEMA).await, SCHEMA_VERSION);
    for (server, by) in [
        ("club", Some("alice")),
        ("den", None),
        ("plain", None),
        ("heir", None),
        ("drift", Some("ahead")),
    ] {
        let charged: Option<String> =
            sqlx::query("SELECT upload_expiry_by FROM servers WHERE name = $1")
                .bind(server)
                .fetch_one(db)
                .await
                .expect("server")
                .try_get(0)
                .expect("upload_expiry_by");
        assert_eq!(
            charged.as_deref(),
            by,
            "{server}: a longer choice from before is charged to its creator if that account made it"
        );
    }
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM users WHERE username_key = username"
        )
        .await,
        4,
        "the look-alike key columns are left as they were"
    );
    for (id, server) in [
        ("a", Some("club")),
        ("b", Some("den")),
        ("c", Some("club")),
        ("d", None),
        ("e", None),
    ] {
        assert_eq!(kept_by_of(db, id).await.as_deref(), server, "file {id}");
    }
    let mut conn = db.acquire().await.expect("conn");
    for (server, bytes) in [("club", 18), ("den", 7), ("plain", 0)] {
        assert_eq!(
            crate::db::kept::kept_bytes(&mut conn, server)
                .await
                .expect("kept"),
            bytes,
            "{server} is charged for the files it kept before"
        );
    }
    drop(conn);
    let hooks = Charge {
        account: "alice",
        hooks_of: Some("club"),
    };
    for (charge, used) in [
        (Charge::own("alice"), 5),
        (Charge::own("bob"), 0),
        (hooks, 5),
    ] {
        assert!(
            check_budget(db, charge, 1, used + 1, now()).await.is_ok(),
            "{charge:?}: files kept past a day no longer count against the uploader"
        );
        assert!(
            check_budget(db, charge, 2, used + 1, now()).await.is_err(),
            "{charge:?}: files in their first day still count"
        );
    }
    assert_eq!(count(db, "SELECT COUNT(*) FROM media").await, 5);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM messages WHERE media_id IS NOT NULL"
        )
        .await,
        6
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM media WHERE ttl = 0").await,
        2,
        "kept files stay kept"
    );
    let names = "('idx_media_kept_by', 'idx_media_uploader', 'idx_media_charged_to', 'idx_media_charged_server', 'idx_servers_upload_expiry_by')";
    let indexes = match is_sqlite(db) {
        true => {
            format!("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN {names}")
        }
        false => format!(
            "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname IN {names}"
        ),
    };
    assert_eq!(count(db, &indexes).await, 5);
}

async fn kept_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_kept_db(&db).await;
    assert_eq!(count(&db, STORED_SCHEMA).await, 21);
    assert!(
        count(&db, STORED_SCHEMA).await < SCHEMA_VERSION,
        "the old database is at 21, per-server upload expiry"
    );
    close(&db).await;
    reopen_twice(Some(url), async |db: Db| {
        upgraded_kept_db(&db).await;
    })
    .await;
    let db = open(Some(url)).await.expect("open");
    crate::api::media::sweep(&db, None).await.expect("sweep");
    assert_eq!(count(&db, "SELECT COUNT(*) FROM media").await, 5);
    sqlx::query("DELETE FROM messages WHERE media_id = $1 AND fwd_created_at IS NULL")
        .bind(kept_id("a"))
        .execute(&db)
        .await
        .expect("delete the original");
    assert_eq!(
        kept_by_of(&db, "a").await,
        None,
        "the new release trigger replaced the old one"
    );
    assert_eq!(
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM media WHERE id = '{}' AND ttl IS NULL",
                kept_id("a")
            )
        )
        .await,
        1
    );
    close(&db).await;
}

#[tokio::test]
async fn kept_files_are_charged_to_their_server_on_an_old_database() {
    let path = crate::db::temp_db_path("kept_upgrade");
    kept_upgrade(path.to_str().expect("path")).await;
    if let Some(pg) = crate::api::test_util::pg_temp("kept_upgrade").await {
        kept_upgrade(&pg.url).await;
        drop(pg);
    }
}

#[tokio::test]
async fn the_report_forms_follow_the_server_config() {
    use crate::api::reports::forms::ReportForms;
    let file = std::env::temp_dir().join(format!("rchat_forms_start_{}.json", std::process::id()));
    let write = |label: &str| {
        let mut doc = serde_json::to_value(ReportForms::defaults()).expect("json");
        doc["forms"][1]["label"] = serde_json::json!(label);
        std::fs::write(&file, doc.to_string()).expect("write");
    };
    let path = file.to_str().expect("path").to_string();
    on_each_database("forms_start", |url| {
        let path = path.clone();
        async move {
            let start = |pinned: bool| {
                let (url, path) = (url.clone(), path.clone());
                async move {
                    let mut env = vec![("REPORT_FORMS_FILE", path.as_str())];
                    if pinned {
                        env.push(("SETTINGS_PINNED", "REPORT_FORMS_FILE"));
                    }
                    let db = open_with(Some(&url), &env_opts(&env)).await.expect("start");
                    let forms = stored(&db, "report_forms").await.expect("stored");
                    let forms = ReportForms::from_stored(&forms).expect("forms");
                    let changes = take_config_start(&db).changes.len();
                    let audit = config_audit(&db).await;
                    close(&db).await;
                    (forms.rev, forms.forms[1].label.clone(), changes, audit)
                }
            };
            let page = |label: &'static str| {
                let url = url.clone();
                async move {
                    let db = super::open(Some(&url)).await.expect("open");
                    let mut forms = stored(&db, "report_forms").await.expect("stored");
                    let mut read = ReportForms::from_stored(&forms).expect("forms");
                    read.rev += 1;
                    read.forms[1].label = label.to_string();
                    forms = read.stored();
                    page_sets(&db, "report_forms", &forms).await;
                    close(&db).await;
                }
            };

            let db = open_with(Some(&url), &env_opts(&[]))
                .await
                .expect("first start");
            assert_eq!(
                stored(&db, "report_forms").await,
                Some(ReportForms::defaults().stored()),
                "the defaults without a file"
            );
            close(&db).await;

            write("Bug");
            let (rev, label, changes, audit) = start(false).await;
            assert_eq!(
                (rev, label.as_str(), changes),
                (2, "Bug", 1),
                "a file set later applies"
            );
            assert_eq!(
                audit,
                [(
                    None,
                    "settings.config".to_string(),
                    Some("report_forms".to_string()),
                    serde_json::json!({
                        "key": "report_forms",
                        "from": "rev 1, 5 categories",
                        "to": "rev 2, 5 categories",
                        "by": "config",
                    })
                )]
            );
            let (rev, _, changes, audit) = start(false).await;
            assert_eq!(
                (rev, changes, audit.len()),
                (2, 0, 1),
                "the same file again"
            );

            page("Glitch").await;
            let (rev, label, changes, _) = start(false).await;
            assert_eq!(
                (rev, label.as_str(), changes),
                (3, "Glitch", 0),
                "the page's change stands"
            );

            write("Defect");
            let (rev, label, changes, audit) = start(false).await;
            assert_eq!(
                (rev, label.as_str(), changes),
                (4, "Defect", 1),
                "a changed file applies"
            );
            assert_eq!(audit.len(), 2);

            page("Glitch").await;
            let (rev, label, changes, _) = start(true).await;
            assert_eq!(
                (rev, label.as_str(), changes),
                (6, "Defect", 1),
                "a pinned file wins"
            );
            let (rev, _, changes, audit) = start(true).await;
            assert_eq!(
                (rev, changes, audit.len()),
                (6, 0, 3),
                "and is written once"
            );
        }
    })
    .await;
    let _ = std::fs::remove_file(&file);
}

#[tokio::test]
async fn a_database_with_edited_forms_starts_fresh_with_the_file() {
    use crate::api::reports::forms::ReportForms;
    let file = std::env::temp_dir().join(format!("rchat_forms_fresh_{}.json", std::process::id()));
    let mut doc = serde_json::to_value(ReportForms::defaults()).expect("json");
    doc["rev"] = serde_json::json!(40);
    doc["forms"][3]["enabled"] = serde_json::json!(false);
    std::fs::write(&file, doc.to_string()).expect("write");
    let path = file.to_str().expect("path").to_string();
    on_each_database("forms_fresh", |url| {
        let path = path.clone();
        async move {
            for round in 0..2 {
                let env = [("REPORT_FORMS_FILE", path.as_str())];
                let db = open_with(Some(&url), &env_opts(&env)).await.expect("start");
                let forms = stored(&db, "report_forms").await.expect("stored");
                let forms = ReportForms::from_stored(&forms).expect("forms");
                assert_eq!(
                    (forms.rev, forms.forms[3].enabled),
                    (1, false),
                    "round {round}"
                );
                assert!(
                    config_audit(&db).await.is_empty(),
                    "a first value is no change"
                );
                close(&db).await;
            }
        }
    })
    .await;
    let _ = std::fs::remove_file(&file);
}

const REPORT_INDEXES: [&str; 9] = [
    "idx_reports_scope",
    "idx_reports_server",
    "idx_reports_reporter",
    "idx_reports_target",
    "idx_reports_closed",
    "idx_reports_form",
    "idx_reports_escalated",
    "idx_report_events_report",
    "idx_report_pace_last",
];

const REPORT_TABLES: [&str; 7] = [
    "automation_cards",
    "fed_report_forwards",
    "report_events",
    "report_mutes",
    "instance_report_mutes",
    "report_pace",
    "reports",
];

async fn old_reports_db(db: &Db) {
    for index in REPORT_INDEXES {
        let stmt = format!("DROP INDEX {index}");
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
    for table in REPORT_TABLES {
        let stmt = format!("DROP TABLE {table}");
        sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
            .execute(db)
            .await
            .expect(&stmt);
    }
    for stmt in [
        "UPDATE settings SET value = '25' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'old-hash', 'text', 'identicon', 4)",
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 5)",
        "INSERT INTO members(server, username, joined_at) VALUES('club', 'alice', 6)",
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 5)",
        "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'old words', 7 FROM channels WHERE server = 'club'",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
}

async fn upgraded_reports_db(db: &Db, run: i64) {
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND display_name = 'Club' AND creator = 'alice' AND created_at = 5").await,
        1
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM members WHERE server = 'club' AND username = 'alice' AND joined_at = 6").await,
        1
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM messages m JOIN channels c ON c.id = m.channel_id WHERE c.server = 'club' AND m.author = 'alice' AND m.content = 'old words' AND m.created_at = 7").await,
        1
    );
    for table in REPORT_TABLES {
        let sql = match is_sqlite(db) {
            true => format!(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = '{table}'"
            ),
            false => format!(
                "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = current_schema() AND table_name = '{table}'"
            ),
        };
        assert_eq!(count(db, &sql).await, 1, "{table}");
    }
    for index in REPORT_INDEXES {
        let sql = match is_sqlite(db) {
            true => format!(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = '{index}'"
            ),
            false => format!(
                "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = '{index}'"
            ),
        };
        assert_eq!(count(db, &sql).await, 1, "{index}");
    }
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM reports").await,
        run,
        "the reports of the run before are still there"
    );
    let id: i64 = sqlx::query("INSERT INTO reports(kind, target_kind, target_key, form, form_label, reason, snapshot, created_at, updated_at) VALUES('instance', 'none', '-', 'bug', 'Report a bug', 'other', '{}', 8, 8) RETURNING id")
        .fetch_one(db)
        .await
        .expect("a report with only the required columns")
        .try_get(0)
        .expect("id");
    assert_eq!(
        count(db, &format!("SELECT COUNT(*) FROM reports WHERE id = {id} AND status = 'open' AND channel_private = 0 AND answers = '[]' AND franking IS NULL AND assignee IS NULL AND resolved_at IS NULL AND form_rev IS NULL AND reason_label IS NULL AND server IS NULL AND reporter IS NULL AND note IS NULL AND action IS NULL AND escalated_from IS NULL AND escalated_to IS NULL")).await,
        1,
        "the defaults"
    );
    for (what, sql) in [
        (
            "an unknown kind",
            "INSERT INTO reports(kind, target_kind, target_key, form, form_label, reason, snapshot, created_at, updated_at) VALUES('other', 'none', '-', 'bug', 'Bug', 'other', '{}', 8, 8)",
        ),
        (
            "an unknown target kind",
            "INSERT INTO reports(kind, target_kind, target_key, form, form_label, reason, snapshot, created_at, updated_at) VALUES('instance', 'channel', '-', 'bug', 'Bug', 'other', '{}', 8, 8)",
        ),
        (
            "a report without its form",
            "INSERT INTO reports(kind, target_kind, target_key, reason, snapshot, created_at, updated_at) VALUES('instance', 'none', '-', 'other', '{}', 8, 8)",
        ),
        (
            "a report on a missing server",
            "INSERT INTO reports(kind, server, target_kind, target_key, form, form_label, reason, snapshot, created_at, updated_at) VALUES('server', 'nowhere', 'user', 'u:bob', 'user', 'User', 'spam', '{}', 8, 8)",
        ),
        (
            "a mute on a missing server",
            "INSERT INTO report_mutes(server, username, muted_by, created_at) VALUES('nowhere', 'bob', 'alice', 8)",
        ),
        (
            "an event without its report",
            "INSERT INTO report_events(report_id, actor, kind, created_at) VALUES(987654, 'alice', 'note', 8)",
        ),
    ] {
        assert!(
            sqlx::query(sql).execute(db).await.is_err(),
            "{what} is refused"
        );
    }
    for target_kind in ["message", "user", "server"] {
        let sql = format!(
            "INSERT INTO reports(kind, server, server_name, target_kind, target_key, form, form_label, reason, snapshot, created_at, updated_at) VALUES('server', 'club', 'Club', '{target_kind}', 'u:alice', 'user', 'Report a user', 'spam', '{{}}', 8, 8) RETURNING id"
        );
        let made: i64 = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_one(db)
            .await
            .expect(target_kind)
            .try_get(0)
            .expect("id");
        let escalated: i64 = sqlx::query("INSERT INTO reports(kind, target_kind, target_key, form, form_label, reason, snapshot, escalated_from, created_at, updated_at) VALUES('instance', 'user', 'u:alice', 'user', 'Report a user', 'spam', '{}', $1, 9, 9) RETURNING id")
            .bind(made)
            .fetch_one(db)
            .await
            .expect("escalated")
            .try_get(0)
            .expect("id");
        sqlx::query("INSERT INTO report_events(report_id, actor, kind, created_at) VALUES($1, 'alice', 'note', 9)")
            .bind(made)
            .execute(db)
            .await
            .expect("event");
        assert_eq!(
            count(db, &format!("SELECT COUNT(*) FROM report_events WHERE report_id = {made} AND detail = '{{}}'")).await,
            1
        );
        sqlx::query("DELETE FROM reports WHERE id = $1")
            .bind(made)
            .execute(db)
            .await
            .expect("delete");
        assert_eq!(
            count(
                db,
                &format!("SELECT COUNT(*) FROM report_events WHERE report_id = {made}")
            )
            .await,
            0,
            "events go with their report"
        );
        assert_eq!(
            count(
                db,
                &format!(
                    "SELECT COUNT(*) FROM reports WHERE id = {escalated} AND escalated_from IS NULL"
                )
            )
            .await,
            1,
            "an escalated report outlives the one it came from"
        );
        sqlx::query("DELETE FROM reports WHERE id = $1")
            .bind(escalated)
            .execute(db)
            .await
            .expect("delete");
    }
    sqlx::query("INSERT INTO report_mutes(server, username, muted_by, created_at) VALUES('club', 'bob', 'alice', 8)")
        .execute(db)
        .await
        .expect("mute");
    assert!(
        sqlx::query("INSERT INTO report_mutes(server, username, muted_by, created_at) VALUES('club', 'bob', 'alice', 9)")
            .execute(db)
            .await
            .is_err(),
        "one mute per server and account"
    );
    sqlx::query("DELETE FROM report_mutes")
        .execute(db)
        .await
        .expect("unmute");
    for at in [8, 9] {
        sqlx::query("INSERT INTO report_pace(reporter, kind, last_at) VALUES('alice', 'server', $1) ON CONFLICT(reporter, kind) DO UPDATE SET last_at = excluded.last_at")
            .bind(at)
            .execute(db)
            .await
            .expect("pace");
    }
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM report_pace WHERE reporter = 'alice' AND kind = 'server' AND last_at = 9").await,
        1
    );
    sqlx::query("DELETE FROM report_pace")
        .execute(db)
        .await
        .expect("pace");
    sqlx::query("INSERT INTO instance_report_mutes(username, created_at) VALUES('bob', 8) ON CONFLICT(username) DO NOTHING")
        .execute(db)
        .await
        .expect("instance mute");
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM instance_report_mutes").await,
        1
    );
    assert_eq!(
        count(
            db,
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'schema_version'"
        )
        .await,
        SCHEMA_VERSION
    );
}

#[tokio::test]
async fn report_tables_are_added_to_an_old_database() {
    const { assert!(SCHEMA_VERSION >= 26) };
    on_each_database("report_tables_upgrade", |url| async move {
        let db = open(Some(&url)).await.expect("open");
        old_reports_db(&db).await;
        close(&db).await;
        for run in 0..2 {
            let db = open(Some(&url)).await.expect("upgrade");
            upgraded_reports_db(&db, run).await;
            close(&db).await;
        }
    })
    .await;
}

/// A database as schema 26 left it: no `servers.public_read`, with a server without a password,
/// one with a password, their members and a message.
async fn old_public_read_db(db: &Db) {
    for stmt in [
        "ALTER TABLE servers DROP COLUMN public_read",
        "UPDATE settings SET value = '26' WHERE key = 'schema_version'",
        "DELETE FROM settings WHERE key IN ('public_reading', 'env:public_reading', 'env_at:public_reading')",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 5)",
        "INSERT INTO servers(name, display_name, creator, member_count, created_at) VALUES('club', 'Club', 'alice', 1, 7)",
        "INSERT INTO servers(name, display_name, creator, password_hash, member_count, upload_expiry, created_at) VALUES('vault', 'Vault', 'alice', 'hash', 1, 3600, 8)",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('club', 'alice', 1, 7), ('vault', 'alice', 1, 8)",
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 7)",
        "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'kept', 9 FROM channels WHERE server = 'club'",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
}

/// A server row as the schema before `public_read` kept it.
type OldServer = (
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
    Option<i64>,
);

async fn public_read_upgrade(url: &str) {
    let db = open_started(Some(url)).await.expect("open");
    old_public_read_db(&db).await;
    assert_eq!(count(&db, STORED_SCHEMA).await, 26);
    let before: Vec<OldServer> =
        sqlx::query("SELECT name, display_name, creator, password_hash, member_count, upload_expiry FROM servers ORDER BY name")
            .fetch_all(&db)
            .await
            .expect("servers")
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("name"),
                    r.try_get(1).expect("display"),
                    r.try_get(2).expect("creator"),
                    r.try_get(3).expect("hash"),
                    r.try_get(4).expect("count"),
                    r.try_get(5).expect("expiry"),
                )
            })
            .collect();
    assert_eq!(before.len(), 3, "the built-in server and the two old ones");
    close(&db).await;
    for round in 0..2 {
        let db = open_started(Some(url)).await.expect("upgrade");
        assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
        const { assert!(SCHEMA_VERSION >= 27) };
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM servers WHERE public_read IS NULL"
            )
            .await,
            3,
            "start {round}: every old server follows the instance"
        );
        let after: Vec<OldServer> =
            sqlx::query("SELECT name, display_name, creator, password_hash, member_count, upload_expiry FROM servers ORDER BY name")
                .fetch_all(&db)
                .await
                .expect("servers")
                .iter()
                .map(|r| {
                    (
                        r.try_get(0).expect("name"),
                        r.try_get(1).expect("display"),
                        r.try_get(2).expect("creator"),
                        r.try_get(3).expect("hash"),
                        r.try_get(4).expect("count"),
                        r.try_get(5).expect("expiry"),
                    )
                })
                .collect();
        assert_eq!(
            after, before,
            "start {round}: the old rows are as they were"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM messages WHERE content = 'kept' AND author = 'alice'"
            )
            .await,
            1
        );
        assert_eq!(count(&db, "SELECT COUNT(*) FROM members").await, 2);
        assert_eq!(
            stored(&db, "public_reading").await.as_deref(),
            Some("1"),
            "start {round}: the operator control starts on"
        );
        close(&db).await;
    }
    let db = open_started(Some(url)).await.expect("open");
    sqlx::query("UPDATE servers SET public_read = 1 WHERE name = 'vault'")
        .execute(&db)
        .await
        .expect("an owner turns it on");
    sqlx::query("UPDATE servers SET public_read = 0 WHERE name = 'club'")
        .execute(&db)
        .await
        .expect("an owner turns it off");
    close(&db).await;
    let db = open_started(Some(url)).await.expect("restart");
    assert_eq!(
        count(&db, "SELECT public_read FROM servers WHERE name = 'vault'").await,
        1,
        "a set option survives a restart"
    );
    assert_eq!(
        count(&db, "SELECT public_read FROM servers WHERE name = 'club'").await,
        0
    );
    close(&db).await;
}

#[tokio::test]
async fn public_read_is_added_to_an_old_database() {
    on_each_database("public_read_upgrade", |url| async move {
        public_read_upgrade(&url).await;
    })
    .await;
}

#[tokio::test]
async fn the_public_reading_control_is_added_to_an_old_database() {
    controls_reach_an_old_database(
        "reading_control",
        &["public_reading"],
        &["1"],
        &[("PUBLIC_READING", "off", "0")],
    )
    .await;
}

#[tokio::test]
async fn the_default_servers_control_is_added_to_an_old_database() {
    controls_reach_an_old_database(
        "default_servers_control",
        &["default_servers"],
        &["rchat"],
        &[("DEFAULT_SERVERS", " Lobby, rchat ", "lobby,rchat")],
    )
    .await;
}

#[tokio::test]
async fn the_builtin_server_is_made_once_and_stays_removed() {
    on_each_database("builtin_state", |url| async move {
        let named = "SELECT COUNT(*) FROM servers WHERE name = 'rchat' AND display_name = 'Town'";
        let db = open(Some(&url)).await.expect("fresh");
        assert_eq!(stored(&db, BUILTIN_STATE).await.as_deref(), Some("kept"));
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM channels WHERE server = 'rchat'").await,
            1
        );
        sqlx::query("DELETE FROM settings WHERE key = $1")
            .bind(BUILTIN_STATE)
            .execute(&db)
            .await
            .expect("a database from before the row");
        sqlx::query("UPDATE servers SET display_name = 'Town' WHERE name = 'rchat'")
            .execute(&db)
            .await
            .expect("renamed");
        add_member(&db, "rchat", "alice", 0, 0, 5).await;
        close(&db).await;
        for round in 0..2 {
            let db = open(Some(&url)).await.expect("upgrade");
            assert_eq!(
                stored(&db, BUILTIN_STATE).await.as_deref(),
                Some("kept"),
                "start {round}"
            );
            assert_eq!(count(&db, named).await, 1, "start {round}: kept as it was");
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM members WHERE server = 'rchat' AND username = 'alice'"
                )
                .await,
                1,
                "start {round}"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM channels WHERE server = 'rchat'").await,
                1,
                "start {round}"
            );
            close(&db).await;
        }
        let db = open(Some(&url)).await.expect("run");
        sqlx::query("DELETE FROM servers WHERE name = 'rchat'")
            .execute(&db)
            .await
            .expect("deleted");
        page_sets(&db, BUILTIN_STATE, "removed").await;
        close(&db).await;
        for round in 0..2 {
            let db = open(Some(&url)).await.expect("restart");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers").await,
                0,
                "start {round}: not made again"
            );
            assert_eq!(
                stored(&db, BUILTIN_STATE).await.as_deref(),
                Some("removed"),
                "start {round}"
            );
            assert_eq!(
                crate::api::Settings::load(&db).await.builtin_server,
                crate::api::policy::Builtin::Removed
            );
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn the_calls_control_is_added_to_an_old_database() {
    controls_reach_an_old_database(
        "calls_control",
        &["calls"],
        &["1"],
        &[("FEATURE_CALLS", "off", "0")],
    )
    .await;
}

#[tokio::test]
async fn the_incoming_webhooks_control_is_added_to_an_old_database() {
    controls_reach_an_old_database(
        "incoming_control",
        &["incoming_webhooks"],
        &["1"],
        &[("FEATURE_INCOMING_WEBHOOKS", "off", "0")],
    )
    .await;
}

async fn old_privacy_db(db: &Db) {
    for stmt in [
        "ALTER TABLE privacy DROP COLUMN profile",
        "DELETE FROM settings WHERE key = 'profile_visibility' OR key LIKE 'env%'",
        "UPDATE settings SET value = '28' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, bio, created_at) VALUES('alice', 'Alice', 'old-hash', 'text', 'identicon', 'old bio', 7)",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('bob', 'Bob', 'old-hash', 'text', 'identicon', 8)",
        "INSERT INTO privacy(username, dms, friend_requests) VALUES('bob', 'friends', 'servers')",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
}

async fn upgraded_privacy_db(db: &Db, choice: Option<&str>) {
    assert_eq!(count(db, STORED_SCHEMA).await, SCHEMA_VERSION);
    let row =
        sqlx::query("SELECT dms, friend_requests, profile FROM privacy WHERE username = 'bob'")
            .fetch_one(db)
            .await
            .expect("bob's privacy");
    let kept: (String, String, Option<String>) = (
        row.try_get(0).expect("dms"),
        row.try_get(1).expect("friend_requests"),
        row.try_get(2).expect("profile"),
    );
    assert_eq!(
        kept,
        (
            "friends".to_string(),
            "servers".to_string(),
            choice.map(str::to_string)
        )
    );
    assert_eq!(count(db, "SELECT COUNT(*) FROM privacy").await, 1);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM users WHERE username = 'alice' AND bio = 'old bio' AND created_at = 7"
        )
        .await,
        1
    );
    assert_eq!(
        stored(db, "profile_visibility").await.as_deref(),
        Some("shared")
    );
    assert_eq!(
        crate::api::Settings::load(db).await.profile_visibility,
        crate::api::access::subjects::Level::Shared
    );
    let privacy = crate::api::friends::privacy_of(db, "bob")
        .await
        .expect("privacy");
    assert_eq!(
        serde_json::to_value(privacy).expect("json"),
        serde_json::json!({
            "dms": "friends",
            "friend_requests": "servers",
            "profile": choice.unwrap_or("default"),
            "profile_remote": "known",
        })
    );
}

async fn privacy_upgrade(url: &str) {
    let db = open(Some(url)).await.expect("open");
    old_privacy_db(&db).await;
    assert!(
        count(&db, STORED_SCHEMA).await < SCHEMA_VERSION,
        "the old database is at 28, P2P backups"
    );
    close(&db).await;
    reopen_twice(Some(url), async |db: Db| {
        upgraded_privacy_db(&db, None).await;
    })
    .await;
    let db = open(Some(url)).await.expect("open");
    sqlx::query("UPDATE privacy SET profile = 'friends' WHERE username = 'bob'")
        .execute(&db)
        .await
        .expect("choose");
    close(&db).await;
    let db = open(Some(url)).await.expect("restart");
    upgraded_privacy_db(&db, Some("friends")).await;
    close(&db).await;
}

#[tokio::test]
async fn profile_choice_is_added_to_an_old_database() {
    on_each_database("privacy_upgrade", |url| async move {
        privacy_upgrade(&url).await;
    })
    .await;
}

#[tokio::test]
async fn the_profile_visibility_control_reaches_an_old_database() {
    controls_reach_an_old_database(
        "visibility_control",
        &["profile_visibility"],
        &["shared"],
        &[("PROFILE_VISIBILITY", " Everyone ", "everyone")],
    )
    .await;
}

/// A database as schema 31 left it: no `servers.members_visible`, with a server without a
/// password, a password server that closed its voice to guests, a member and a message.
async fn old_member_privacy_db(db: &Db) {
    for stmt in [
        "ALTER TABLE servers DROP COLUMN members_visible",
        "UPDATE settings SET value = '31' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 5)",
        "INSERT INTO servers(name, display_name, creator, member_count, created_at) VALUES('club', 'Club', 'alice', 1, 7)",
        "INSERT INTO servers(name, display_name, creator, password_hash, member_count, public_read, guest_voice, created_at) VALUES('vault', 'Vault', 'alice', 'hash', 1, 1, 0, 8)",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('club', 'alice', 1, 7), ('vault', 'alice', 1, 8)",
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 7)",
        "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'kept', 9 FROM channels WHERE server = 'club'",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
}

/// A server row as the schema before `members_visible` kept it.
type ServerBefore = (
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
    Option<i64>,
    i64,
);

async fn servers_before(db: &Db) -> Vec<ServerBefore> {
    sqlx::query("SELECT name, display_name, creator, password_hash, member_count, public_read, guest_voice FROM servers ORDER BY name")
        .fetch_all(db)
        .await
        .expect("servers")
        .iter()
        .map(|r| {
            (
                r.try_get(0).expect("name"),
                r.try_get(1).expect("display"),
                r.try_get(2).expect("creator"),
                r.try_get(3).expect("hash"),
                r.try_get(4).expect("count"),
                r.try_get(5).expect("public_read"),
                r.try_get(6).expect("guest_voice"),
            )
        })
        .collect()
}

#[tokio::test]
async fn member_privacy_is_added_to_an_old_database() {
    on_each_database("member_privacy_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        old_member_privacy_db(&db).await;
        assert_eq!(count(&db, STORED_SCHEMA).await, 31);
        let before = servers_before(&db).await;
        assert_eq!(before.len(), 3, "the built-in server and the two old ones");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            const { assert!(SCHEMA_VERSION >= 32) };
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM servers WHERE members_visible = 1"
                )
                .await,
                3,
                "start {round}: every old server shows its members"
            );
            assert_eq!(
                servers_before(&db).await,
                before,
                "start {round}: the old rows are as they were"
            );
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM messages WHERE content = 'kept' AND author = 'alice'"
                )
                .await,
                1
            );
            assert_eq!(count(&db, "SELECT COUNT(*) FROM members").await, 2);
            close(&db).await;
        }
        let db = open_started(Some(&url)).await.expect("open");
        sqlx::query("UPDATE servers SET members_visible = 0 WHERE name = 'vault'")
            .execute(&db)
            .await
            .expect("an owner turns it off");
        sqlx::query(
            "INSERT INTO servers(name, display_name, created_at) VALUES('fresh', 'Fresh', 9)",
        )
        .execute(&db)
        .await
        .expect("a new server");
        close(&db).await;
        let db = open_started(Some(&url)).await.expect("restart");
        assert_eq!(
            count(
                &db,
                "SELECT members_visible FROM servers WHERE name = 'vault'"
            )
            .await,
            0,
            "a set option survives a restart"
        );
        assert_eq!(
            count(
                &db,
                "SELECT members_visible FROM servers WHERE name = 'fresh'"
            )
            .await,
            1,
            "a new server shows its members"
        );
        close(&db).await;
    })
    .await;
}

#[tokio::test]
async fn the_profile_choices_control_reaches_an_old_database() {
    controls_reach_an_old_database(
        "profile_choices_control",
        &["profile_choices"],
        &["any"],
        &[("PROFILE_CHOICES", "narrower", "narrower")],
    )
    .await;
}

async fn index_count(db: &Db, name: &str) -> i64 {
    let sql = match is_sqlite(db) {
        true => {
            format!("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = '{name}'")
        }
        false => format!(
            "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = '{name}'"
        ),
    };
    count(db, &sql).await
}

#[tokio::test]
async fn the_dm_author_index_is_added_to_an_old_database() {
    on_each_database("dm_author_index", |url| async move {
        let db = open(Some(&url)).await.expect("open");
        for stmt in [
            "DROP INDEX idx_messages_dm_author",
            "DROP INDEX idx_users_display_lower",
            "UPDATE settings SET value = '28' WHERE key = 'schema_version'",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'old-hash', 'text', 'identicon', 7)",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('bob', 'Bob', 'old-hash', 'text', 'identicon', 8)",
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
            "INSERT INTO messages(dm_id, author, content, created_at) SELECT id, 'bob', 'old dm', 9 FROM dms",
        ] {
            sqlx::query(stmt).execute(&db).await.expect(stmt);
        }
        sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'alice', 'old', 9)")
            .bind(general_id(&db).await)
            .execute(&db)
            .await
            .expect("channel message");
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(index_count(&db, "idx_messages_dm_author").await, 1);
            assert_eq!(index_count(&db, "idx_users_display_lower").await, 1);
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM messages m JOIN dms d ON d.id = m.dm_id WHERE m.author = 'bob' AND m.content = 'old dm' AND d.user_a = 'alice' AND d.user_b = 'bob'"
                )
                .await,
                1
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'old'").await,
                1
            );
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn the_thread_indexes_are_added_to_an_old_database() {
    on_each_database("thread_indexes", |url| async move {
        let db = open(Some(&url)).await.expect("open");
        for stmt in [
            "DROP INDEX idx_messages_channel_threads",
            "DROP INDEX idx_messages_dm_threads",
            "UPDATE settings SET value = '52' WHERE key = 'schema_version'",
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
            "INSERT INTO messages(dm_id, author, content, created_at) SELECT id, 'alice', 'dm root', 9 FROM dms",
            "INSERT INTO messages(dm_id, thread_root_id, author, content, created_at) SELECT dm_id, id, 'bob', 'dm reply', 10 FROM messages WHERE content = 'dm root'",
        ] {
            sqlx::query(stmt).execute(&db).await.expect(stmt);
        }
        let general = general_id(&db).await;
        sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'alice', 'root', 9)")
            .bind(general)
            .execute(&db)
            .await
            .expect("channel root");
        sqlx::query("INSERT INTO messages(channel_id, thread_root_id, author, content, created_at) SELECT channel_id, id, 'bob', 'reply', 10 FROM messages WHERE content = 'root'")
            .execute(&db)
            .await
            .expect("channel reply");
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            for index in ["idx_messages_channel_threads", "idx_messages_dm_threads"] {
                assert_eq!(index_count(&db, index).await, 1, "{index}");
            }
            for (sql, want) in [
                ("SELECT COUNT(*) FROM messages WHERE thread_root_id IS NOT NULL", 2),
                (
                    "SELECT COUNT(*) FROM messages r JOIN messages m ON m.id = r.thread_root_id WHERE r.content = 'dm reply' AND m.content = 'dm root' AND r.dm_id = m.dm_id",
                    1,
                ),
                (
                    "SELECT COUNT(*) FROM messages r JOIN messages m ON m.id = r.thread_root_id WHERE r.content = 'reply' AND m.content = 'root' AND r.channel_id = m.channel_id",
                    1,
                ),
            ] {
                assert_eq!(count(&db, sql).await, want, "{sql}");
            }
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn the_strict_file_names_control_is_added_to_an_old_database() {
    controls_reach_an_old_database(
        "strict_names_control",
        &["profanity_strict_file_names"],
        &["0"],
        &[("PROFANITY_STRICT_FILE_NAMES", "on", "1")],
    )
    .await;
}

/// A database as schema 29 left it: no `servers.guest_voice`, with a server without a password,
/// one with a password and public reading on, their members, a voice channel and a message.
async fn old_guest_voice_db(db: &Db) {
    for stmt in [
        "ALTER TABLE servers DROP COLUMN guest_voice",
        "UPDATE settings SET value = '29' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 5)",
        "INSERT INTO servers(name, display_name, creator, member_count, created_at) VALUES('club', 'Club', 'alice', 1, 7)",
        "INSERT INTO servers(name, display_name, creator, password_hash, member_count, public_read, created_at) VALUES('vault', 'Vault', 'alice', 'hash', 1, 1, 8)",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('club', 'alice', 1, 7), ('vault', 'alice', 1, 8)",
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 7)",
        "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'talk', 'voice', 7)",
        "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'kept', 9 FROM channels WHERE server = 'club' AND kind = 'text'",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
}

/// A server row as the schema before `guest_voice` kept it.
type OldVoiceServer = (
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
    Option<i64>,
);

async fn old_voice_servers(db: &Db) -> Vec<OldVoiceServer> {
    sqlx::query("SELECT name, display_name, creator, password_hash, member_count, public_read FROM servers ORDER BY name")
        .fetch_all(db)
        .await
        .expect("servers")
        .iter()
        .map(|r| {
            (
                r.try_get(0).expect("name"),
                r.try_get(1).expect("display"),
                r.try_get(2).expect("creator"),
                r.try_get(3).expect("hash"),
                r.try_get(4).expect("count"),
                r.try_get(5).expect("reading"),
            )
        })
        .collect()
}

async fn guest_voice_upgrade(url: &str) {
    let db = open_started(Some(url)).await.expect("open");
    old_guest_voice_db(&db).await;
    assert_eq!(count(&db, STORED_SCHEMA).await, 29);
    let before = old_voice_servers(&db).await;
    assert_eq!(before.len(), 3, "the built-in server and the two old ones");
    close(&db).await;
    for round in 0..2 {
        let db = open_started(Some(url)).await.expect("upgrade");
        assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
        const { assert!(SCHEMA_VERSION >= 30) };
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM servers WHERE guest_voice = 1").await,
            3,
            "start {round}: guests keep voice in every old server"
        );
        assert_eq!(
            old_voice_servers(&db).await,
            before,
            "start {round}: the old rows are as they were"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM messages WHERE content = 'kept' AND author = 'alice'"
            )
            .await,
            1
        );
        assert_eq!(count(&db, "SELECT COUNT(*) FROM members").await, 2);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM channels WHERE kind = 'voice'").await,
            1
        );
        close(&db).await;
    }
    let db = open_started(Some(url)).await.expect("open");
    sqlx::query("INSERT INTO servers(name, display_name, creator, created_at) VALUES('fresh', 'Fresh', 'alice', 10)")
        .execute(&db)
        .await
        .expect("a new server");
    assert_eq!(
        count(&db, "SELECT guest_voice FROM servers WHERE name = 'fresh'").await,
        1,
        "on by default for new servers"
    );
    sqlx::query("UPDATE servers SET guest_voice = 0 WHERE name = 'club'")
        .execute(&db)
        .await
        .expect("an owner turns it off");
    close(&db).await;
    let db = open_started(Some(url)).await.expect("restart");
    assert_eq!(
        count(&db, "SELECT guest_voice FROM servers WHERE name = 'club'").await,
        0,
        "a set option survives a restart"
    );
    assert_eq!(
        count(&db, "SELECT guest_voice FROM servers WHERE name = 'vault'").await,
        1
    );
    close(&db).await;
}

#[tokio::test]
async fn guest_voice_is_added_to_an_old_database() {
    on_each_database("guest_voice_upgrade", |url| async move {
        guest_voice_upgrade(&url).await;
    })
    .await;
}

/// Every message as (id, channel, dm, thread root, author, content, kind, sent), by id.
type MessageRow = (
    i64,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    String,
    String,
    String,
    i64,
);

async fn message_rows(db: &Db) -> Vec<MessageRow> {
    sqlx::query("SELECT id, channel_id, dm_id, thread_root_id, author, content, kind, created_at FROM messages ORDER BY id")
        .fetch_all(db)
        .await
        .expect("messages")
        .iter()
        .map(|r| {
            (
                r.try_get(0).expect("id"),
                r.try_get(1).expect("channel"),
                r.try_get(2).expect("dm"),
                r.try_get(3).expect("root"),
                r.try_get(4).expect("author"),
                r.try_get(5).expect("content"),
                r.try_get(6).expect("kind"),
                r.try_get(7).expect("sent"),
            )
        })
        .collect()
}

async fn old_channel_search_db(db: &Db) -> i64 {
    if is_sqlite(db) {
        without_channel_index(db).await;
    } else {
        for stmt in [
            "DROP TRIGGER messages_search_root ON messages",
            "DROP TRIGGER messages_search_root_inserted ON messages",
            "DROP TRIGGER messages_search_replies ON messages",
            "DROP FUNCTION rchat_message_root_date()",
            "DROP FUNCTION rchat_finish_reply_date()",
            "DROP FUNCTION rchat_update_reply_dates()",
            "DROP INDEX idx_messages_channel_text",
            "DROP FUNCTION rchat_search_grams(text)",
            "DELETE FROM settings WHERE key = 'messages_fts_channel_next'",
        ] {
            sqlx::query(stmt)
                .execute(db)
                .await
                .expect("predecessor schema");
        }
    }
    sqlx::query("ALTER TABLE messages DROP COLUMN search_root_at")
        .execute(db)
        .await
        .expect("predecessor messages");
    let general = general_id(db).await;
    for stmt in [
        "UPDATE settings SET value = '33' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 5)",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('bob', 'Bob', 'x', 'text', 'identicon', 6)",
        "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
        "INSERT INTO messages(dm_id, author, content, created_at) SELECT id, 'bob', 'old weekly dm', 9 FROM dms",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
    let mut root = 0;
    for n in 0..3 {
        root = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'alice', $2, 10) RETURNING id")
            .bind(general)
            .bind(format!("old weekly notes {n}"))
            .fetch_one(db)
            .await
            .expect("channel message")
            .try_get(0)
            .expect("id");
    }
    for (root, content, kind) in [(Some(root), "old weekly reply", "user"), (None, "", "join")] {
        sqlx::query("INSERT INTO messages(channel_id, thread_root_id, author, content, kind, created_at) VALUES($1, $2, 'bob', $3, $4, 11)")
            .bind(general)
            .bind(root)
            .bind(content)
            .bind(kind)
            .execute(db)
            .await
            .expect("reply and system message");
    }
    general
}

async fn channel_search_upgrade(url: &str) {
    let db = open_started(Some(url)).await.expect("open");
    let general = old_channel_search_db(&db).await;
    assert_eq!(count(&db, STORED_SCHEMA).await, 33);
    let before = message_rows(&db).await;
    assert_eq!(before.len(), 6);
    let top = before.last().expect("rows").0;
    let sqlite = is_sqlite(&db);
    close(&db).await;
    for round in 0..2 {
        let db = open_started(Some(url)).await.expect("upgrade");
        assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
        const { assert!(SCHEMA_VERSION >= 34) };
        assert_eq!(message_rows(&db).await, before, "start {round}: old rows");
        if !sqlite {
            assert!(!has_channel_index(&db).await.expect("readiness"));
        }
        match sqlite {
            true => {
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'search_postings'").await,
                    1
                );
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'search_message_%'").await,
                    5
                );
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM search_positions").await,
                    128
                );
                assert_eq!(
                    count(&db, "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'messages_fts_channel_next'").await,
                    top,
                    "start {round}: the old messages wait for the build"
                );
                assert!(!has_channel_index(&db).await.expect("readiness"));
                assert!(
                    super::channel_index::tests::hits(&db, "old weekly", general)
                        .await
                        .is_empty()
                );
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH '\"old weekly\"'").await,
                    5,
                    "the existing index keeps every message"
                );
            }
            false => assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM pg_class WHERE relname = 'search_postings'"
                )
                .await,
                0
            ),
        }
        close(&db).await;
    }
    let db = open_started(Some(url)).await.expect("open");
    if !sqlite {
        build_channel_index(&db).await.expect("backfill");
        assert!(has_channel_index(&db).await.expect("readiness"));
        assert_eq!(
            count(
                &db,
                "SELECT search_root_at FROM messages WHERE thread_root_id IS NOT NULL"
            )
            .await,
            10
        );
        close(&db).await;
        return;
    }
    while !build_step(&db, 2).await.expect("batch") {}
    assert!(has_channel_index(&db).await.expect("readiness"));
    let channel: Vec<i64> = before
        .iter()
        .filter(|row| row.1 == Some(general) && !row.5.is_empty())
        .map(|row| row.0)
        .collect();
    assert_eq!(channel.len(), 4);
    assert_eq!(
        super::channel_index::tests::hits(&db, "old weekly", general).await,
        channel
    );
    assert_eq!(message_rows(&db).await, before);
    close(&db).await;
    let db = open_started(Some(url)).await.expect("restart");
    assert!(has_channel_index(&db).await.expect("readiness"));
    assert_eq!(
        super::channel_index::tests::hits(&db, "old weekly", general).await,
        channel
    );
    close(&db).await;
}

#[tokio::test]
async fn the_channel_search_index_is_added_to_an_old_database() {
    on_each_database("channel_search_upgrade", |url| async move {
        channel_search_upgrade(&url).await;
    })
    .await;
}

async fn guest_participation_upgrade(url: &str) {
    let db = open_started(Some(url)).await.expect("open");
    for sql in [
        "DROP TABLE widgets",
        "DROP TABLE guest_chat_sessions",
        "ALTER TABLE servers DROP COLUMN guest_voice_opt_in",
        "ALTER TABLE servers DROP COLUMN guest_chat_opt_in",
        "UPDATE settings SET value = '34' WHERE key = 'schema_version'",
        "DELETE FROM settings WHERE key IN ('guest_chat_enabled', 'guest_voice_enabled')",
        "INSERT INTO servers(name, display_name, guest_voice, created_at) VALUES('quiet', 'Quiet', 0, 3), ('talk', 'Talk', 1, 4)",
    ] {
        sqlx::query(sql).execute(&db).await.expect(sql);
    }
    assert_eq!(count(&db, STORED_SCHEMA).await, 34);
    close(&db).await;
    for round in 0..2 {
        let kept = i64::from(round == 1);
        let db = open_started(Some(url)).await.expect("upgrade");
        assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
        assert_eq!(index_count(&db, "widgets_server_id").await, 1);
        assert_eq!(index_count(&db, "guest_chat_address").await, 1);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM settings WHERE key IN ('guest_chat_enabled', 'guest_voice_enabled') AND value = '0'").await,
            2,
            "{round}: both site switches start off"
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM servers WHERE (name = 'quiet' AND display_name = 'Quiet' AND guest_voice = 0 AND created_at = 3) OR (name = 'talk' AND display_name = 'Talk' AND guest_voice = 1 AND created_at = 4)").await,
            2,
            "{round}: the old rows"
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'quiet' AND guest_voice_opt_in = 0 AND guest_chat_opt_in = 0").await,
            1,
            "{round}: an explicit denial stays a denial"
        );
        assert_eq!(
            count(
                &db,
                "SELECT guest_voice_opt_in FROM servers WHERE name = 'talk'"
            )
            .await,
            kept,
            "{round}: the legacy default is not consent, a later choice survives"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM servers WHERE guest_chat_opt_in <> 0"
            )
            .await,
            0
        );
        assert_eq!(count(&db, "SELECT COUNT(*) FROM widgets").await, kept);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM guest_chat_sessions").await,
            kept
        );
        if round == 0 {
            for sql in [
                "INSERT INTO channels(server, name, kind, created_at) VALUES('talk', 'voice room', 'voice', 0)",
                "INSERT INTO widgets(id, server, channel_id, mode, enabled, composer, origins, revision) SELECT 'test', 'talk', id, 'voice', 1, 0, '[]', 'rev' FROM channels WHERE server = 'talk'",
                "INSERT INTO guest_chat_sessions(secret, server, author, address, last_used) VALUES('secret', 'talk', 'guest', 'address', 0)",
            ] {
                sqlx::query(sql).execute(&db).await.expect(sql);
            }
            let state = crate::state::AppState::new(
                db.clone(),
                crate::ws::Hub::new(),
                None,
                None,
                crate::instance::Instance::ephemeral(),
            );
            NewUser::plain("manager").hash("x").add(&db).await;
            add_member(&db, "talk", "manager", 1, 0, 0).await;
            let site = |on: bool| serde_json::json!({ "guest_voice_enabled": on });
            crate::api::test_util::site_sets(&state, site(true)).await;
            crate::api::test_util::set_guest_voice(&state, "manager", "talk", true)
                .await
                .expect("manager opt-in");
            crate::api::test_util::site_sets(&state, site(false)).await;
            sqlx::query(
                "INSERT INTO servers(name, display_name, created_at) VALUES('fresh', 'Fresh', 0)",
            )
            .execute(&db)
            .await
            .expect("new server");
        }
        close(&db).await;
    }
}

#[tokio::test]
async fn guest_participation_requires_explicit_choices_across_restarts() {
    on_each_database("guest_participation_upgrade", |url| async move {
        guest_participation_upgrade(&url).await;
    })
    .await;
}

#[tokio::test]
async fn existing_previews_stay_visible_on_upgrade_and_a_visibility_change_survives_restart() {
    on_each_database("preview_visibility_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("old db");
        let cid = general_id(&db).await;
        let mid: i64 = sqlx::query_scalar("INSERT INTO messages(channel_id,author,content,created_at) VALUES($1,'alice','history',1) RETURNING id").bind(cid).fetch_one(&db).await.expect("existing history");
        sqlx::query("ALTER TABLE messages DROP COLUMN embeds_hidden").execute(&db).await.expect("old layout");
        sqlx::query("UPDATE settings SET value = '89' WHERE key = 'schema_version'").execute(&db).await.expect("old version");
        close(&db).await;
        for hidden in 0..=1 {
            let db = open_started(Some(&url)).await.expect("startup");
            assert_eq!(count(&db, &format!("SELECT embeds_hidden FROM messages WHERE id = {mid} AND content = 'history' AND no_previews = 0")).await,hidden);
            sqlx::query("UPDATE messages SET embeds_hidden = 1 WHERE id = $1").bind(mid).execute(&db).await.expect("hide");
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn text_only_preserves_channels_and_existing_messages() {
    on_each_database("text_only_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let cid = general_id(&db).await;
        let mid: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'alice', 'history', 1) RETURNING id")
            .bind(cid).fetch_one(&db).await.expect("message").get(0);
        for sql in [
            "ALTER TABLE channels DROP COLUMN text_only",
            "ALTER TABLE messages DROP COLUMN no_previews",
            "UPDATE settings SET value = '41' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect("old schema");
        }
        close(&db).await;
        for expected in 0..=1 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, &format!("SELECT text_only FROM channels WHERE id = {cid}")).await, expected);
            assert_eq!(count(&db, &format!("SELECT no_previews FROM messages WHERE id = {mid} AND content = 'history'")).await, 0);
            sqlx::query("UPDATE channels SET text_only = 1 WHERE id = $1").bind(cid).execute(&db).await.expect("set");
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn channel_overwrites_are_added_to_an_old_database() {
    on_each_database("overwrites_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let cid = general_id(&db).await;
        let rules = format!(
            "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history, restrict_set) VALUES({cid}, 'u:bob', 1, 0, 1, 1), ({cid}, 'r:7', 0, 0, 0, 1)"
        );
        for sql in [
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 3)",
            rules.as_str(),
            "ALTER TABLE channel_perms DROP COLUMN allow",
            "ALTER TABLE channel_perms DROP COLUMN deny",
            "ALTER TABLE channel_perms DROP COLUMN mode",
            "ALTER TABLE servers DROP COLUMN everyone_perms",
            "UPDATE settings SET value = '51' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                .execute(&db)
                .await
                .expect(sql);
        }
        assert_eq!(count(&db, STORED_SCHEMA).await, 51);
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND display_name = 'Club' AND created_at = 3").await,
                1,
                "{round}: the old server"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE everyone_perms IS NULL").await,
                2 - round,
                "{round}: no server stores what everyone holds until it is changed"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM channel_perms WHERE allow = 0 AND deny = 0 AND mode = 'override' AND restrict_set = 1 AND ((subject = 'u:bob' AND can_view = 1 AND can_send = 0 AND can_read_history = 1) OR (subject = 'r:7' AND can_view = 0 AND can_send = 0 AND can_read_history = 0))").await,
                2,
                "{round}: the old rules keep their flags and get no masks"
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {} FROM channel_perms cp WHERE cp.channel_id = $1 ORDER BY cp.subject",
                perm_columns("cp")
            )))
            .bind(cid)
            .fetch_all(&db)
            .await
            .expect("rules");
            let read: Vec<(String, u64, u64, bool)> = rows
                .iter()
                .map(|r| {
                    let row = perm_row(r, 0).expect("row");
                    let (ow, mode) = row.evaluated();
                    let merge = mode == rchat_perms::eval::Mode::Merge;
                    (row.subject, ow.allow, ow.deny, merge)
                })
                .collect();
            use rchat_perms::masks::{HISTORY, SEND_GROUP, VIEW};
            let old = [
                ("r:7".to_string(), 0, VIEW | SEND_GROUP | HISTORY, false),
                ("u:bob".to_string(), VIEW | HISTORY, SEND_GROUP, true),
            ];
            assert_eq!(
                read[read.len() - 2..],
                old,
                "{round}: the old rules read as their flags"
            );
            assert_eq!(read.len() as i64, 2 + round);
            if round == 0 {
                let stored = format!(
                    "INSERT INTO channel_perms(channel_id, subject, allow, deny, mode) VALUES({cid}, 'everyone', 0, 262144, 'override')"
                );
                for sql in [
                    "UPDATE servers SET everyone_perms = 131072 WHERE name = 'club'",
                    stored.as_str(),
                ] {
                    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                        .execute(&db)
                        .await
                        .expect(sql);
                }
                let refused = sqlx::query(sqlx::AssertSqlSafe(format!(
                    "INSERT INTO channel_perms(channel_id, subject, mode) VALUES({cid}, 'u:carol', 'both')"
                )))
                .execute(&db)
                .await;
                assert!(refused.is_err(), "a rule has one of the two modes");
            } else {
                assert_eq!(
                    count(&db, "SELECT everyone_perms FROM servers WHERE name = 'club'").await,
                    131072
                );
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM channel_perms WHERE subject = 'everyone' AND allow = 0 AND deny = 262144 AND mode = 'override' AND can_view = 1 AND can_send = 1 AND can_read_history = 1").await,
                    1,
                    "a rule written with masks survives the next start"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn pin_and_slow_mode_bits_are_granted_to_an_old_database() {
    on_each_database("split_grants_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let (channels, messages, kick) = (
            Perm::ManageChannels as i64,
            Perm::DeleteMessages as i64,
            Perm::Kick as i64,
        );
        let (pin, bypass) = (Perm::PinMessages as i64, Perm::BypassSlowmode as i64);
        let old_full = crate::api::access::perms::PRE_SPLIT_PERMS;
        let sets = [
            ("full", old_full, ALL_PERMS | CREATE_RIGHTS),
            ("zero", 0, 0),
            ("chan", channels, channels | bypass | APP_RIGHTS),
            ("msgs", messages | kick, messages | kick | pin | bypass | BAN_RIGHTS),
            ("kick", kick, kick | BAN_RIGHTS),
        ];
        for (name, perms, _) in sets {
            for sql in [
                format!("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', '{name}', 1, {perms}, 1)"),
                format!("INSERT INTO roles(server, name, color, perms) VALUES('rchat', '{name}', '#ffffff', {perms})"),
            ] {
                sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                    .execute(&db)
                    .await
                    .expect(&sql);
            }
        }
        let plain = format!(
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', 'plain', 0, {old_full}, 1)"
        );
        let previous = format!(
            "UPDATE settings SET value = '{}' WHERE key = 'schema_version'",
            super::migrate::SPLIT_BITS_VERSION - 1
        );
        for sql in [plain, previous] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            for (name, _, want) in sets {
                let want_role = match (name, round) {
                    ("msgs", 1) => messages | kick,
                    (_, _) => want,
                };
                for (table, key, want) in [("members", "username", want), ("roles", "name", want_role)] {
                    assert_eq!(
                        count(&db, &format!("SELECT perms FROM {table} WHERE {key} = '{name}'")).await,
                        want,
                        "{round}: {table} {name}"
                    );
                }
            }
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE username = 'plain'").await,
                old_full,
                "{round}: the stored permissions of a member who is no admin stay"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM members WHERE server = 'rchat' AND joined_at = 1").await,
                6,
                "{round}"
            );
            if round == 0 {
                sqlx::query("UPDATE roles SET perms = $1 WHERE name = 'msgs'")
                    .bind(messages | kick)
                    .execute(&db)
                    .await
                    .expect("taken away by hand");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn roles_of_an_old_database_are_ranked_once() {
    on_each_database("role_order_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        assert_eq!(
            count(&db, "SELECT roles_order_confirmed FROM servers WHERE name = 'rchat'").await,
            1,
            "the server of a new database starts with its role order confirmed"
        );
        let (kick, messages, channels) = (
            Perm::Kick as i64,
            Perm::DeleteMessages as i64,
            Perm::ManageChannels as i64,
        );
        let roles = [
            ("wide", kick | messages | channels),
            ("kick", kick),
            ("none", 0),
            ("pair", kick | messages),
            ("twin", kick),
            ("chan", channels),
        ];
        let mut setup = vec![
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 1), ('bare', 'Bare', 1)".to_string(),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'owner', 1, 0, 1), ('club', 'mod', 0, 0, 1)".to_string(),
        ];
        for (name, perms) in roles {
            setup.push(format!(
                "INSERT INTO roles(server, name, color, perms) VALUES('club', '{name}', '#ffffff', {perms})"
            ));
        }
        setup.extend([
            "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'lone', '#ffffff', 4)".to_string(),
            "INSERT INTO user_roles(server, username, role_id) SELECT 'club', 'mod', id FROM roles WHERE name = 'pair'".to_string(),
            "DROP INDEX idx_roles_position".to_string(),
            "ALTER TABLE roles DROP COLUMN position".to_string(),
            "ALTER TABLE servers DROP COLUMN roles_version".to_string(),
            "ALTER TABLE servers DROP COLUMN roles_order_confirmed".to_string(),
            format!(
                "UPDATE settings SET value = '{}' WHERE key = 'schema_version'",
                super::migrate::ROLE_ORDER_VERSION - 1
            ),
        ]);
        for sql in setup {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        close(&db).await;
        let position = |name: &'static str| format!("SELECT position FROM roles WHERE name = '{name}'");
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let want = match round {
                0 => [("none", 1), ("chan", 2), ("twin", 3), ("kick", 4), ("pair", 5), ("wide", 6)],
                _ => [("none", 1), ("chan", 2), ("twin", 3), ("kick", 9), ("pair", 5), ("wide", 6)],
            };
            for (name, at) in want {
                assert_eq!(count(&db, &position(name)).await, at, "{round}: {name}");
            }
            assert_eq!(count(&db, &position("lone")).await, 1, "{round}");
            for (server, version) in [("club", 1), ("rchat", 1), ("bare", 0)] {
                assert_eq!(
                    count(&db, &format!("SELECT roles_version FROM servers WHERE name = '{server}'")).await,
                    version,
                    "{round}: {server}"
                );
                assert_eq!(
                    count(&db, &format!("SELECT roles_order_confirmed FROM servers WHERE name = '{server}'")).await,
                    0,
                    "{round}: the order of {server} waits for someone to confirm it"
                );
                assert_eq!(
                    count(&db, &format!("SELECT COUNT(*) FROM audit_log WHERE server = '{server}' AND action = 'role.order_init' AND staff = 1 AND actor IS NULL")).await,
                    version,
                    "{round}: {server}"
                );
            }
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM audit_log WHERE action = 'role.order_init' AND details = '{\"ranked\":6}'").await,
                1,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM roles r JOIN user_roles ur ON ur.role_id = r.id WHERE r.name = 'pair' AND ur.username = 'mod' AND r.perms = 8589934598 AND r.color = '#ffffff'").await,
                1,
                "{round}: roles keep their holders and fields"
            );
            if round == 0 {
                sqlx::query("UPDATE roles SET position = 9 WHERE name = 'kick'")
                    .execute(&db)
                    .await
                    .expect("moved by hand");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn role_looks_are_added_to_an_old_database() {
    on_each_database("role_looks_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let index = |name: &str| match is_sqlite(&db) {
            true => format!("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = '{name}'"),
            false => format!("SELECT COUNT(*) FROM pg_indexes WHERE indexname = '{name}'"),
        };
        assert_eq!(count(&db, &index("idx_user_roles_role_user")).await, 1);
        assert_eq!(count(&db, &index("idx_user_roles_role")).await, 0);
        for sql in [
            "INSERT INTO servers(name, display_name, created_at, roles_version, roles_order_confirmed) VALUES('club', 'Club', 1, 3, 1)".to_string(),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'mod', 0, 0, 1), ('club', 'fan', 0, 0, 1)".to_string(),
            "INSERT INTO roles(server, name, color, perms, mentionable, position) VALUES('club', 'mods', '#112233', 6, 1, 2), ('club', 'fans', '#445566', 0, 0, 1)".to_string(),
            "INSERT INTO user_roles(server, username, role_id) SELECT 'club', 'mod', id FROM roles WHERE name = 'mods'".to_string(),
            "INSERT INTO user_roles(server, username, role_id) SELECT 'club', 'fan', id FROM roles WHERE name = 'fans'".to_string(),
            "DROP INDEX idx_user_roles_role_user".to_string(),
            "CREATE INDEX idx_user_roles_role ON user_roles(role_id)".to_string(),
            "ALTER TABLE roles DROP COLUMN display_position".to_string(),
            "ALTER TABLE roles DROP COLUMN hoist".to_string(),
            "ALTER TABLE roles DROP COLUMN icon".to_string(),
            "ALTER TABLE roles DROP COLUMN color_names".to_string(),
            format!(
                "UPDATE settings SET value = '{}' WHERE key = 'schema_version'",
                super::migrate::ROLE_LOOKS_VERSION - 1
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM roles WHERE server = 'club' AND display_position IS NULL AND icon IS NULL AND color_names = 1").await,
                2,
                "{round}: old roles follow the role order, have no icon and color names"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM roles WHERE server = 'club' AND hoist = 1").await,
                round,
                "{round}: old roles show in no group, and a group set after the upgrade stays"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM roles r JOIN user_roles ur ON ur.role_id = r.id WHERE (r.name = 'mods' AND ur.username = 'mod' AND r.perms = 8589934598 AND r.mentionable = 1 AND r.position = 2 AND r.color = '#112233') OR (r.name = 'fans' AND ur.username = 'fan' AND r.position = 1)").await,
                2,
                "{round}: roles keep their fields and holders"
            );
            assert_eq!(
                count(&db, "SELECT roles_version FROM servers WHERE name = 'club'").await,
                3,
                "{round}"
            );
            assert_eq!(count(&db, &index("idx_user_roles_role_user")).await, 1, "{round}");
            assert_eq!(
                count(&db, &index("idx_user_roles_role")).await,
                0,
                "{round}: the index it covers is gone"
            );
            if round == 0 {
                sqlx::query("UPDATE roles SET hoist = 1 WHERE name = 'mods'")
                    .execute(&db)
                    .await
                    .expect("hoist");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn category_rules_are_added_to_an_old_database() {
    on_each_database("category_perms_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 1)".to_string(),
            "INSERT INTO channel_categories(server, name, position, created_at) VALUES('club', 'Team', 0, 1)".to_string(),
            "INSERT INTO channels(server, name, kind, created_at, category_id, position) SELECT 'club', 'plans', 'text', 1, id, 0 FROM channel_categories WHERE name = 'Team'".to_string(),
            "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history, allow, deny) SELECT id, 'everyone', 0, 1, 1, 0, 131072 FROM channels WHERE name = 'plans'".to_string(),
            "DROP TABLE category_perms".to_string(),
            "ALTER TABLE channels DROP COLUMN perm_sync".to_string(),
            format!(
                "UPDATE settings SET value = '{}' WHERE key = 'schema_version'",
                super::migrate::CATEGORY_PERMS_VERSION - 1
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, &format!("SELECT COUNT(*) FROM channels WHERE name = 'plans' AND perm_sync = {round} AND category_id IS NOT NULL")).await,
                1,
                "{round}: an old channel copies nothing and keeps its category; a mark set after the upgrade stays"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM channel_perms WHERE subject = 'everyone' AND deny = 131072 AND can_view = 0").await,
                1,
                "{round}: its rules stay"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM category_perms WHERE subject = 'r:1' AND allow = 131072 AND mode = 'override'").await,
                round,
                "{round}: a category rule written after the upgrade stays"
            );
            if round == 0 {
                for sql in [
                    "INSERT INTO category_perms(category_id, server, subject, allow) SELECT id, 'club', 'r:1', 131072 FROM channel_categories WHERE name = 'Team'",
                    "UPDATE channels SET perm_sync = 1 WHERE name = 'plans'",
                ] {
                    sqlx::query(sql).execute(&db).await.expect(sql);
                }
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn separators_and_category_styles_are_added_to_an_old_database() {
    on_each_database("separators_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let sqlite = is_sqlite(&db);
        let index = |name: &str| match sqlite {
            true => format!("SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = '{name}'"),
            false => format!("SELECT COUNT(*) FROM pg_indexes WHERE indexname = '{name}'"),
        };
        for sql in [
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 1)".to_string(),
            "INSERT INTO channel_categories(server, name, position, created_at) VALUES('club', 'Team', 0, 1)".to_string(),
            "INSERT INTO channels(server, name, kind, created_at, category_id, position) SELECT 'club', 'plans', 'text', 1, id, 3 FROM channel_categories WHERE name = 'Team'".to_string(),
            "DROP INDEX idx_channel_separators_server".to_string(),
            "DROP TABLE fed_room_separators".to_string(),
            "DROP TABLE channel_separators".to_string(),
            "ALTER TABLE channel_categories DROP COLUMN style".to_string(),
            format!(
                "UPDATE settings SET value = '{}' WHERE key = 'schema_version'",
                super::migrate::SEPARATORS_VERSION - 1
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM channel_categories WHERE name = 'Team' AND server = 'club' AND position = 0").await,
                1,
                "{round}: the old category keeps its name and place"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM channel_categories WHERE style = 'default'").await,
                1 - round,
                "{round}: an old category starts plain; a style set after the upgrade stays"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM channels c JOIN channel_categories k ON k.id = c.category_id WHERE c.name = 'plans' AND c.position = 3").await,
                1,
                "{round}: its channel stays in it"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM channel_separators s JOIN channel_categories k ON k.id = s.category_id WHERE s.server = 'club' AND s.label = 'news' AND s.style = 'dots' AND s.position = 2").await,
                round,
                "{round}: a separator added after the upgrade stays, with the default style"
            );
            assert_eq!(count(&db, &index("idx_channel_separators_server")).await, 1, "{round}");
            if round == 0 {
                for sql in [
                    "INSERT INTO channel_separators(server, category_id, label, position, created_at) SELECT 'club', id, 'news', 2, 5 FROM channel_categories WHERE name = 'Team'",
                    "UPDATE channel_categories SET style = 'dots' WHERE name = 'Team'",
                ] {
                    sqlx::query(sql).execute(&db).await.expect(sql);
                }
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn channel_labels_preserve_topics_and_channel_ids() {
    on_each_database("channel_labels", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let id = count(&db, "SELECT MIN(id) FROM channels").await;
        sqlx::query("UPDATE channels SET topic = 'Local topic' WHERE id = $1")
            .bind(id)
            .execute(&db)
            .await
            .expect("topic");
        sqlx::query("ALTER TABLE channels DROP COLUMN sensitive")
            .execute(&db)
            .await
            .expect("unlabeled schema");
        sqlx::query("UPDATE settings SET value = '35' WHERE key = 'schema_version'")
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for expected in 0..=1 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM channels WHERE sensitive <> 0").await,
                expected,
                "old channels start unlabeled, a label survives a restart"
            );
            let flag: i64 = sqlx::query(
                "SELECT sensitive FROM channels WHERE id = $1 AND topic = 'Local topic'",
            )
            .bind(id)
            .fetch_one(&db)
            .await
            .expect("channel")
            .try_get(0)
            .expect("label");
            assert_eq!(flag, expected);
            sqlx::query("UPDATE channels SET sensitive = 1 WHERE id = $1")
                .bind(id)
                .execute(&db)
                .await
                .expect("label channel");
            close(&db).await;
        }
    })
    .await;
}

/// A database of the schema before join modes: a public, a password and a protected server
/// without a permanent password, with extra passwords, members and a message.
async fn old_join_mode_db(db: &Db) {
    for stmt in [
        "DROP INDEX IF EXISTS idx_server_passwords_code",
        "ALTER TABLE servers DROP COLUMN join_mode",
        "ALTER TABLE servers DROP COLUMN listed",
        "ALTER TABLE server_passwords DROP COLUMN code",
        "ALTER TABLE server_passwords DROP COLUMN code_lookup",
        "UPDATE settings SET value = '36' WHERE key = 'schema_version'",
        "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 5)",
        "INSERT INTO servers(name, display_name, creator, member_count, created_at) VALUES('club', 'Club', 'alice', 1, 7)",
        "INSERT INTO servers(name, display_name, creator, password_hash, member_count, public_read, created_at) VALUES('vault', 'Vault', 'alice', 'hash', 1, 1, 8)",
        "INSERT INTO servers(name, display_name, creator, password_hash, member_count, created_at) VALUES('den', 'Den', 'alice', '!none', 1, 9)",
        "INSERT INTO servers(name, display_name, creator, password_hash, member_count, created_at) VALUES('shut', 'Shut', 'alice', '!none', 0, 9)",
        "INSERT INTO members(server, username, is_admin, joined_at) VALUES('club', 'alice', 1, 7), ('vault', 'alice', 1, 8), ('den', 'alice', 1, 9)",
        "INSERT INTO server_passwords(server, label, hash, lookup, created_at) VALUES('den', 'Friends', '!lookup', 'den-friends', 9), ('vault', NULL, '!lookup', 'vault-ticket', 9)",
        "INSERT INTO server_passwords(server, hash, lookup, created_at, revoked_at) VALUES('shut', '!lookup', 'shut-old', 9, 10)",
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 7)",
        "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'kept', 9 FROM channels WHERE server = 'club'",
    ] {
        sqlx::query(stmt).execute(db).await.expect(stmt);
    }
}

type JoinRowBefore = (
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
    Option<i64>,
);

async fn join_rows_before(db: &Db) -> (Vec<JoinRowBefore>, Vec<(String, String, Option<i64>)>) {
    let servers = sqlx::query("SELECT name, display_name, creator, password_hash, member_count, public_read FROM servers ORDER BY name")
        .fetch_all(db)
        .await
        .expect("servers")
        .iter()
        .map(|r| {
            (
                r.try_get(0).expect("name"),
                r.try_get(1).expect("display"),
                r.try_get(2).expect("creator"),
                r.try_get(3).expect("hash"),
                r.try_get(4).expect("count"),
                r.try_get(5).expect("public_read"),
            )
        })
        .collect();
    let passwords =
        sqlx::query("SELECT server, lookup, revoked_at FROM server_passwords WHERE kind = 'extra' ORDER BY lookup")
            .fetch_all(db)
            .await
            .expect("passwords")
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("server"),
                    r.try_get(1).expect("lookup"),
                    r.try_get(2).expect("revoked"),
                )
            })
            .collect();
    (servers, passwords)
}

#[tokio::test]
async fn join_modes_are_added_to_an_old_database() {
    on_each_database("join_mode_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        old_join_mode_db(&db).await;
        assert_eq!(count(&db, STORED_SCHEMA).await, 36);
        let before = join_rows_before(&db).await;
        assert_eq!(before.0.len(), 5, "the built-in server and the four old ones");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            const { assert!(SCHEMA_VERSION >= 37) };
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM servers WHERE join_mode IS NULL AND listed = 1"
                )
                .await,
                5,
                "start {round}: every old server reads its mode as before and stays listed"
            );
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM server_passwords WHERE kind = 'extra' AND code IS NULL AND code_lookup IS NULL"
                )
                .await,
                3,
                "start {round}: old passwords are no codes"
            );
            assert_eq!(
                join_rows_before(&db).await,
                before,
                "start {round}: the old rows are as they were"
            );
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM messages WHERE content = 'kept' AND author = 'alice'"
                )
                .await,
                1
            );
            assert_eq!(count(&db, "SELECT COUNT(*) FROM members").await, 3);
            let staff = crate::api::test_util::mem_user("root", true);
            for (key, mode) in [
                ("club", crate::api::join_modes::JoinMode::Name),
                ("vault", crate::api::join_modes::JoinMode::Password),
                ("den", crate::api::join_modes::JoinMode::Invite),
                ("shut", crate::api::join_modes::JoinMode::Closed),
            ] {
                let access = crate::api::access::resolve_server(
                    &db,
                    key,
                    Some(&staff),
                    &crate::api::access::Proof::none(),
                )
                .await
                .expect(key);
                assert_eq!(access.lite().join_mode, mode, "start {round}: {key}");
                assert!(access.lite().listed, "{key}");
            }
            close(&db).await;
        }
        let db = open_started(Some(&url)).await.expect("open");
        sqlx::query("INSERT INTO server_passwords(server, hash, lookup, created_at, code_lookup, code) VALUES('den', '!lookup', 'den-link', 11, 'same', 'abc')")
            .execute(&db)
            .await
            .expect("a code");
        assert!(
            sqlx::query("INSERT INTO server_passwords(server, hash, lookup, created_at, code_lookup) VALUES('vault', '!lookup', 'vault-link', 11, 'same')")
                .execute(&db)
                .await
                .is_err(),
            "a code is unique on the instance"
        );
        sqlx::query("UPDATE servers SET join_mode = 'closed', listed = 0 WHERE name = 'den'")
            .execute(&db)
            .await
            .expect("an owner closes it");
        sqlx::query("INSERT INTO servers(name, display_name, created_at) VALUES('fresh', 'Fresh', 12)")
            .execute(&db)
            .await
            .expect("a new server");
        close(&db).await;
        let db = open_started(Some(&url)).await.expect("restart");
        assert_eq!(
            count(&db, "SELECT listed FROM servers WHERE name = 'fresh'").await,
            1,
            "listed by default"
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM servers WHERE name = 'den' AND join_mode = 'closed' AND listed = 0"
            )
            .await,
            1,
            "a set mode survives a restart"
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM server_passwords WHERE code_lookup = 'same'").await,
            1
        );
        close(&db).await;
    })
    .await;
}

#[tokio::test]
async fn retention_follows_limits() {
    let (state, path) = temp_state("retention_limits").await;
    let db = &state.db;
    let t = now();
    let day = 86_400;
    for (action, at) in [("member.ban", t - 2 * day), ("member.kick", t - day / 2)] {
        sqlx::query(
            "INSERT INTO audit_log(server, actor, action, created_at) VALUES('rchat', 'a', $1, $2)",
        )
        .bind(action)
        .bind(at)
        .execute(db)
        .await
        .expect("audit");
    }
    for (key, at) in [("old", t - 2 * day), ("new", t - day / 2)] {
        sqlx::query("INSERT INTO preview_images(key, mime, data, size, fetched_at) VALUES($1, 'image/png', $2, 1, $3)")
            .bind(key)
            .bind(vec![0u8])
            .bind(at)
            .execute(db)
            .await
            .expect("image");
    }
    let limits = Limits {
        audit_keep_days: 1,
        preview_cache_days: 1,
        ..Limits::default()
    };
    sweep_stale_at(db, &Limits::default(), t)
        .await
        .expect("sweep");
    let count = async |sql: &str| -> i64 {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_one(db)
            .await
            .expect("count")
            .try_get(0)
            .expect("n")
    };
    assert_eq!(count("SELECT COUNT(*) FROM audit_log").await, 2);
    assert_eq!(count("SELECT COUNT(*) FROM preview_images").await, 2);
    sweep_stale_at(db, &limits, t).await.expect("sweep");
    let kept: Vec<String> = sqlx::query("SELECT action FROM audit_log")
        .fetch_all(db)
        .await
        .expect("audit")
        .iter()
        .map(|r| r.try_get(0).expect("action"))
        .collect();
    assert_eq!(kept, ["member.kick"], "the 2-day-old entry goes");
    let images: Vec<String> = sqlx::query("SELECT key FROM preview_images")
        .fetch_all(db)
        .await
        .expect("images")
        .iter()
        .map(|r| r.try_get(0).expect("key"))
        .collect();
    assert_eq!(images, ["new"]);
    done(state, path).await;
}

#[tokio::test]
async fn existing_tokens_get_a_last_used_at() {
    on_each_database("token_use_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for stmt in [
            "ALTER TABLE tokens DROP COLUMN last_used_at",
            "UPDATE settings SET value = '37' WHERE key = 'schema_version'",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 5)",
            "INSERT INTO tokens(token, username, created_at) VALUES('old-a', 'alice', 100), ('old-b', 'alice', 200)",
        ] {
            sqlx::query(stmt).execute(&db).await.expect(stmt);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            const { assert!(SCHEMA_VERSION >= 38) };
            let rows: Vec<(i64, i64)> =
                sqlx::query("SELECT created_at, last_used_at FROM tokens ORDER BY created_at")
                    .fetch_all(&db)
                    .await
                    .expect("tokens")
                    .iter()
                    .map(|r| (r.try_get(0).expect("created"), r.try_get(1).expect("used")))
                    .collect();
            assert_eq!(
                rows,
                [(100, 100), (200, 200)],
                "start {round}: old sessions count as used when they were made"
            );
            close(&db).await;
        }
        let db = open_started(Some(&url)).await.expect("open");
        let key = crate::db::secret_key("new");
        sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'alice', 300)")
            .bind(&key)
            .execute(&db)
            .await
            .expect("new token");
        assert_eq!(
            count(&db, "SELECT last_used_at FROM tokens WHERE created_at = 300").await,
            0,
            "a new session starts unused"
        );
        crate::db::queue_token_touch(&db, &key);
        assert!(crate::db::token_touch_queued(&db, &key));
        assert_eq!(crate::db::flush_token_touches(&db).await.expect("flush"), 1);
        assert!(count(&db, "SELECT last_used_at FROM tokens WHERE created_at = 300").await > 300);
        close(&db).await;
    })
    .await;
}

#[tokio::test]
async fn temporary_passwords_are_added_to_an_old_database() {
    const { assert!(SCHEMA_VERSION >= 39) };
    on_each_database("temp_passwords_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for stmt in [
            "DROP TABLE temp_passwords",
            "UPDATE settings SET value = '38' WHERE key = 'schema_version'",
            "DELETE FROM settings WHERE key IN ('password_change', 'temp_password_hours')",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, is_site_admin) VALUES('alice', 'Alice', 'hash-a', 'text', 'identicon', 5, 1), ('wendy', 'Wendy', 'hash-w', 'words', 'identicon', 6, 0)",
            "INSERT INTO tokens(token, username, created_at, last_used_at) VALUES('tok-a', 'alice', 100, 150), ('tok-w', 'wendy', 200, 250)",
        ] {
            sqlx::query(stmt).execute(&db).await.expect(stmt);
        }
        let accounts = |db: Db| async move {
            let users: Vec<(String, String, String, i64, i64)> = sqlx::query(
                "SELECT username, password_hash, password_kind, created_at, is_site_admin FROM users ORDER BY username",
            )
            .fetch_all(&db)
            .await
            .expect("users")
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("username"),
                    r.try_get(1).expect("hash"),
                    r.try_get(2).expect("kind"),
                    r.try_get(3).expect("created"),
                    r.try_get(4).expect("admin"),
                )
            })
            .collect();
            let tokens: Vec<(String, String, i64, i64)> = sqlx::query(
                "SELECT token, username, created_at, last_used_at FROM tokens ORDER BY created_at",
            )
            .fetch_all(&db)
            .await
            .expect("tokens")
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("token"),
                    r.try_get(1).expect("username"),
                    r.try_get(2).expect("created"),
                    r.try_get(3).expect("used"),
                )
            })
            .collect();
            (users, tokens)
        };
        close(&db).await;
        let db = open_started(Some(&url)).await.expect("the stored tokens are hashed");
        let before = accounts(db.clone()).await;
        assert_eq!((before.0.len(), before.1.len()), (2, 2));
        sqlx::query("DROP TABLE temp_passwords")
            .execute(&db)
            .await
            .expect("drop");
        sqlx::query("UPDATE settings SET value = '38' WHERE key = 'schema_version'")
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM temp_passwords").await,
                0,
                "start {round}: no old account has a temporary password"
            );
            assert_eq!(accounts(db.clone()).await, before, "start {round}");
            let settings = crate::api::Settings::load(&db).await;
            assert_eq!(
                (settings.password_change.as_str(), settings.temp_password_hours),
                ("required", 72),
                "start {round}"
            );
            close(&db).await;
        }
        let db = open_started(Some(&url)).await.expect("open");
        sqlx::query("INSERT INTO temp_passwords(username, issued_at, expires_at, issued_by) VALUES('wendy', 300, NULL, NULL), ('alice', 300, 900, 'wendy')")
            .execute(&db)
            .await
            .expect("marks");
        assert_eq!(
            crate::db::temp_password(&db, "wendy").await.expect("wendy"),
            Some(crate::db::TempPassword {
                issued_at: 300,
                expires_at: None
            })
        );
        assert_eq!(
            crate::db::temp_password(&db, "alice").await.expect("alice"),
            Some(crate::db::TempPassword {
                issued_at: 300,
                expires_at: Some(900)
            })
        );
        assert!(
            sqlx::query("INSERT INTO temp_passwords(username, issued_at) VALUES('wendy', 400)")
                .execute(&db)
                .await
                .is_err(),
            "one mark per account"
        );
        close(&db).await;
    })
    .await;
}

#[tokio::test]
async fn the_temporary_password_controls_reach_an_old_database() {
    controls_reach_an_old_database(
        "temp_password_controls",
        &["password_change", "temp_password_hours"],
        &["required", "72"],
        &[
            ("TEMP_PASSWORD_CHANGE", " Encouraged ", "encouraged"),
            ("TEMP_PASSWORD_HOURS", "0", "0"),
        ],
    )
    .await;
}

#[tokio::test]
async fn an_instance_keeps_the_name_its_config_gives_it_when_the_brand_arrives() {
    controls_reach_an_old_database(
        "brand_controls",
        &[
            "instance_name",
            "app_name",
            "app_short_name",
            "brand_about",
            "brand_links",
            "login_note",
            "instance_suggestions",
        ],
        &["RChat", "", "", "", "[]", "", r#"{"mode":"add","list":[]}"#],
        &[
            ("INSTANCE_NAME", " My server ", "My server"),
            ("BRAND_APP_NAME", "My app", "My app"),
            ("BRAND_SHORT_NAME", "Mine", "Mine"),
            ("BRAND_ABOUT", "Run by me.", "Run by me."),
            (
                "BRAND_LINKS",
                r#"[{"label":"Help","url":"https://help.example.com/"}]"#,
                r#"[{"label":"Help","url":"https://help.example.com/"}]"#,
            ),
            ("BRAND_LOGIN_NOTE", "Ask me for an account.", "Ask me for an account."),
            (
                "INSTANCE_SUGGESTIONS",
                r#"{"mode":"replace","list":[{"url":"https://chat.example.com/x","label":"Example"}]}"#,
                r#"{"mode":"replace","list":[{"url":"https://chat.example.com","label":"Example"}]}"#,
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn brand_images_are_added_to_an_old_database() {
    const { assert!(SCHEMA_VERSION >= 40) };
    on_each_database("brand_assets_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for stmt in [
            "DROP TABLE brand_assets",
            "UPDATE settings SET value = '39' WHERE key = 'schema_version'",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'hash-a', 'text', 'identicon', 5)",
            "INSERT INTO temp_passwords(username, issued_at, expires_at, issued_by) VALUES('alice', 300, 900, NULL)",
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 7)",
        ] {
            sqlx::query(stmt).execute(&db).await.expect(stmt);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM brand_assets").await,
                0,
                "start {round}: no image until one is uploaded"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM users WHERE username = 'alice' AND password_hash = 'hash-a' AND created_at = 5").await,
                1,
                "start {round}"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM temp_passwords WHERE username = 'alice' AND issued_at = 300 AND expires_at = 900").await,
                1,
                "start {round}"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND display_name = 'Club' AND created_at = 7").await,
                1,
                "start {round}"
            );
            let brand = crate::api::policy::Policy::load(&db).await.brand.clone();
            assert!(!brand.is_set(), "start {round}: an old instance has no brand");
            assert_eq!(brand.view().app_name, "RChat");
            close(&db).await;
        }
        let db = open_started(Some(&url)).await.expect("open");
        let bytes = vec![0x89u8, b'P', b'N', b'G', 0, 255, 7];
        sqlx::query("INSERT INTO brand_assets(kind, bytes, etag, updated_at) VALUES('logo', $1, 'abc', 9)")
            .bind(bytes.clone())
            .execute(&db)
            .await
            .expect("image");
        let stored = crate::api::brand::stored_asset(&db, crate::api::brand::Asset::Logo)
            .await
            .expect("read");
        assert_eq!(stored, Some((bytes, "abc".to_string())), "bytes come back as they went in");
        assert!(
            sqlx::query("INSERT INTO brand_assets(kind, bytes, etag, updated_at) VALUES('logo', $1, 'def', 10)")
                .bind(vec![1u8])
                .execute(&db)
                .await
                .is_err(),
            "one image per kind"
        );
        close(&db).await;
    })
    .await;
}

#[tokio::test]
async fn announcement_tables_are_added_and_dismissals_survive_restart() {
    on_each_database("announcement_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for stmt in [
            "DROP TABLE announcement_dismissals",
            "DROP TABLE announcements",
            "UPDATE settings SET value='40' WHERE key='schema_version'",
            "INSERT INTO users(username,display_name,password_hash,password_kind,avatar_kind,created_at) VALUES('alice','Alice','hash','text','identicon',5)"
        ] {
            sqlx::query(stmt).execute(&db).await.expect(stmt);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db,"SELECT COUNT(*) FROM users WHERE username='alice' AND created_at=5").await,1);
            assert_eq!(count(&db,"SELECT COUNT(*) FROM announcement_dismissals").await,round);
            if round == 0 {
                sqlx::query("INSERT INTO announcements VALUES('notice','Welcome',1,99)").execute(&db).await.expect("publish");
                sqlx::query("INSERT INTO announcement_dismissals VALUES('alice','notice')").execute(&db).await.expect("dismiss");
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn ban_options_keep_existing_bans_without_an_end() {
    on_each_database("ban_options_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 1)",
            "INSERT INTO server_bans(server, username, banned_by, created_at) VALUES('club', 'bob', 'alice', 7)",
            "DROP INDEX idx_server_bans_expires",
            "ALTER TABLE server_bans DROP COLUMN expires_at",
            "ALTER TABLE server_bans DROP COLUMN reason",
            "UPDATE settings SET value = '48' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        assert_eq!(count(&db, STORED_SCHEMA).await, 48);
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(index_count(&db, "idx_server_bans_expires").await, 1);
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM server_bans WHERE server = 'club' AND username = 'bob' AND banned_by = 'alice' AND created_at = 7 AND expires_at IS NULL AND reason IS NULL").await,
                1,
                "{round}: the old ban has no end and no reason"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM server_bans WHERE username = 'carol' AND expires_at = 99 AND reason = 'spam'").await,
                i64::from(round == 1),
                "{round}: a timed ban survives a restart"
            );
            if round == 0 {
                sqlx::query("INSERT INTO server_bans(server, username, banned_by, created_at, expires_at, reason) VALUES('club', 'carol', 'alice', 8, 99, 'spam')")
                    .execute(&db)
                    .await
                    .expect("timed ban");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn waiting_purges_stay_immediate_when_own_deletions_are_added() {
    on_each_database("own_deletion_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO pending_purges(kind, key, created_at, claimed_at) VALUES('user', 'bob', 7, 3)",
            "ALTER TABLE pending_purges DROP COLUMN self_requested",
            "UPDATE settings SET value = '49' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        assert_eq!(count(&db, STORED_SCHEMA).await, 49);
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM pending_purges WHERE kind = 'user' AND key = 'bob' AND created_at = 7 AND claimed_at = 3 AND self_requested = 0").await,
                1,
                "{round}: the old purge was not asked for by its account"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM pending_purges WHERE key = 'carol' AND self_requested = 1").await,
                i64::from(round == 1),
                "{round}: an own deletion survives a restart"
            );
            if round == 0 {
                sqlx::query("INSERT INTO pending_purges(kind, key, created_at, self_requested) VALUES('user', 'carol', 8, 1)")
                    .execute(&db)
                    .await
                    .expect("own deletion");
                sqlx::query("INSERT INTO pending_purges(kind, key, created_at) VALUES('user', 'dave', 9)")
                    .execute(&db)
                    .await
                    .expect("purge");
                assert_eq!(
                    count(&db, "SELECT self_requested FROM pending_purges WHERE key = 'dave'").await,
                    0,
                    "the default"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn servers_keep_their_look_when_descriptions_and_icon_kinds_are_added() {
    on_each_database("server_about_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let before = (SCHEMA_VERSION - 1).to_string();
        for sql in [
            "INSERT INTO servers(name, display_name, creator, created_at, banner_color) VALUES('club', 'Club', NULL, 7, '#112233')",
            "ALTER TABLE servers DROP COLUMN description",
            "ALTER TABLE servers DROP COLUMN icon_kind",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind(&before)
            .execute(&db)
            .await
            .expect("version");
        assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION - 1);
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND display_name = 'Club' AND created_at = 7 AND banner_color = '#112233' AND description IS NULL AND icon_kind IS NULL").await,
                1,
                "{round}: the old server keeps its look and has no description"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'den' AND description = 'Hi' AND icon_kind = 'identicon'").await,
                i64::from(round == 1),
                "{round}: an about written after the upgrade survives a restart"
            );
            if round == 0 {
                sqlx::query("INSERT INTO servers(name, display_name, created_at, description, icon_kind) VALUES('den', 'Den', 8, 'Hi', 'identicon')")
                    .execute(&db)
                    .await
                    .expect("about");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn messages_keep_their_files_when_image_descriptions_are_added() {
    on_each_database("media_alt_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let before = (SCHEMA_VERSION - 1).to_string();
        let channel: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(&db)
            .await
            .expect("general")
            .try_get(0)
            .expect("id");
        sqlx::query("INSERT INTO messages(channel_id, author, content, media_id, media_filename, created_at) VALUES($1, 'alice', 'look', 'abc', 'cat.png', 7)")
            .bind(channel)
            .execute(&db)
            .await
            .expect("message");
        sqlx::query("ALTER TABLE messages DROP COLUMN media_alt")
            .execute(&db)
            .await
            .expect("drop");
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind(&before)
            .execute(&db)
            .await
            .expect("version");
        assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION - 1);
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'look' AND media_id = 'abc' AND media_filename = 'cat.png' AND created_at = 7 AND media_alt IS NULL").await,
                1,
                "{round}: the old message keeps its file and has no description"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'later' AND media_alt = 'A cat'").await,
                i64::from(round == 1),
                "{round}: a description written after the upgrade survives a restart"
            );
            if round == 0 {
                sqlx::query("INSERT INTO messages(channel_id, author, content, media_id, media_filename, media_alt, created_at) VALUES($1, 'alice', 'later', 'def', 'dog.png', 'A cat', 8)")
                    .bind(channel)
                    .execute(&db)
                    .await
                    .expect("described");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn sealed_messages_upgrade_preserves_v61_rows() {
    on_each_database("sealed_messages_upgrade", |url| async move {
        let db = super::open(Some(&url)).await.unwrap();
        if is_sqlite(&db) {
            for sql in unsealed_search_triggers(&db).await {
                sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&db).await.unwrap();
            }
        }
        for sql in [
            "DROP INDEX idx_messages_sealed_scan",
            "ALTER TABLE messages DROP COLUMN body",
            "ALTER TABLE polls DROP COLUMN body",
            "ALTER TABLE poll_options DROP COLUMN body",
            "ALTER TABLE poll_snapshots DROP COLUMN body",
            "ALTER TABLE servers DROP COLUMN seal",
            "ALTER TABLE servers DROP COLUMN seal_since",
            "ALTER TABLE servers DROP COLUMN seal_forced",
            "ALTER TABLE dms DROP COLUMN seal",
            "ALTER TABLE dms DROP COLUMN seal_since",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 1), ('bob', 'Bob', 'x', 'text', 'identicon', 1)",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('den', 'Den', 'alice', 1)",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('den', 'general', 'text', 1)",
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
            "INSERT INTO messages(channel_id, author, content, media_id, media_filename, webhook_embeds, created_at) SELECT id, 'alice', 'kept text', 'f00d', 'kept.txt', '[]', 5 FROM channels WHERE server = 'den'",
            "INSERT INTO messages(dm_id, author, content, kind, created_at) SELECT id, 'bob', 'kept question', 'poll', 6 FROM dms",
            "INSERT INTO polls(message_id, kind, question, created_at) SELECT id, 'single', 'kept question', 6 FROM messages WHERE kind = 'poll'",
            "INSERT INTO poll_options(message_id, position, text, created_at) SELECT id, 0, 'kept option', 6 FROM messages WHERE kind = 'poll'",
            "INSERT INTO poll_snapshots(message_id, data) SELECT id, '{\"kept\":1}' FROM messages WHERE kind = 'user'",
            "UPDATE settings SET value='61' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'den' AND seal = 0 AND seal_since IS NULL AND seal_forced = 0").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM dms WHERE user_a = 'alice' AND seal = 0 AND seal_since IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'kept text' AND media_filename = 'kept.txt' AND webhook_embeds = '[]' AND body IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'kept question' AND body IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM polls WHERE question = 'kept question' AND body IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM poll_options WHERE text = 'kept option' AND body IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM poll_snapshots WHERE data = '{\"kept\":1}' AND body IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM data_keys WHERE purpose = 'content'").await, 0);
            sqlx::query("UPDATE servers SET seal = 7, seal_since = 9, seal_forced = 8 WHERE name = 'den'").execute(&db).await.unwrap();
            sqlx::query("UPDATE dms SET seal = 7, seal_since = 9").execute(&db).await.unwrap();
            sqlx::query("UPDATE messages SET body = $1 WHERE content = 'kept text'").bind(vec![0x52_u8, 1, 0]).execute(&db).await.unwrap();
            let body: Option<Vec<u8>> = sqlx::query_scalar("SELECT body FROM messages WHERE content = 'kept text'").fetch_one(&db).await.unwrap();
            assert_eq!(body, Some(vec![0x52, 1, 0]));
            sqlx::query("UPDATE servers SET seal = 0, seal_since = NULL, seal_forced = 0 WHERE name = 'den'").execute(&db).await.unwrap();
            sqlx::query("UPDATE dms SET seal = 0, seal_since = NULL").execute(&db).await.unwrap();
            sqlx::query("UPDATE messages SET body = NULL WHERE content = 'kept text'").execute(&db).await.unwrap();
        })
        .await;
    })
    .await;
}

/// The statements that give a SQLite database a term trigger that gives encrypted rows no
/// catch-all posting, and no trigger on `body`.
async fn unsealed_search_triggers(db: &Db) -> Vec<String> {
    let terms: String = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'search_input_terms'",
    )
    .fetch_one(db)
    .await
    .unwrap();
    let unsealed = terms
        .replace("search_input_terms", "search_input_insert")
        .replace(
            "OR EXISTS(SELECT 1 FROM messages WHERE id = new.id AND body IS NOT NULL)",
            "",
        );
    assert_ne!(
        unsealed,
        terms.replace("search_input_terms", "search_input_insert")
    );
    vec![
        "DROP TRIGGER search_input_terms".to_owned(),
        "DROP TRIGGER search_message_seal".to_owned(),
        unsealed,
    ]
}

#[tokio::test]
async fn keyed_search_upgrade_preserves_v62_rows() {
    on_each_database("keyed_search_upgrade", |url| async move {
        let db = super::open(Some(&url)).await.unwrap();
        let sqlite = is_sqlite(&db);
        let mut steps = vec!["DROP INDEX idx_messages_sealed_scan".to_owned()];
        match sqlite {
            true => steps.extend(unsealed_search_triggers(&db).await),
            false => steps.push("DROP INDEX idx_messages_channel_grams".to_owned()),
        }
        steps.extend([
            "ALTER TABLE messages DROP COLUMN grams",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 1)",
            "INSERT INTO servers(name, display_name, creator, created_at, seal, seal_since) VALUES('den', 'Den', 'alice', 1, 1, 1)",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('den', 'general', 'text', 1)",
            "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'kept text', 5 FROM channels WHERE server = 'den'",
            "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', '', 6 FROM channels WHERE server = 'den'",
            "UPDATE settings SET value='62' WHERE key='schema_version'",
        ].map(str::to_owned));
        for sql in steps {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&db).await.unwrap();
        }
        sqlx::query("UPDATE messages SET body = $1 WHERE content = '' AND kind = 'user'")
            .bind(vec![0x52_u8, 1, 0, 0, 0, 9])
            .execute(&db)
            .await
            .unwrap();
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM messages WHERE grams IS NULL AND body IS NULL AND content = 'kept text'").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM messages WHERE grams IS NULL AND body IS NOT NULL AND content = ''").await, 1);
            match sqlite {
                true => {
                    assert_eq!(count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = 'search_input_insert'").await, 0);
                    assert_eq!(count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name IN ('search_input_terms', 'search_message_seal')").await, 2);
                    assert_eq!(count(&db, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_messages_sealed_scan'").await, 1);
                    assert_eq!(count(&db, "SELECT COUNT(*) FROM search_postings p JOIN messages m ON m.id = p.id WHERE m.body IS NOT NULL AND p.term = ''").await, 1, "the encrypted row is searchable again");
                    assert!(count(&db, "SELECT COUNT(*) FROM search_postings p JOIN messages m ON m.id = p.id WHERE m.content = 'kept text'").await > 0);
                    build_channel_index(&db).await.unwrap();
                    assert_eq!(count(&db, "SELECT COUNT(*) FROM search_merge").await, 0);
                }
                false => {
                    for index in ["idx_messages_channel_grams", "idx_messages_sealed_scan"] {
                        assert_eq!(super::indexes::index_valid(&mut db.acquire().await.unwrap(), index).await.unwrap(), Some(true), "{index}");
                    }
                }
            }
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn sealed_copies_upgrade_preserves_v63_rows() {
    on_each_database("sealed_copies_upgrade", |url| async move {
        let db = super::open(Some(&url)).await.unwrap();
        let mut steps: Vec<String> = [
            ("reports", "sealed"),
            ("report_events", "detail_sealed"),
            ("webhook_deliveries", "payload_sealed"),
            ("users", "bio_sealed"),
            ("p2p_backups", "data_sealed"),
        ]
        .iter()
        .map(|(table, column)| format!("ALTER TABLE {table} DROP COLUMN {column}"))
        .collect();
        steps.extend([
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, bio, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 'kept bio', 1)",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('den', 'Den', 'alice', 1)",
            "INSERT INTO reports(kind, server, server_name, target_kind, target_key, form, form_label, reason, note, answers, snapshot, created_at, updated_at) VALUES('server', 'den', 'Den', 'user', 'u:alice', 'user', 'Report a user', 'spam', 'kept note', '[{\"id\":\"details\"}]', '{\"channel\":\"kept\"}', 1, 1)",
            "INSERT INTO report_events(report_id, actor, kind, detail, created_at) SELECT id, 'alice', 'note', '{\"text\":\"kept line\"}', 2 FROM reports",
            "INSERT INTO outgoing_webhooks(server, name, url, events, secret, creator, created_at) VALUES('den', 'Out', 'https://93.184.216.34/a', 'ping', '', 'alice', 1)",
            "INSERT INTO webhook_deliveries(hook_id, event, payload, next_at, created_at) SELECT id, 'ping', '{\"kept\":1}', 1, 1 FROM outgoing_webhooks",
            "UPDATE settings SET value='63' WHERE key='schema_version'",
        ]
        .map(str::to_owned));
        for sql in steps {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
        sqlx::query("INSERT INTO p2p_backups(username, ik, version, size, updated_at, data) VALUES('alice', 'k', 1, 4, 1, $1)")
            .bind(&b"blob"[..])
            .execute(&db)
            .await
            .unwrap();
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            for sql in [
                "SELECT COUNT(*) FROM users WHERE username = 'alice' AND bio = 'kept bio' AND bio_sealed IS NULL",
                "SELECT COUNT(*) FROM reports WHERE note = 'kept note' AND answers = '[{\"id\":\"details\"}]' AND snapshot = '{\"channel\":\"kept\"}' AND sealed IS NULL",
                "SELECT COUNT(*) FROM report_events WHERE detail = '{\"text\":\"kept line\"}' AND detail_sealed IS NULL",
                "SELECT COUNT(*) FROM webhook_deliveries WHERE payload = '{\"kept\":1}' AND payload_sealed IS NULL AND status = 'pending'",
                "SELECT COUNT(*) FROM p2p_backups WHERE size = 4 AND data_sealed IS NULL",
            ] {
                assert_eq!(count(&db, sql).await, 1, "{sql}");
            }
            let data: Vec<u8> = sqlx::query_scalar("SELECT data FROM p2p_backups")
                .fetch_one(&db)
                .await
                .unwrap();
            assert_eq!(data, b"blob");
            let alice = super::get_user(&db, "alice").await.unwrap().unwrap();
            assert_eq!(
                crate::crypt::copies::bio_of(&db, &alice).await.unwrap().as_deref(),
                Some("kept bio")
            );
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn sealed_uploads_upgrade_preserves_v64_rows() {
    on_each_database("sealed_uploads_upgrade", |url| async move {
        let db = super::open(Some(&url)).await.unwrap();
        for sql in [
            "DROP INDEX IF EXISTS idx_media_plain_object",
            "ALTER TABLE media DROP COLUMN seal_key",
            "ALTER TABLE media DROP COLUMN name_sealed",
            "ALTER TABLE media DROP COLUMN plain_object",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'x', 'text', 'identicon', 1)",
            "UPDATE settings SET value='64' WHERE key='schema_version'",
        ] {
            sqlx::query(sql)
                .execute(&db)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
        sqlx::query("INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at) VALUES('old', 'kept.png', 'image/png', 4, $1, 'alice', 1), ('chunked', 'parts.bin', 'application/octet-stream', 3, NULL, 'alice', 1)")
            .bind(&b"blob"[..])
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO media_chunks(media_id, seq, data) VALUES('chunked', 0, $1)")
            .bind(&b"abc"[..])
            .execute(&db)
            .await
            .unwrap();
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            for sql in [
                "SELECT COUNT(*) FROM media WHERE id = 'old' AND filename = 'kept.png' AND size = 4 AND seal_key IS NULL AND name_sealed IS NULL AND plain_object IS NULL",
                "SELECT COUNT(*) FROM media WHERE id = 'chunked' AND filename = 'parts.bin' AND seal_key IS NULL AND name_sealed IS NULL AND plain_object IS NULL",
                "SELECT COUNT(*) FROM media_chunks WHERE media_id = 'chunked' AND seq = 0",
            ] {
                assert_eq!(count(&db, sql).await, 1, "{sql}");
            }
            let kept: Vec<u8> = sqlx::query_scalar("SELECT data FROM media WHERE id = 'old'")
                .fetch_one(&db)
                .await
                .unwrap();
            assert_eq!(kept, b"blob");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM media WHERE plain_object IS NOT NULL").await,
                0
            );
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn seal_jobs_are_added_to_an_old_database() {
    on_each_database("seal_jobs_upgrade", |url| async move {
        let db = super::open(Some(&url)).await.unwrap();
        for sql in [
            "DROP TABLE seal_jobs",
            "UPDATE settings SET value='65' WHERE key='schema_version'",
        ] {
            sqlx::query(sql)
                .execute(&db)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.unwrap();
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM seal_jobs").await,
                round,
                "the table is there and keeps its rows"
            );
            sqlx::query("INSERT INTO seal_jobs(place, direction, upto_id, created_at) VALUES('*', 'seal', 0, 1)")
                .execute(&db)
                .await
                .unwrap();
            sqlx::query("UPDATE seal_jobs SET state = 'done' WHERE state = 'running'")
                .execute(&db)
                .await
                .unwrap();
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn sealed_server_profile_descriptions_are_added_to_an_old_database() {
    on_each_database("server_bios_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)",
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'bob', 0, 0, 5)",
            "INSERT INTO member_profiles(server, username, name, bio, banner_color, updated_at) VALUES('club', 'bob', 'Robert', 'kept bio', '#112233', 6)",
            "ALTER TABLE member_profiles DROP COLUMN bio_sealed",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::SERVER_BIOS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM member_profiles WHERE server = 'club' AND username = 'bob' AND name = 'Robert' AND bio = 'kept bio' AND banner_color = '#112233' AND updated_at = 6 AND bio_sealed IS NULL").await,
                i64::from(round == 0),
                "{round}: the old row keeps its values and has no record"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM member_profiles WHERE server = 'club' AND username = 'bob' AND bio IS NULL AND bio_sealed IS NOT NULL").await,
                i64::from(round == 1),
                "{round}: a record written after the upgrade survives a restart"
            );
            if round == 0 {
                sqlx::query("UPDATE member_profiles SET bio = NULL, bio_sealed = $1 WHERE username = 'bob'")
                    .bind(vec![0x52u8, 0x01, 0x00])
                    .execute(&db)
                    .await
                    .expect("record");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn sealed_pictures_are_added_to_an_old_database() {
    on_each_database("sealed_pictures_upgrade", |url| async move {
        let sqlite = !url.starts_with("postgres");
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO servers(name, display_name, creator, created_at, icon_image) VALUES('club', 'Club', 'alice', 7, 'aa')",
            "DROP INDEX idx_avatar_images_plain_accounts",
            "DROP INDEX idx_avatar_images_seal_key",
            "ALTER TABLE avatar_images DROP COLUMN seal_key",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("INSERT INTO avatar_images(id, owner, server, mime, s64, s128, s512, created_at) VALUES('aa', 'alice', 'club', 'image/png', $1, $1, $1, 5)")
            .bind(vec![1u8, 2, 3])
            .execute(&db)
            .await
            .expect("picture");
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::SEALED_PICTURES_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let bytes: Vec<u8> = sqlx::query_scalar("SELECT s128 FROM avatar_images WHERE id = 'aa' AND owner = 'alice' AND server = 'club' AND mime = 'image/png' AND created_at = 5")
                .fetch_one(&db)
                .await
                .expect("the old picture");
            assert_eq!(bytes, [1, 2, 3], "{round}: the old picture keeps its files");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM avatar_images WHERE id = 'aa' AND seal_key IS NULL").await,
                i64::from(round == 0),
                "{round}: an old picture is stored plain"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM avatar_images WHERE id = 'aa' AND seal_key = 7").await,
                i64::from(round == 1),
                "{round}: a key named after the upgrade survives a restart"
            );
            let index = match sqlite {
                true => "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_avatar_images_seal_key'",
                false => "SELECT COUNT(*) FROM pg_indexes WHERE indexname = 'idx_avatar_images_seal_key'",
            };
            assert_eq!(count(&db, index).await, 1, "{round}");
            if round == 0 {
                sqlx::query("UPDATE avatar_images SET seal_key = 7 WHERE id = 'aa'")
                    .execute(&db)
                    .await
                    .expect("key");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn cached_preview_placeholders_are_added_to_an_old_database() {
    on_each_database("preview_placeholder_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        sqlx::query("ALTER TABLE preview_images DROP COLUMN placeholder").execute(&db).await.expect("old cache");
        sqlx::query("INSERT INTO preview_images(key, mime, data, size, fetched_at) VALUES('old', 'image/png', $1, 3, 17)")
            .bind(vec![1u8, 2, 3]).execute(&db).await.expect("old picture");
        sqlx::query("UPDATE settings SET value = '88' WHERE key = 'schema_version'").execute(&db).await.expect("version");
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            let bytes: Vec<u8> = sqlx::query_scalar("SELECT data FROM preview_images WHERE key='old' AND mime='image/png' AND size=3 AND fetched_at=17 AND placeholder IS NULL")
                .fetch_one(&db).await.expect("the existing image");
            assert_eq!(bytes, [1,2,3]);
        })
        .await;
    }).await;
}

#[tokio::test]
async fn the_plain_account_picture_index_is_added_to_an_old_database() {
    on_each_database("plain_account_picture_index", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        sqlx::query("DROP INDEX idx_avatar_images_plain_accounts")
            .execute(&db)
            .await
            .expect("drop new index");
        sqlx::query("INSERT INTO avatar_images(id, owner, mime, s64, s128, s512, created_at) VALUES('aa', 'alice', 'image/png', $1, $1, $1, 5)")
            .bind(vec![1u8, 2, 3])
            .execute(&db)
            .await
            .expect("old account picture");
        sqlx::query("UPDATE settings SET value = '87' WHERE key = 'schema_version'")
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(index_count(&db, "idx_avatar_images_plain_accounts").await, 1);
            let bytes: Vec<u8> = sqlx::query_scalar("SELECT s64 FROM avatar_images WHERE id = 'aa' AND server IS NULL AND seal_key IS NULL")
                .fetch_one(&db)
                .await
                .expect("same account picture");
            assert_eq!(bytes, [1, 2, 3]);
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn image_placeholders_are_added_to_an_old_database() {
    on_each_database("placeholders_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO media(id, filename, mime, size, uploader, uploaded_at) VALUES('m1', 'cat.png', 'image/png', 3, 'alice', 9)",
            "ALTER TABLE media DROP COLUMN thumbhash",
            "ALTER TABLE media DROP COLUMN width",
            "ALTER TABLE media DROP COLUMN height",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::PLACEHOLDERS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM media WHERE id = 'm1' AND filename = 'cat.png' AND mime = 'image/png' AND size = 3 AND uploader = 'alice' AND uploaded_at = 9").await,
                1,
                "{round}: the old file keeps its values"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM media WHERE thumbhash IS NULL AND width IS NULL AND height IS NULL").await,
                i64::from(round == 0),
                "{round}: an old file has no placeholder"
            );
            if round == 0 {
                sqlx::query("UPDATE media SET thumbhash = 'abc', width = 4, height = 3")
                    .execute(&db)
                    .await
                    .expect("placeholder");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn picture_links_are_added_to_an_old_database() {
    on_each_database("picture_links_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO embeds(url, site_name, title, description, image_url, color, fetched_at) VALUES('https://example.com/', 'Example', 'Kept', NULL, NULL, '#123456', 9)",
            "ALTER TABLE embeds DROP COLUMN media_kind",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::PICTURE_LINKS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM embeds WHERE url = 'https://example.com/' AND title = 'Kept' AND color = '#123456' AND fetched_at = 9").await,
                1,
                "{round}: the old preview keeps its values"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM embeds WHERE media_kind IS NULL").await,
                i64::from(round == 0),
                "{round}: an old preview is a page"
            );
            if round == 0 {
                sqlx::query("UPDATE embeds SET media_kind = 'gif'")
                    .execute(&db)
                    .await
                    .expect("kind");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn link_preview_colors_are_added_to_an_old_database() {
    on_each_database("embed_color_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO embeds(url, site_name, title, description, image_url, fetched_at) VALUES('https://example.com/', 'Example', 'Kept', 'A page', NULL, 9)",
            "ALTER TABLE embeds DROP COLUMN color",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::EMBED_COLOR_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM embeds WHERE url = 'https://example.com/' AND site_name = 'Example' AND title = 'Kept' AND description = 'A page' AND fetched_at = 9").await,
                1,
                "{round}: the old preview keeps its values"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM embeds WHERE color IS NULL").await,
                i64::from(round == 0),
                "{round}: an old preview has no color"
            );
            if round == 0 {
                sqlx::query("UPDATE embeds SET color = '#ff0000'")
                    .execute(&db)
                    .await
                    .expect("color");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn change_server_profile_is_given_to_stored_everyone_permissions() {
    on_each_database("change_profile_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let bit = rchat_perms::registry::value("ChangeProfile") as i64;
        let old_base = (rchat_perms::masks::BASE as i64) & !bit;
        let narrow = (rchat_perms::masks::VIEW | rchat_perms::masks::SEND) as i64;
        for sql in [
            format!("INSERT INTO servers(name, display_name, creator, created_at, everyone_perms) VALUES('club', 'Club', 'alice', 7, {old_base})"),
            format!("INSERT INTO servers(name, display_name, creator, created_at, everyone_perms) VALUES('cut', 'Cut', 'alice', 8, {narrow})"),
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('den', 'Den', 'alice', 9)".to_string(),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'bob', 0, 0, 5)".to_string(),
            "INSERT INTO member_profiles(server, username, name, updated_at) VALUES('club', 'bob', 'Robert', 6)".to_string(),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::CHANGE_PROFILE_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let club = match round {
                0 => old_base | bit | CREATE_RIGHTS,
                _ => old_base,
            };
            assert_eq!(
                count(&db, "SELECT everyone_perms FROM servers WHERE name = 'club'").await,
                club,
                "{round}: @everyone gets Change server profile once"
            );
            assert_eq!(
                count(&db, "SELECT everyone_perms FROM servers WHERE name = 'cut'").await,
                narrow | bit | CREATE_RIGHTS,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'den' AND everyone_perms IS NULL").await,
                1,
                "{round}: a server that stores no @everyone permissions follows the defaults"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM member_profiles WHERE server = 'club' AND username = 'bob' AND name = 'Robert' AND updated_at = 6").await,
                1,
                "{round}: stored profiles stay"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM members WHERE server = 'club' AND username = 'bob' AND joined_at = 5").await,
                1,
                "{round}"
            );
            if round == 0 {
                let sql = format!("UPDATE servers SET everyone_perms = {old_base} WHERE name = 'club'");
                sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                    .execute(&db)
                    .await
                    .expect(&sql);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn channel_features_are_added_to_an_old_database() {
    on_each_database("channel_features_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE channel_features",
            "INSERT INTO servers(name, display_name, created_at) VALUES('prior', 'Prior', 4)",
            "INSERT INTO server_features(server, feature, enabled) VALUES('prior', 'attachments', 0)",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('prior', 'chat', 'text', 5)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::CHANNEL_FEATURES_VERSION - 1).to_string()).execute(&db).await.expect("old version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM server_features WHERE server='prior' AND enabled=0").await,1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM channel_features").await,round);
            if round == 0 {
                sqlx::query("INSERT INTO channel_features(channel_id, server, feature, enabled) SELECT id, server, 'custom_embeds', 0 FROM channels WHERE server='prior'").execute(&db).await.expect("channel choice");
            } else {
                sqlx::query("DELETE FROM channels WHERE server='prior'").execute(&db).await.expect("delete");
                assert_eq!(count(&db, "SELECT COUNT(*) FROM channel_features").await, 0);
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn server_features_are_added_to_an_old_database() {
    on_each_database("server_features_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE server_features",
            "INSERT INTO servers(name, display_name, created_at, profiles_mode) VALUES('old', 'Old', 3, 'off')",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('old', 'chat', 'text', 3)",
            "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'hi', 4 FROM channels WHERE server = 'old'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::SERVER_FEATURES_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM server_features").await,
                round,
                "{round}: the table is there, empty at first, and keeps what was written"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'old' AND display_name = 'Old' AND profiles_mode = 'off'").await,
                1,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM messages m JOIN channels c ON c.id = m.channel_id WHERE c.server = 'old' AND m.content = 'hi'").await,
                1,
                "{round}"
            );
            if round == 0 {
                sqlx::query("INSERT INTO server_features(server, feature, enabled) VALUES('old', 'attachments', 0)")
                    .execute(&db)
                    .await
                    .expect("choice");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn p2p_listings_are_added_to_an_old_database() {
    on_each_database("p2p_listings_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE p2p_listings",
            "INSERT INTO p2p_identities(username, ik, record, updated_at) VALUES('alice', 'ik1', '{}', 5)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::P2P_LISTINGS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM p2p_listings").await,
                round,
                "{round}: the table is there, and keeps what was written"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM p2p_identities WHERE username = 'alice' AND ik = 'ik1' AND updated_at = 5").await,
                1,
                "{round}"
            );
            if round == 0 {
                sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'alice', 'fixture', 'text', 'identicon', 1) ON CONFLICT(username) DO NOTHING")
                    .execute(&db)
                    .await
                    .expect("user");
                sqlx::query("INSERT INTO p2p_listings(room, username, ik, name, mode, peers, sig, signed_at, refreshed_at, created_at) VALUES('r', 'alice', 'ik1', 'Club', 'name', '[]', 's', 1, 1, 1)")
                    .execute(&db)
                    .await
                    .expect("listing");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn room_publications_are_added_to_an_old_database() {
    on_each_database("room_publications_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE room_widgets",
            "DROP TABLE room_guest_sessions",
            "DROP TABLE room_publications",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'alice', 'fixture', 'text', 'identicon', 1)",
            "INSERT INTO p2p_listings(room, username, ik, name, mode, peers, sig, signed_at, refreshed_at, created_at) VALUES('r', 'alice', 'ik1', 'Club', 'name', '[]', 's', 1, 1, 1)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::ROOM_PUBLICATIONS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM room_publications").await,
                round,
                "{round}: the table is there, and keeps what was written"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM p2p_listings WHERE room = 'r' AND username = 'alice' AND name = 'Club'").await,
                1,
                "{round}: what the database held stays"
            );
            if round == 0 {
                sqlx::query("INSERT INTO room_publications(id, room, bridge_ik, name, created_at, updated_at) VALUES('p1', 'r', 'ik1', 'Club', 5, 5)")
                    .execute(&db)
                    .await
                    .expect("publication");
            } else {
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM room_publications WHERE id = 'p1' AND read = 0 AND chat = 0 AND voice = 0 AND created_at = 5").await,
                    1,
                    "{round}: nothing is open to visitors unless a room says so"
                );
                assert!(
                    sqlx::query("INSERT INTO room_publications(id, room, bridge_ik, name, created_at, updated_at) VALUES('p2', 'r', 'ik1', 'Club', 6, 6)")
                        .execute(&db)
                        .await
                        .is_err(),
                    "a room has one publication"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn room_widgets_are_added_to_an_old_database() {
    on_each_database("room_widgets_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE room_widgets",
            "INSERT INTO room_publications(id, room, bridge_ik, read, name, created_at, updated_at) VALUES('p1', 'r', 'ik1', 1, 'Club', 5, 5)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::ROOM_WIDGETS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM room_widgets").await,
                round,
                "{round}: the table is there, and keeps what was written"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM room_publications WHERE id = 'p1' AND read = 1 AND name = 'Club'").await,
                1,
                "{round}: what the database held stays"
            );
            if round == 0 {
                sqlx::query("INSERT INTO room_widgets(id, publication, frame, ch, mode, revision) VALUES('r1', 'p1', 'f1', 'c1', 'public_read', 'x')")
                    .execute(&db)
                    .await
                    .expect("frame");
            } else {
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM room_widgets WHERE id = 'r1' AND enabled = 0 AND composer = 0 AND origins = '[]' AND rev = 0").await,
                    1,
                    "{round}: a frame is off until the room turns it on"
                );
                assert!(
                    sqlx::query("INSERT INTO room_widgets(id, publication, frame, ch, mode, revision) VALUES('r2', 'p1', 'f1', 'c2', 'public_read', 'y')")
                        .execute(&db)
                        .await
                        .is_err(),
                    "a frame id is kept once per publication"
                );
                sqlx::query("DELETE FROM room_publications WHERE id = 'p1'")
                    .execute(&db)
                    .await
                    .expect("unpublish");
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM room_widgets").await,
                    0,
                    "{round}: frames go with their publication"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn room_guest_sessions_are_added_to_an_old_database() {
    on_each_database("room_guest_sessions_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE room_guest_sessions",
            "INSERT INTO room_publications(id, room, bridge_ik, read, chat, name, created_at, updated_at) VALUES('p1', 'r', 'ik1', 1, 1, 'Club', 5, 5)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::ROOM_GUEST_SESSIONS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM room_guest_sessions").await,
                round,
                "{round}: the table is there, and keeps what was written"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM room_publications WHERE id = 'p1' AND chat = 1").await,
                1,
                "{round}: what the database held stays"
            );
            if round == 0 {
                sqlx::query("INSERT INTO room_guest_sessions(secret, publication, author, address, last_used) VALUES('s1', 'p1', 'g1', 'a1', 5)")
                    .execute(&db)
                    .await
                    .expect("session");
            } else {
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM room_guest_sessions WHERE secret = 's1' AND blocked_until = 0").await,
                    1,
                    "{round}: a session starts unpaused"
                );
                assert!(
                    sqlx::query("INSERT INTO room_guest_sessions(secret, publication, author, address, last_used) VALUES('s2', 'p1', 'g1', 'a2', 6)")
                        .execute(&db)
                        .await
                        .is_err(),
                    "a guest id is used once per publication"
                );
                sqlx::query("DELETE FROM room_publications WHERE id = 'p1'")
                    .execute(&db)
                    .await
                    .expect("unpublish");
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM room_guest_sessions").await,
                    0,
                    "{round}: sessions go with their publication"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn ban_is_given_to_every_holder_of_kick() {
    use crate::api::access::perms::Perm;
    on_each_database("ban_members_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let (kick, ban) = (Perm::Kick as i64, Perm::BanMembers as i64);
        let server = Perm::ManageServer as i64;
        for sql in [
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)".to_string(),
            format!("INSERT INTO servers(name, display_name, creator, created_at, everyone_perms) VALUES('open', 'Open', 'alice', 8, {})", kick | 131072),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'alice', 1, 0, 5)".to_string(),
            format!("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'bob', 1, {}, 5)", kick | server),
            format!("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'carol', 1, {server}, 5)"),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'dave', 0, 0, 6)".to_string(),
            format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'mods', '#ffffff', {kick}, 2)"),
            format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'hosts', '#ffffff', {server}, 1)"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::BAN_MEMBERS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let bob = match round {
                0 => kick | server | ban | AUTOMATION_RIGHTS,
                _ => kick | server,
            };
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'bob'").await,
                bob,
                "{round}: an admin with Kick gets Ban once"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'alice'").await,
                0,
                "{round}: an admin with every permission keeps the empty mask"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'carol'").await,
                server | AUTOMATION_RIGHTS,
                "{round}: an admin without Kick gets nothing"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'dave'").await,
                0,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM roles WHERE server = 'club' AND name = 'mods'").await,
                kick | ban,
                "{round}: a role with Kick gets Ban"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM roles WHERE server = 'club' AND name = 'hosts'").await,
                server | AUTOMATION_RIGHTS,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT everyone_perms FROM servers WHERE name = 'open'").await,
                kick | 131072 | ban | CREATE_RIGHTS,
                "{round}: @everyone with Kick gets Ban"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND everyone_perms IS NULL").await,
                1,
                "{round}"
            );
            if round == 0 {
                let sql = format!("UPDATE members SET perms = {} WHERE username = 'bob'", kick | server);
                sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                    .execute(&db)
                    .await
                    .expect(&sql);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn manage_automations_is_given_to_every_holder_of_manage_server() {
    use crate::api::access::perms::Perm;
    on_each_database("manage_automations_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let (server, automations) = (
            Perm::ManageServer as i64,
            Perm::ManageAutomations as i64,
        );
        let kick = Perm::Kick as i64;
        for sql in [
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)".to_string(),
            format!("INSERT INTO servers(name, display_name, creator, created_at, everyone_perms) VALUES('open', 'Open', 'alice', 8, {})", server | 131072),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'alice', 1, 0, 5)".to_string(),
            format!("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'bob', 1, {}, 5)", kick | server),
            format!("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'carol', 1, {kick}, 5)"),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'dave', 0, 0, 6)".to_string(),
            format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'mods', '#ffffff', {kick}, 2)"),
            format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'hosts', '#ffffff', {server}, 1)"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::MANAGE_AUTOMATIONS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let bob = match round {
                0 => kick | server | automations,
                _ => kick | server,
            };
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'bob'").await,
                bob,
                "{round}: an admin with Manage server settings gets Manage automations once"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'alice'").await,
                0,
                "{round}: an admin with every permission keeps the empty mask"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'carol'").await,
                kick,
                "{round}: an admin without Manage server settings gets nothing"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'dave'").await,
                0,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM roles WHERE server = 'club' AND name = 'hosts'").await,
                server | automations,
                "{round}: a role with Manage server settings gets Manage automations"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM roles WHERE server = 'club' AND name = 'mods'").await,
                kick,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT everyone_perms FROM servers WHERE name = 'open'").await,
                server | 131072 | automations,
                "{round}: a stored @everyone set with Manage server settings gets it"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND everyone_perms IS NULL").await,
                1,
                "{round}"
            );
            if round == 0 {
                let sql = format!("UPDATE members SET perms = {} WHERE username = 'bob'", kick | server);
                sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                    .execute(&db)
                    .await
                    .expect(&sql);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn create_invites_is_given_to_every_holder_of_manage_invites() {
    use crate::api::access::perms::Perm;
    on_each_database("create_invites_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let (kick, ban) = (Perm::ManageInvites as i64, Perm::CreateInvites as i64);
        let server = Perm::ManageServer as i64;
        for sql in [
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)".to_string(),
            format!("INSERT INTO servers(name, display_name, creator, created_at, everyone_perms) VALUES('open', 'Open', 'alice', 8, {})", kick | 131072),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'alice', 1, 0, 5)".to_string(),
            format!("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'bob', 1, {}, 5)", kick | server),
            format!("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'carol', 1, {server}, 5)"),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'dave', 0, 0, 6)".to_string(),
            format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'mods', '#ffffff', {kick}, 2)"),
            format!("INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'hosts', '#ffffff', {server}, 1)"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::CREATE_INVITES_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let bob = match round {
                0 => kick | server | ban | AUTOMATION_RIGHTS,
                _ => kick | server,
            };
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'bob'").await,
                bob,
                "{round}: an admin with Manage invites gets Create invites once"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'alice'").await,
                0,
                "{round}: an admin with every permission keeps the empty mask"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'carol'").await,
                server | AUTOMATION_RIGHTS,
                "{round}: an admin without Manage invites gets nothing"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM members WHERE server = 'club' AND username = 'dave'").await,
                0,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM roles WHERE server = 'club' AND name = 'mods'").await,
                kick | ban,
                "{round}: a role with Manage invites gets Create invites"
            );
            assert_eq!(
                count(&db, "SELECT perms FROM roles WHERE server = 'club' AND name = 'hosts'").await,
                server | AUTOMATION_RIGHTS,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT everyone_perms FROM servers WHERE name = 'open'").await,
                kick | 131072 | ban,
                "{round}: @everyone with Manage invites gets Create invites"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND everyone_perms IS NULL").await,
                1,
                "{round}"
            );
            if round == 0 {
                let sql = format!("UPDATE members SET perms = {} WHERE username = 'bob'", kick | server);
                sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                    .execute(&db)
                    .await
                    .expect(&sql);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn member_list_visibility_is_added_to_an_old_database() {
    on_each_database("member_list_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let view_members = rchat_perms::masks::VIEW_MEMBERS as i64;
        let old_base = (rchat_perms::masks::BASE as i64) & !view_members;
        let narrow = (rchat_perms::masks::VIEW | rchat_perms::masks::SEND) as i64;
        for sql in [
            format!("INSERT INTO servers(name, display_name, creator, created_at, members_visible, everyone_perms) VALUES('club', 'Club', 'alice', 7, 0, {old_base})"),
            format!("INSERT INTO servers(name, display_name, creator, created_at, everyone_perms) VALUES('cut', 'Cut', 'alice', 8, {narrow})"),
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('den', 'Den', 'alice', 9)".to_string(),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'bob', 0, 0, 5)".to_string(),
            "ALTER TABLE servers DROP COLUMN hide_members".to_string(),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::VIEW_MEMBERS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name IN ('club', 'cut', 'den') AND hide_members = 0").await,
                3 - i64::from(round == 1),
                "{round}: old servers start without hiding their member list"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'den' AND hide_members = 1 AND everyone_perms IS NULL").await,
                i64::from(round == 1),
                "{round}: a choice made after the upgrade survives a restart"
            );
            let club = match round {
                0 => old_base | view_members | CREATE_RIGHTS,
                _ => old_base,
            };
            assert_eq!(
                count(&db, "SELECT everyone_perms FROM servers WHERE name = 'club'").await,
                club,
                "{round}: @everyone gets View members once"
            );
            assert_eq!(
                count(&db, "SELECT everyone_perms FROM servers WHERE name = 'cut'").await,
                narrow | view_members | rchat_perms::registry::value("ChangeProfile") as i64 | CREATE_RIGHTS,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND display_name = 'Club' AND created_at = 7 AND members_visible = 0").await,
                1,
                "{round}: the old server keeps its options"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM members WHERE server = 'club' AND username = 'bob' AND joined_at = 5").await,
                1,
                "{round}"
            );
            if round == 0 {
                for sql in [
                    format!("UPDATE servers SET everyone_perms = {old_base} WHERE name = 'club'"),
                    "UPDATE servers SET hide_members = 1 WHERE name = 'den'".to_string(),
                ] {
                    sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                        .execute(&db)
                        .await
                        .expect(&sql);
                }
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn everyone_invites_follow_the_join_mode() {
    use crate::api::access::perms::Perm;
    on_each_database("everyone_invites_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let create = Perm::CreateInvites as i64;
        let kept = rchat_perms::masks::BASE as i64 & !create;
        let narrow = 1 | 2 | 131072;
        let far = 4_000_000_000i64;
        for sql in [
            "DROP INDEX IF EXISTS idx_members_invited_by".to_string(),
            "ALTER TABLE members DROP COLUMN invited_by".to_string(),
            format!("INSERT INTO servers(name, display_name, creator, created_at, everyone_perms) VALUES('named', 'Named', 'alice', 1, {narrow})"),
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('plain', 'Plain', 'alice', 1)".to_string(),
            format!("INSERT INTO servers(name, display_name, creator, created_at, password_hash, join_mode, everyone_perms) VALUES('inv', 'Inv', 'alice', 1, '!none', 'invite', {narrow})"),
            "INSERT INTO servers(name, display_name, creator, created_at, password_hash, join_mode) VALUES('pw', 'Pw', 'alice', 1, 'hash', 'password')".to_string(),
            "INSERT INTO servers(name, display_name, creator, created_at, password_hash, join_mode) VALUES('shut', 'Shut', 'alice', 1, '!none', 'closed')".to_string(),
            "INSERT INTO servers(name, display_name, creator, created_at, password_hash) VALUES('old-open', 'Old open', 'alice', 1, '!none')".to_string(),
            "INSERT INTO servers(name, display_name, creator, created_at, password_hash) VALUES('old-shut', 'Old shut', 'alice', 1, '!none')".to_string(),
            "INSERT INTO server_passwords(server, hash, lookup, created_by, created_at, code_lookup) VALUES('old-open', '!x', 'l1', 'alice', 1, 'c1')".to_string(),
            format!("INSERT INTO server_passwords(server, hash, lookup, created_by, created_at, expires_at, code) VALUES('inv', '!x', 'l2', 'alice', 1, {far}, 'standing')"),
            "INSERT INTO members(server, username, is_admin, perms, joined_at, joined_via) SELECT 'old-open', 'bob', 0, 0, 2, id FROM server_passwords WHERE lookup = 'l1'".to_string(),
            "INSERT INTO members(server, username, is_admin, perms, joined_at, joined_via) SELECT 'inv', 'carol', 0, 0, 2, id FROM server_passwords WHERE lookup = 'l2'".to_string(),
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('named', 'dave', 0, 0, 2)".to_string(),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&db)
                .await
                .expect(&sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::EVERYONE_INVITES_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let mask = |name: &str| {
                format!("SELECT COALESCE(everyone_perms, -1) FROM servers WHERE name = '{name}'")
            };
            for (name, want, why) in [
                (
                    "named",
                    match round {
                        0 => narrow | create,
                        _ => narrow,
                    },
                    "a name server's stored @everyone gains it, once",
                ),
                ("inv", narrow | create, "so does an invite server's"),
                ("plain", -1, "a name server that stores none follows the defaults"),
                ("old-open", -1, "a server without a stored mode and a live link is invite only"),
                ("pw", kept, "a password server keeps the old defaults"),
                ("shut", kept, "so does a closed one"),
                ("old-shut", kept, "and one without a stored mode or a live link"),
                ("rchat", -1, "the built-in server keeps what it stored"),
            ] {
                assert_eq!(count(&db, &mask(name)).await, want, "{round}: {name}: {why}");
            }
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM members WHERE server = 'old-open' AND username = 'bob' AND invited_by = 'alice' AND joined_at = 2").await,
                1,
                "{round}: who joined with a link records its maker"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM members WHERE invited_by IS NULL AND username IN ('carol', 'dave')").await,
                2,
                "{round}: the server link and no link record nobody"
            );
            if round == 0 {
                sqlx::query("UPDATE servers SET everyone_perms = $1 WHERE name = 'named'")
                    .bind(narrow)
                    .execute(&db)
                    .await
                    .expect("narrow again");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn link_codes_are_added_to_an_old_database() {
    on_each_database("link_codes_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE server_passwords DROP COLUMN link_code",
            "ALTER TABLE server_passwords DROP COLUMN link_code_sealed",
            "ALTER TABLE server_passwords DROP COLUMN channel_id",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)",
            "INSERT INTO server_passwords(server, label, hash, lookup, created_by, created_at, code_lookup) VALUES('club', 'old', '!x', 'l1', 'alice', 3, 'c1')",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::LINK_CODES_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM server_passwords WHERE server = 'club' AND label = 'old' AND created_at = 3 AND link_code = '' AND link_code_sealed IS NULL AND channel_id IS NULL").await,
                1,
                "{round}: an old link keeps its row and has no kept code or landing"
            );
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn an_upgraded_server_stays_open_until_invites_are_paused() {
    on_each_database("invite_pause_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE servers DROP COLUMN joins_paused_at",
            "ALTER TABLE servers DROP COLUMN joins_paused_until",
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 1)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::JOINS_PAUSED_VERSION - 1).to_string())
            .execute(&db).await.expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            let pause: (Option<i64>, Option<i64>) = sqlx::query_as("SELECT joins_paused_at, joins_paused_until FROM servers WHERE name='club'")
                .fetch_one(&db).await.expect("preserved server");
            if round == 0 {
                assert_eq!(pause, (None, None));
                sqlx::query("UPDATE servers SET joins_paused_at=5, joins_paused_until=3605 WHERE name='club'")
                    .execute(&db).await.expect("pause");
            } else {
                assert_eq!(pause, (Some(5), Some(3605)));
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn existing_invites_admit_members_after_upgrade() {
    on_each_database("guest_link_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE server_passwords DROP COLUMN guests_only",
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 1)",
            "INSERT INTO server_passwords(server, hash, lookup, code_lookup, created_at) VALUES('club','held','prior-link','prior-code',1)",
            "UPDATE settings SET value='84' WHERE key='schema_version'",
        ] { sqlx::query(sql).execute(&db).await.expect(sql); }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, "SELECT guests_only FROM server_passwords WHERE lookup='prior-link'").await, round);
            if round == 0 {
                sqlx::query("UPDATE server_passwords SET guests_only=1 WHERE lookup='prior-link'").execute(&db).await.expect("guest link");
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn voice_user_limit_upgrades_existing_channels_and_survives_restart() {
    on_each_database("voice_user_limit_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE channels DROP COLUMN user_limit",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('club','talk','voice',1)",
            "UPDATE settings SET value = '90' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for expected in [0, 4] {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT user_limit FROM channels WHERE server = 'club' AND name = 'talk'").await, expected);
            if expected == 0 {
                sqlx::query("UPDATE channels SET user_limit = 4 WHERE server = 'club' AND name = 'talk'").execute(&db).await.expect("set a limit");
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn move_members_upgrades_only_full_v90_administration_masks() {
    on_each_database("move_members_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let full = 10_200_675_327_i64;
        let move_members = Perm::MoveMembers as i64;
        let kick = Perm::Kick as i64;
        let cases = [
            // Name, admin flag, stored member/role bits, whether these are full management rights.
            ("explicit", 1_i64, full, true),
            ("with_invites", 1, full | CREATE_RIGHTS, true),
            ("short_one", 1, (full & !kick) | CREATE_RIGHTS, false),
            ("manager", 1, Perm::ManageChannels as i64, false),
            ("regular", 0, full, true),
            ("zero", 1, 0, false),
        ];
        for (name, admin, bits, _) in cases {
            sqlx::query("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('rchat', $1, $2, $3, 1)")
                .bind(name).bind(admin).bind(bits).execute(&db).await.expect("member");
            sqlx::query("INSERT INTO roles(server, name, color, perms) VALUES('rchat', $1, '#ffffff', $2)")
                .bind(name).bind(bits).execute(&db).await.expect("role");
        }
        sqlx::query("UPDATE settings SET value = '90' WHERE key = 'schema_version'")
            .execute(&db).await.expect("version");
        close(&db).await;

        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            for (name, admin, bits, held_all) in cases {
                let stored: (i64, i64) = sqlx::query_as(
                    "SELECT m.perms, r.perms FROM members m JOIN roles r ON r.server = m.server AND r.name = m.username WHERE m.server = 'rchat' AND m.username = $1",
                ).bind(name).fetch_one(&db).await.expect("stored permissions");
                let grant = if held_all && (name != "explicit" || round == 0) { move_members } else { 0 };
                let server = bits & Perm::ManageServer as i64 != 0;
                let grant = grant | if server && (name != "explicit" || round == 0) { AUTOMATION_RIGHTS } else { 0 };
                let grant = grant | if bits & Perm::ManageChannels as i64 != 0 && (name != "explicit" || round == 0) { APP_RIGHTS } else { 0 };
                let member = if admin == 1 { bits | grant } else { bits };
                assert_eq!(stored, (member, bits | grant), "{name}, start {round}");
            }
            if round == 0 {
                // Revoking only Move members on v91 stores exactly the old full mask again.
                for sql in [
                    "UPDATE members SET perms = $1 WHERE server = 'rchat' AND username = 'explicit'",
                    "UPDATE roles SET perms = $1 WHERE server = 'rchat' AND name = 'explicit'",
                ] {
                    sqlx::query(sql).bind(full).execute(&db).await.expect("revoke");
                }
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn saved_sessions_gain_distinct_handles_that_survive_restart() {
    on_each_database("session_handles_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        sqlx::query("DROP INDEX idx_tokens_session_id").execute(&db).await.expect("index");
        for column in ["session_id", "client_label", "sign_in_method", "first_address", "first_network",
                       "last_address", "last_network", "address_at", "notice_id", "notice_client", "notice_at"] {
            sqlx::query(sqlx::AssertSqlSafe(format!("ALTER TABLE tokens DROP COLUMN {column}")))
                .execute(&db).await.expect("earlier token schema");
        }
        sqlx::query("INSERT INTO tokens(token, username, created_at, last_used_at) VALUES ($1, 'saved', 100, 110), ($2, 'saved', 101, 111)")
            .bind(secret_key("one")).bind(secret_key("two")).execute(&db).await.expect("sessions");
        sqlx::query("UPDATE settings SET value='91' WHERE key='schema_version'").execute(&db).await.expect("version");
        close(&db).await;
        let mut first = None;
        for _ in 0..2 {
            let db=open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db,STORED_SCHEMA).await,SCHEMA_VERSION);
            let handles:Vec<String>=sqlx::query_scalar("SELECT session_id FROM tokens WHERE username='saved' AND client_label IS NULL AND sign_in_method IS NULL AND first_network IS NULL AND last_network IS NULL AND address_at IS NULL AND notice_id IS NULL ORDER BY last_used_at").fetch_all(&db).await.expect("preserved sessions");
            assert_eq!(handles.len(),2);
            assert!(handles.iter().all(|id| id.len()==32 && id.bytes().all(|b| b.is_ascii_hexdigit())));
            assert_ne!(handles[0],handles[1]);
            if let Some(prior) = &first { assert_eq!(&handles,prior); }
            first=Some(handles);
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn channel_posting_defaults_preserve_existing_channels_on_upgrade() {
    on_each_database("channel_intake_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let id: i64 =
            sqlx::query_scalar("SELECT id FROM channels WHERE kind='text' ORDER BY id LIMIT 1")
                .fetch_one(&db)
                .await
                .expect("saved channel");
        for col in ["member_posts", "follows_max"] {
            let sql = format!("ALTER TABLE channels DROP COLUMN {col}");
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&db)
                .await
                .expect("older schema");
        }
        sqlx::query("UPDATE settings SET value='93' WHERE key='schema_version'")
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for expected in [1_i64, 0] {
            let db = open_started(Some(&url)).await.expect("upgrade");
            let row: (i64, Option<i64>) =
                sqlx::query_as("SELECT member_posts,follows_max FROM channels WHERE id=$1")
                    .bind(id)
                    .fetch_one(&db)
                    .await
                    .expect("intake settings");
            assert_eq!(row, (expected, (expected == 0).then_some(3)));
            sqlx::query("UPDATE channels SET member_posts=0,follows_max=3 WHERE id=$1")
                .bind(id)
                .execute(&db)
                .await
                .expect("persist settings");
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn announcement_settings_default_to_manual_and_survive_reopening() {
    on_each_database("announcement_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let channel: i64 =
            sqlx::query_scalar("SELECT id FROM channels WHERE kind='text' ORDER BY id LIMIT 1")
                .fetch_one(&db).await.expect("channel");
        let post: i64 = sqlx::query_scalar(
            "INSERT INTO messages(channel_id,author,content,created_at) VALUES($1,'reporter','A saved post',100) RETURNING id",
        ).bind(channel).fetch_one(&db).await.expect("existing post");
        for sql in [
            "ALTER TABLE channels DROP COLUMN announce",
            "ALTER TABLE channels DROP COLUMN auto_publish",
            "DROP INDEX idx_published_channel",
            "DROP INDEX idx_published_server",
            "UPDATE settings SET value='94' WHERE key='schema_version'",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&db).await.expect("old schema");
        }
        close(&db).await;
        for (enabled,published) in [(0, None), (1, Some(120_i64))] {
            let db=open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db,STORED_SCHEMA).await, SCHEMA_VERSION);
            let row:(i64,i64,String,Option<i64>)=sqlx::query_as("SELECT c.announce,c.auto_publish,m.content,p.published_at FROM channels c JOIN messages m ON m.channel_id=c.id LEFT JOIN published_messages p ON p.message_id=m.id WHERE m.id=$1")
                .bind(post).fetch_one(&db).await.expect("previous post");
            assert_eq!(row,(enabled,enabled,"A saved post".into(),published));
            if enabled==0 {
                sqlx::query("UPDATE channels SET announce=1,auto_publish=1 WHERE id=$1")
                    .bind(channel).execute(&db).await.expect("change settings");
                sqlx::query("INSERT INTO published_messages(message_id,server,channel_id,published_at) SELECT $1,server,id,120 FROM channels WHERE id=$2")
                    .bind(post).bind(channel).execute(&db).await.expect("publication");
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn follow_copy_files_arrive_and_old_copies_carry_none() {
    on_each_database("follow_files_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let server: String = sqlx::query_scalar("SELECT name FROM servers ORDER BY name LIMIT 1")
            .fetch_one(&db)
            .await
            .expect("server");
        let copy: i64 = sqlx::query_scalar(
            "INSERT INTO follow_copies(server,source_server_name,source_channel_name,published_at,synced_edit,created_at) VALUES($1,'News','updates',50,7,60) RETURNING id",
        )
        .bind(&server)
        .fetch_one(&db)
        .await
        .expect("existing copy");
        for sql in [
            "DROP INDEX idx_follow_copies_media",
            "ALTER TABLE follow_copies DROP COLUMN media_id",
            "ALTER TABLE follow_copies DROP COLUMN media_size",
            "ALTER TABLE follow_copies DROP COLUMN media_mime",
            "ALTER TABLE follow_copies DROP COLUMN media_spoiler",
            "UPDATE settings SET value='96' WHERE key='schema_version'",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&db)
                .await
                .expect("old schema");
        }
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            let kept: (String, String, i64, i64) = sqlx::query_as(
                "SELECT source_server_name,source_channel_name,published_at,synced_edit FROM follow_copies WHERE id=$1",
            )
            .bind(copy)
            .fetch_one(&db)
            .await
            .expect("old copy");
            assert_eq!(kept, ("News".into(), "updates".into(), 50, 7));
            let file: (Option<String>, Option<i64>, Option<String>, i64) = sqlx::query_as(
                "SELECT media_id,media_size,media_mime,media_spoiler FROM follow_copies WHERE id=$1",
            )
            .bind(copy)
            .fetch_one(&db)
            .await
            .expect("old copy file");
            assert_eq!(file, (None, None, None, 0));
            let sql = match is_sqlite(&db) {
                true => "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_follow_copies_media'",
                false => "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = 'idx_follow_copies_media'",
            };
            assert_eq!(count(&db, sql).await, 1);
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn channel_follow_tables_arrive_and_old_webhooks_stay_incoming() {
    on_each_database("follow_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let (server, channel): (String, i64) =
            sqlx::query_as("SELECT server,id FROM channels WHERE kind='text' ORDER BY id LIMIT 1")
                .fetch_one(&db)
                .await
                .expect("channel");
        let hook: i64 = sqlx::query_scalar(
            "INSERT INTO webhooks(server,channel_id,name,token_hash,created_at) VALUES($1,$2,'Old relay','hash',100) RETURNING id",
        )
        .bind(&server)
        .bind(channel)
        .fetch_one(&db)
        .await
        .expect("existing webhook");
        for sql in [
            "DROP TABLE follow_jobs",
            "DROP TABLE follow_copies",
            "DROP TABLE channel_follows",
            "DROP TABLE missed_publications",
            "ALTER TABLE webhooks DROP COLUMN kind",
            "UPDATE settings SET value='95' WHERE key='schema_version'",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&db)
                .await
                .expect("old schema");
        }
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            let row: (String, String) =
                sqlx::query_as("SELECT kind,name FROM webhooks WHERE id=$1")
                    .bind(hook)
                    .fetch_one(&db)
                    .await
                    .expect("old webhook");
            assert_eq!(row, ("incoming".into(), "Old relay".into()));
            for table in ["channel_follows", "follow_copies", "follow_jobs", "missed_publications"] {
                assert_eq!(count(&db, &format!("SELECT COUNT(*) FROM {table}")).await, 0);
            }
            for index in ["idx_follow_copies_server", "idx_missed_publications_server"] {
                let sql = match is_sqlite(&db) {
                    true => format!(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = '{index}'"
                    ),
                    false => format!(
                        "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = '{index}'"
                    ),
                };
                assert_eq!(count(&db, &sql).await, 1, "{index}");
            }
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn peer_wake_tables_arrive_and_old_push_devices_stay_web() {
    on_each_database("push_wake_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', '', 'text', 'identicon', 1)",
            "INSERT INTO tokens(token, username, created_at) VALUES('h:tok', 'alice', 5)",
            "INSERT INTO push_subscriptions(username,session_key,device,endpoint_hash,service,attachment,label,created_at) VALUES('alice','h:tok','laptop','hash','relay.example','sealed','Laptop',7)",
            "DROP TABLE push_wake_accept",
            "DROP TABLE push_wake_routes",
            "DROP TABLE push_wake_nonces",
            "DROP TABLE push_wake_pace",
            "ALTER TABLE push_subscriptions DROP COLUMN transport",
            "UPDATE settings SET value='96' WHERE key='schema_version'",
        ] {
            let sql = if sql.contains("'sealed'") && !is_sqlite(&db) {
                sql.replace("'sealed'", "'sealed'::bytea")
            } else {
                sql.to_string()
            };
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&db)
                .await
                .expect("old schema");
        }
        close(&db).await;
        reopen_twice(Some(&url), async |db: Db| {
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            let row: (String, String, String) = sqlx::query_as(
                "SELECT transport,label,session_key FROM push_subscriptions WHERE username='alice'",
            )
            .fetch_one(&db)
            .await
            .expect("old device");
            assert_eq!(row, ("web".into(), "Laptop".into(), "h:tok".into()));
            for table in ["push_wake_routes", "push_wake_accept", "push_wake_nonces", "push_wake_pace"] {
                assert_eq!(count(&db, &format!("SELECT COUNT(*) FROM {table}")).await, 0);
            }
        })
        .await;
    })
    .await;
}

#[tokio::test]
async fn p2p_hook_tables_are_added_to_an_old_database() {
    on_each_database("p2p_hooks_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE p2p_hook_posts",
            "DROP TABLE p2p_hooks",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'alice', 'fixture', 'text', 'identicon', 1)",
            "INSERT INTO p2p_identities(username, ik, record, updated_at) VALUES('alice', 'ik1', '{}', 5)",
            "UPDATE settings SET value = '100' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            for table in ["p2p_hooks", "p2p_hook_posts"] {
                assert_eq!(
                    count(&db, &format!("SELECT COUNT(*) FROM {table}")).await,
                    round,
                    "{round}: {table} is there, and keeps what was written"
                );
            }
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM p2p_identities WHERE username = 'alice' AND ik = 'ik1' AND updated_at = 5").await,
                1,
                "{round}"
            );
            if round == 0 {
                sqlx::query("INSERT INTO p2p_hooks(username, ik, room, hook, token_hash, created_at) VALUES('alice', 'ik1', 'room', 'hook', 'k:x', 3)")
                    .execute(&db)
                    .await
                    .expect("hook");
                sqlx::query("INSERT INTO p2p_hook_posts(hook_id, body, created_at, expires_at) SELECT id, '{}', 4, 9 FROM p2p_hooks")
                    .execute(&db)
                    .await
                    .expect("post");
            } else {
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM p2p_hook_posts p JOIN p2p_hooks h ON h.id = p.hook_id WHERE h.username = 'alice' AND h.last_used_at IS NULL AND p.body_sealed IS NULL AND p.expires_at = 9").await,
                    1,
                    "{round}"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn presence_choices_arrive_and_old_members_keep_following_their_account() {
    on_each_database("presence_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, appear_offline, created_at) VALUES('wren', 'Wren', 'hash', 'text', 'identicon', 1, 100)",
            "INSERT INTO servers(name, display_name, created_at) VALUES('aviary', 'Aviary', 100)",
            "INSERT INTO members(server, username, joined_at) VALUES('aviary', 'wren', 100)",
            "INSERT INTO server_features(server, feature, enabled) VALUES('aviary', 'calls', 0)",
            "DROP TABLE presence_choices",
            "UPDATE settings SET value='101' WHERE key='schema_version'",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&db)
                .await
                .expect("old schema");
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(
                    &db,
                    "SELECT appear_offline FROM users WHERE username = 'wren'"
                )
                .await,
                1
            );
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM server_features WHERE server = 'aviary' AND feature = 'calls' AND enabled = 0"
                )
                .await,
                1
            );
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM server_features WHERE feature = 'appear_offline'"
                )
                .await,
                0
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM presence_choices").await,
                round
            );
            let sql = match is_sqlite(&db) {
                true => {
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_presence_choices_user'"
                }
                false => {
                    "SELECT COUNT(*) FROM pg_indexes WHERE schemaname = current_schema() AND indexname = 'idx_presence_choices_user'"
                }
            };
            assert_eq!(count(&db, sql).await, 1);
            if round == 0 {
                sqlx::query("INSERT INTO presence_choices(server, username, choice) VALUES('aviary', 'wren', 'online')")
                    .execute(&db)
                    .await
                    .expect("a choice");
                assert!(
                    sqlx::query("INSERT INTO presence_choices(server, username, choice) VALUES('aviary', 'jay', 'away')")
                        .execute(&db)
                        .await
                        .is_err(),
                    "only online and offline are stored"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn onboarding_is_added_to_an_old_database_and_every_member_stays_in() {
    on_each_database("onboarding_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE member_channels",
            "DROP TABLE member_onboarding",
            "DROP TABLE server_onboarding",
            "DROP INDEX idx_members_gated",
            match is_sqlite(&db) {
                true => "DROP TRIGGER app_link_member_change",
                false => "DROP TRIGGER app_link_member_change ON members",
            },
            "ALTER TABLE members DROP COLUMN gate",
            "ALTER TABLE servers DROP COLUMN raid_until",
            "INSERT INTO servers(name, display_name, creator, created_at, joins_paused_until) VALUES('club', 'Club', 'alice', 7, 99)",
            "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'alice', 1, 0, 5), ('club', 'bob', 0, 0, 6)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::ONBOARDING_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM members WHERE server = 'club' AND gate = 0").await,
                2 + round,
                "{round}: every member is in"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM members WHERE server = 'club' AND gate <> 0").await,
                round,
                "{round}"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND raid_until IS NULL AND joins_paused_until = 99 AND created_at = 7").await,
                1,
                "{round}"
            );
            assert_eq!(index_count(&db, "idx_members_gated").await, 1, "{round}");
            for table in ["server_onboarding", "member_onboarding", "member_channels"] {
                assert_eq!(
                    count(&db, &format!("SELECT COUNT(*) FROM {table}")).await,
                    round,
                    "{round}: {table} is there and keeps what was written"
                );
            }
            if round == 0 {
                for sql in [
                    "INSERT INTO members(server, username, is_admin, perms, joined_at, gate) VALUES('club', 'carol', 0, 0, 8, 1), ('club', 'dave', 0, 0, 8, 0)",
                    "INSERT INTO server_onboarding(server, updated_at) VALUES('club', 9)",
                    "INSERT INTO member_onboarding(server, username, created_at) VALUES('club', 'carol', 9)",
                    "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'general', 'text', 1)",
                    "INSERT INTO member_channels(server, username, channel_id) SELECT 'club', 'carol', id FROM channels WHERE server = 'club'",
                ] {
                    sqlx::query(sql).execute(&db).await.expect(sql);
                }
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM server_onboarding WHERE enabled = 0 AND pending_view = 'read_only' AND config = '{}' AND rules_version = 0 AND status = 'ok' AND version = 0").await,
                    1,
                    "the defaults of a new config"
                );
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM member_onboarding WHERE answers = '{}' AND granted = '[]' AND channel_mode = 'all' AND todos = '[]' AND grandfathered = 0 AND approval_required = 0 AND sealed IS NULL").await,
                    1,
                    "the defaults of a member's onboarding"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn automations_are_added_to_an_old_database_and_keep_its_servers_and_audit_log() {
    on_each_database("automations_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE automation_cards",
            "DROP TABLE automation_marks",
            "DROP TABLE automation_runs",
            "DROP TABLE automation_jobs",
            "DROP TABLE tickets",
            "DROP TABLE automations",
            "DROP INDEX idx_audit_log_automation",
            "ALTER TABLE audit_log DROP COLUMN automation_id",
            "ALTER TABLE servers DROP COLUMN automations_paused",
            "ALTER TABLE servers DROP COLUMN automations_version",
            "INSERT INTO servers(name, display_name, creator, created_at, joins_paused_until) VALUES('club', 'Club', 'alice', 7, 99)",
            "INSERT INTO audit_log(server, actor, action, details, created_at) VALUES('club', 'alice', 'server.update', '{}', 8)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::AUTOMATIONS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, &format!("SELECT COUNT(*) FROM servers WHERE name = 'club' AND automations_paused = {round} AND automations_version = {} AND joins_paused_until = 99 AND created_at = 7", 3 * round)).await,
                1,
                "{round}: the server keeps its row, with nothing paused at first"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM audit_log WHERE server = 'club' AND action = 'server.update' AND automation_id IS NULL AND created_at = 8").await,
                1,
                "{round}: the old entry is kept"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM audit_log WHERE automation_id IS NOT NULL").await,
                round,
                "{round}"
            );
            assert_eq!(index_count(&db, "idx_audit_log_automation").await, 1, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM automations").await,
                round,
                "{round}: the table is there and keeps what was written"
            );
            if round == 0 {
                for sql in [
                    "INSERT INTO automations(server, name, body, created_at, updated_at) VALUES('club', 'Welcome', '{}', 9, 9)",
                    "INSERT INTO audit_log(server, actor, action, details, created_at, automation_id) SELECT 'club', 'alice', 'server.automation_create', '{}', 9, id FROM automations",
                    "UPDATE servers SET automations_paused = 1, automations_version = 3 WHERE name = 'club'",
                ] {
                    sqlx::query(sql).execute(&db).await.expect(sql);
                }
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM automations WHERE enabled = 1 AND kit IS NULL AND events = 0 AND guard = 0 AND owner IS NULL AND status = 'ok' AND status_detail IS NULL AND runs = 0 AND last_run_at IS NULL").await,
                    1,
                    "the defaults of a new automation"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn the_automation_queue_is_added_to_an_old_database_and_keeps_its_automations() {
    on_each_database("automation_queue_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE automation_runs",
            "DROP TABLE automation_effects",
            "DROP TABLE automation_dedupe",
            "DROP TABLE automation_jobs",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)",
            "INSERT INTO automations(server, name, body, owner, runs, last_run_at, created_at, updated_at) VALUES('club', 'Welcome', '{}', 'alice', 4, 5, 9, 9)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::AUTOMATION_QUEUE_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM automations WHERE server = 'club' AND name = 'Welcome' AND owner = 'alice' AND runs = 4 AND last_run_at = 5 AND status = 'ok'").await,
                1,
                "{round}: the automation keeps its row"
            );
            for index in [
                "idx_automation_jobs_due",
                "idx_automation_jobs_dedupe",
                "idx_automation_jobs_server",
                "idx_automation_jobs_automation",
                "idx_automation_jobs_username",
                "idx_automation_dedupe_until",
                "idx_automation_effects_at",
                "idx_automation_runs_automation",
                "idx_automation_runs_at",
            ] {
                assert_eq!(index_count(&db, index).await, 1, "{round}: {index}");
            }
            for table in [
                "automation_jobs",
                "automation_dedupe",
                "automation_effects",
                "automation_runs",
            ] {
                assert_eq!(
                    count(&db, &format!("SELECT COUNT(*) FROM {table}")).await,
                    round,
                    "{round}: {table} keeps what was written"
                );
            }
            if round == 0 {
                for sql in [
                    "INSERT INTO automation_jobs(server, automation_id, kind, due_at, created_at) SELECT 'club', id, 'event', 10, 10 FROM automations",
                    "INSERT INTO automation_dedupe(key, until) VALUES('1:member_joined:bob', 20)",
                    "INSERT INTO automation_effects(key, at) VALUES('1:member_joined:bob:a', 20)",
                    "INSERT INTO automation_runs(automation_id, at, outcome) SELECT id, 20, 'ok' FROM automations",
                ] {
                    sqlx::query(sql).execute(&db).await.expect(sql);
                }
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM automation_jobs WHERE payload = '{}' AND cause = '[]' AND claimed_by IS NULL AND claimed_until = 0 AND attempts = 0 AND dedupe IS NULL AND username IS NULL").await,
                    1,
                    "the defaults of a new job"
                );
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM automation_runs WHERE detail = '{}'").await,
                    1,
                    "the defaults of a new run"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn automation_posts_are_added_to_an_old_database_and_keep_its_messages() {
    on_each_database("automation_posts_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE component_entries",
            "DROP TABLE giveaways",
            "DROP TABLE automation_posts",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'general', 'text', 7)",
            "INSERT INTO automations(server, name, body, owner, created_at, updated_at) VALUES('club', 'Welcome', '{}', 'alice', 9, 9)",
            "INSERT INTO messages(channel_id, author, content, webhook_name, created_at) SELECT c.id, '@auto:' || a.id, 'Hi', 'Welcome', 10 FROM channels c JOIN automations a ON a.server = c.server WHERE c.server = 'club'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::AUTOMATION_POSTS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM messages WHERE author LIKE '@auto:%' AND webhook_name = 'Welcome' AND content = 'Hi' AND created_at = 10").await,
                1,
                "{round}: the post keeps its row"
            );
            for index in ["idx_automation_posts_server", "idx_automation_posts_answers"] {
                assert_eq!(index_count(&db, index).await, 1, "{round}: {index}");
            }
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM automation_posts").await,
                round,
                "{round}: the table is there and keeps what was written"
            );
            if round == 0 {
                let sql = "INSERT INTO automation_posts(message_id, server) SELECT id, 'club' FROM messages WHERE author LIKE '@auto:%'";
                sqlx::query(sql).execute(&db).await.expect(sql);
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM automation_posts WHERE cause = '[]' AND answers IS NULL").await,
                    1,
                    "the defaults of a new row"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn guard_timing_is_added_to_an_old_database_and_keeps_its_servers() {
    on_each_database("guards_timed_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE servers DROP COLUMN guards_timed_with",
            "INSERT INTO servers(name, display_name, creator, created_at, automations_version) VALUES('club', 'Club', 'alice', 7, 4)",
            "INSERT INTO automations(server, name, body, guard, owner, created_at, updated_at) VALUES('club', 'Words', '{}', 1, 'alice', 9, 9)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::GUARDS_TIMED_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND automations_version = 4 AND created_at = 7 AND creator = 'alice'").await,
                1,
                "{round}: the server keeps its row"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND guards_timed_with IS NULL").await,
                1 - round,
                "{round}: no server's guards were timed by these rules yet"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM automations WHERE server = 'club' AND guard = 1 AND status = 'ok'").await,
                1,
                "{round}: the guard keeps its row"
            );
            if round == 0 {
                let sql = "UPDATE servers SET guards_timed_with = '0.3.0' WHERE name = 'club'";
                sqlx::query(sql).execute(&db).await.expect(sql);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn tickets_are_added_to_an_old_database_and_keep_its_channels() {
    on_each_database("tickets_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE tickets",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'help', 'text', 7)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::TICKETS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM channels WHERE server = 'club' AND name = 'help'").await,
                1,
                "{round}: the channel keeps its row"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM tickets").await,
                round,
                "{round}: the table starts empty"
            );
            if round == 0 {
                let sql = "INSERT INTO tickets(server, channel_id, number, opener, opened_at) SELECT 'club', id, 1, 'bob', 9 FROM channels WHERE name = 'help'";
                sqlx::query(sql).execute(&db).await.expect(sql);
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM tickets WHERE status = 'open' AND claimed_by IS NULL").await,
                    1
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn move_grants_are_added_to_an_old_database_and_keep_its_sessions() {
    on_each_database("move_grants_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        crate::db::NewUser::plain("alice").add(&db).await;
        sqlx::query("INSERT INTO tokens(token, username, created_at, last_used_at, session_id, sign_in_method) VALUES($1, 'alice', 5, 5, 's1', 'password')")
            .bind(crate::db::secret_key("k1"))
            .execute(&db)
            .await
            .expect("token");
        for stmt in [
            "DROP INDEX idx_move_grants_user",
            "DROP INDEX idx_move_grants_expires",
            "DROP TABLE move_grants",
        ] {
            sqlx::query(stmt).execute(&db).await.expect(stmt);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::MOVE_GRANTS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM tokens WHERE token = $1 AND username = 'alice' AND session_id = 's1' AND sign_in_method = 'password'")
                    .bind(crate::db::secret_key("k1"))
                    .fetch_one(&db)
                    .await
                    .expect("read existing session"),
                1,
                "{round}: the session keeps its row and method"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM move_grants").await,
                round,
                "{round}: the table starts empty"
            );
            if round == 0 {
                let sql = "INSERT INTO move_grants(id, secret, username, issuer, redeem_key, pairing, created_at, expires_at) VALUES('g1', 'h1', 'alice', 's1', 'k', 'p', 9, 99)";
                sqlx::query(sql).execute(&db).await.expect(sql);
                assert_eq!(
                    count(
                        &db,
                        "SELECT COUNT(*) FROM move_grants WHERE used_at IS NULL AND used_by IS NULL AND revoked_at IS NULL"
                    )
                    .await,
                    1,
                    "a new grant is unused and not revoked"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn reminders_are_added_to_an_old_database_and_keep_its_accounts() {
    on_each_database("reminders_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        crate::db::NewUser::plain("alice").add(&db).await;
        sqlx::query("DROP TABLE reminders")
            .execute(&db)
            .await
            .expect("drop");
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::REMINDERS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM users WHERE username = 'alice'").await,
                1,
                "{round}: the account keeps its row"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM reminders").await,
                round,
                "{round}: the table starts empty"
            );
            if round == 0 {
                let sql =
                    "INSERT INTO reminders(username, due_at, created_at) VALUES('alice', 100, 9)";
                sqlx::query(sql).execute(&db).await.expect(sql);
                assert_eq!(
                    count(
                        &db,
                        "SELECT COUNT(*) FROM reminders WHERE note = '' AND delivered_at IS NULL"
                    )
                    .await,
                    1
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn role_memory_is_added_to_an_old_database_and_starts_off() {
    on_each_database("role_memory_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE role_memory",
            "ALTER TABLE servers DROP COLUMN role_memory_by",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::ROLE_MEMORY_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND creator = 'alice' AND role_memory_by IS NULL").await,
                i64::from(round == 0),
                "{round}: the server keeps its row, role memory off"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM role_memory").await,
                round,
                "{round}: the table starts empty"
            );
            if round == 0 {
                for sql in [
                    "UPDATE servers SET role_memory_by = 'alice' WHERE name = 'club'",
                    "INSERT INTO role_memory(server, username, roles, left_at) VALUES('club', 'bob', '[1]', 9)",
                ] {
                    sqlx::query(sql).execute(&db).await.expect(sql);
                }
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn notices_are_added_to_an_old_database_and_keep_its_accounts() {
    on_each_database("notices_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE notices",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::NOTICES_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND creator = 'alice'").await,
                1,
                "{round}: the server keeps its row"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM notices").await,
                round,
                "{round}: the table starts empty"
            );
            if round == 0 {
                let sql = "INSERT INTO notices(username, server, channel_id, kind, text, created_at) VALUES('bob', 'club', 1, 'automation', 'Hi', 9)";
                sqlx::query(sql).execute(&db).await.expect(sql);
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM notices WHERE seen = 0 AND jump IS NULL").await,
                    1
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn post_components_are_added_to_an_old_database_and_keep_its_posts() {
    on_each_database("post_components_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE automation_posts DROP COLUMN components",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'general', 'text', 7)",
            "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, '@auto:1', 'Hi', 8 FROM channels WHERE server = 'club'",
            "INSERT INTO automation_posts(message_id, server, cause, answers) SELECT id, 'club', '[1]', 'bob' FROM messages WHERE author = '@auto:1'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::POST_COMPONENTS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM automation_posts p JOIN messages m ON m.id = p.message_id WHERE p.server = 'club' AND p.cause = '[1]' AND p.answers = 'bob' AND m.content = 'Hi'").await,
                1,
                "{round}: the post keeps its row and its cause"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM automation_posts WHERE components IS NULL").await,
                1 - round,
                "{round}: an old post has no components"
            );
            if round == 0 {
                let sql = "UPDATE automation_posts SET components = '[]'";
                sqlx::query(sql).execute(&db).await.expect(sql);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn automation_marks_are_added_to_an_old_database_and_keep_its_undo_jobs() {
    on_each_database("automation_marks_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE automation_marks",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 7)",
            "INSERT INTO automations(server, name, body, owner, created_at, updated_at) VALUES('club', 'Lockdown', '{}', 'alice', 9, 9)",
            "INSERT INTO automation_jobs(server, automation_id, kind, payload, due_at, created_at) SELECT 'club', id, 'undo', '{}', 20, 10 FROM automations",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::AUTOMATION_MARKS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM automation_jobs WHERE kind = 'undo' AND server = 'club' AND due_at = 20").await,
                1,
                "{round}: the undo job keeps its row"
            );
            for index in [
                "idx_automation_marks_job",
                "idx_automation_marks_automation",
                "idx_automation_marks_server",
            ] {
                assert_eq!(index_count(&db, index).await, 1, "{round}: {index}");
            }
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM automation_marks").await,
                round,
                "{round}: the table is there and keeps what was written"
            );
            if round == 0 {
                let sql = "INSERT INTO automation_marks(key, job_id, automation_id, server, at) SELECT 'lock:1', j.id, j.automation_id, 'club', 30 FROM automation_jobs j";
                sqlx::query(sql).execute(&db).await.expect(sql);
            }
            close(&db).await;
        }
        let db = open_started(Some(&url)).await.expect("open");
        sqlx::query("DELETE FROM automations")
            .execute(&db)
            .await
            .expect("delete");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM automation_marks WHERE automation_id IS NULL AND key = 'lock:1'").await,
            1,
            "a marker outlives its automation"
        );
        close(&db).await;
    })
    .await;
}

#[tokio::test]
async fn p2p_out_hook_tables_are_added_to_an_old_database() {
    on_each_database("p2p_out_hooks_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE p2p_out_deliveries",
            "DROP TABLE p2p_out_hooks",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'alice', 'fixture', 'text', 'identicon', 1)",
            "INSERT INTO p2p_hooks(username, ik, room, hook, token_hash, created_at) VALUES('alice', 'ik1', 'room', 'hook', 'k:x', 3)",
            "UPDATE settings SET value = '104' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            for table in ["p2p_out_hooks", "p2p_out_deliveries"] {
                assert_eq!(
                    count(&db, &format!("SELECT COUNT(*) FROM {table}")).await,
                    round,
                    "{round}: {table} is there, and keeps what was written"
                );
            }
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM p2p_hooks WHERE username = 'alice' AND ik = 'ik1' AND created_at = 3").await,
                1,
                "{round}"
            );
            if round == 0 {
                sqlx::query("INSERT INTO p2p_out_hooks(username, ik, room, hook, url, events, created_at) VALUES('alice', 'ik1', 'room', 'out', 'https://example.com/in', 'message.created', 3)")
                    .execute(&db)
                    .await
                    .expect("hook");
                sqlx::query("INSERT INTO p2p_out_deliveries(hook_id, event, event_key, payload, next_at, created_at) SELECT id, 'message.created', 'ev1', '{}', 4, 4 FROM p2p_out_hooks")
                    .execute(&db)
                    .await
                    .expect("delivery");
            } else {
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM p2p_out_deliveries d JOIN p2p_out_hooks h ON h.id = d.hook_id WHERE h.username = 'alice' AND h.enabled = 1 AND h.failures = 0 AND h.secret = '' AND h.secret_sealed IS NULL AND d.status = 'pending' AND d.attempts = 0 AND d.claimed_at = 0 AND d.payload_sealed IS NULL AND d.next_at = 4").await,
                    1,
                    "{round}"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn e2ee_schema_upgrades_from_previous() {
    const TABLES: [&str; 26] = [
        "e2ee_accounts",
        "e2ee_identity_rotations",
        "e2ee_devices",
        "e2ee_challenges",
        "e2ee_keypackages",
        "e2ee_spaces",
        "e2ee_notices",
        "e2ee_groups",
        "e2ee_channels",
        "e2ee_leaves",
        "e2ee_pending",
        "e2ee_left",
        "e2ee_handshakes",
        "e2ee_welcomes",
        "e2ee_trees",
        "e2ee_bodies",
        "e2ee_annotations",
        "e2ee_edit_trail",
        "e2ee_history",
        "e2ee_app_chats",
        "e2ee_app_device_groups",
        "e2ee_app_device_channels",
        "e2ee_backups",
        "e2ee_backup_items",
        "e2ee_problems",
        "letter_keys",
    ];
    const INDEXES: [&str; 29] = [
        "idx_e2ee_devices_username",
        "idx_e2ee_devices_session",
        "idx_e2ee_challenges_expires",
        "idx_e2ee_keypackages_device",
        "idx_e2ee_notices_space",
        "idx_e2ee_groups_space",
        "idx_e2ee_groups_request",
        "idx_e2ee_channels_group",
        "idx_e2ee_leaves_device",
        "idx_e2ee_leaves_user",
        "idx_e2ee_pending_due",
        "idx_e2ee_handshakes_group",
        "idx_e2ee_handshakes_created",
        "idx_e2ee_welcomes_device",
        "idx_e2ee_bodies_group",
        "idx_e2ee_bodies_expires",
        "idx_e2ee_annotations_message",
        "idx_e2ee_edit_trail_message",
        "idx_e2ee_history_group",
        "idx_e2ee_history_created",
        "idx_e2ee_app_chats_grant",
        "idx_e2ee_app_device_groups_group",
        "idx_e2ee_app_device_channels_channel",
        "idx_e2ee_app_device_channels_group",
        "idx_e2ee_devices_app",
        "idx_e2ee_devices_live_app",
        "idx_e2ee_challenges_device",
        "idx_e2ee_notices_message",
        "idx_e2ee_welcomes_group",
    ];
    on_each_database("e2ee_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for table in TABLES.iter().rev() {
            let sql = format!("DROP TABLE {table}");
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .execute(&db)
                .await
                .expect("drop");
        }
        for sql in [
            "ALTER TABLE messages DROP COLUMN e2ee",
            "ALTER TABLE media DROP COLUMN e2ee",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'alice', 'fixture', 'text', 'identicon', 1), ('bob', 'bob', 'fixture', 'text', 'identicon', 1)",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 2)",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'general', 'text', 2)",
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
            "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'kept in the channel', 4 FROM channels WHERE server = 'club'",
            "INSERT INTO messages(dm_id, author, content, created_at) SELECT id, 'bob', 'kept in the DM', 5 FROM dms",
            "INSERT INTO media(id, filename, mime, size, uploaded_at) VALUES('m1', 'notes.txt', 'text/plain', 12, 6)",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&db)
                .await
                .expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((SCHEMA_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            for table in TABLES {
                let rows = format!("SELECT COUNT(*) FROM {table}");
                let expected = i64::from(round == 1 && matches!(table, "e2ee_accounts" | "e2ee_devices"));
                assert_eq!(count(&db, &rows).await, expected, "{round}: {table}");
            }
            for index in INDEXES {
                assert_eq!(index_count(&db, index).await, 1, "{round}: {index}");
            }
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM messages WHERE e2ee = 0 AND content IN ('kept in the channel', 'kept in the DM') AND created_at IN (4, 5)").await,
                2,
                "{round}: the old messages are plain and unchanged"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM media WHERE id = 'm1' AND e2ee = 0 AND filename = 'notes.txt' AND size = 12").await,
                1,
                "{round}: the old file is plain and unchanged"
            );
            if round == 0 {
                for sql in [
                    "INSERT INTO e2ee_accounts(username, identity_pub, account_sig, account_at, created_at) VALUES('alice', 'pub', 'sig', 7, 7)",
                    "INSERT INTO e2ee_devices(id, username, signature_pub, history_pub, state, created_at, last_seen_at) VALUES('d1', 'alice', 's1', 'h1', 'active', 7, 7)",
                ] {
                    sqlx::query(sqlx::AssertSqlSafe(sql))
                        .execute(&db)
                        .await
                        .expect(sql);
                }
            } else {
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM e2ee_devices WHERE id = 'd1' AND kind = 'device' AND shared = 0 AND revoked_reason IS NULL AND app_grant IS NULL AND app_id IS NULL AND cert_version = 1 AND cert_versions = 1").await,
                    1,
                    "the defaults of a device"
                );
                assert_eq!(
                    count(&db, "SELECT COUNT(*) FROM e2ee_accounts WHERE username = 'alice' AND identity_seq = 1 AND approved_only = 0").await,
                    1,
                    "the defaults of an account"
                );
            }
            for refused in [
                "INSERT INTO e2ee_devices(id, username, signature_pub, history_pub, state, created_at, last_seen_at) VALUES('d2', 'alice', 's2', 'h2', 'bogus', 7, 7)",
                "INSERT INTO e2ee_devices(id, username, kind, signature_pub, history_pub, state, created_at, last_seen_at) VALUES('d3', 'alice', 'robot', 's3', 'h3', 'active', 7, 7)",
                "INSERT INTO e2ee_spaces(id, generation, state, created_by, created_at, updated_at) VALUES('s1', 1, 'on', 'alice', 7, 7)",
                "INSERT INTO e2ee_problems(group_id, kind, count, last_at) VALUES('g1', 'other', 1, 7)",
            ] {
                assert!(
                    sqlx::query(sqlx::AssertSqlSafe(refused))
                        .execute(&db)
                        .await
                        .is_err(),
                    "{round}: {refused}"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn e2ee_application_devices_upgrade_and_keep_revoked_certificates() {
    on_each_database("e2ee_app_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE e2ee_app_device_channels",
            "DROP TABLE e2ee_app_device_groups",
            "DROP TABLE e2ee_app_chats",
            "DROP INDEX idx_e2ee_devices_live_app",
            "DROP INDEX idx_e2ee_devices_app",
            "ALTER TABLE e2ee_devices DROP COLUMN app_grant",
            "ALTER TABLE e2ee_devices DROP COLUMN cert_versions",
            "ALTER TABLE e2ee_devices DROP COLUMN cert_version",
            "ALTER TABLE e2ee_devices DROP COLUMN app_id",
            "INSERT INTO e2ee_devices(id, username, session, signature_pub, history_pub, state, created_at, last_seen_at) VALUES('normal', 'alice', 'normal-session', 'sig', 'pub', 'active', 1, 1)",
            "UPDATE settings SET value='154' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        let db = open_started(Some(&url)).await.expect("upgrade");
        assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM e2ee_devices WHERE id='normal' AND session='normal-session' AND app_grant IS NULL AND app_id IS NULL AND cert_version=1 AND cert_versions=1").await,
            1
        );
        for sql in [
            "INSERT INTO grants(uid, app_id, kind, scopes, created_at, updated_at) VALUES(11, 'pixel', 'application', 'encrypted.read', 1, 1)",
            "INSERT INTO e2ee_devices(id, username, signature_pub, history_pub, state, created_at, last_seen_at, app_grant, app_id, cert_version, cert_versions) SELECT 'app-device', 'alice', 'app-signature', 'app-history', 'active', 1, 1, id, app_id, 2, 2 FROM grants WHERE uid=11",
            "UPDATE grants SET e2ee_device_id='app-device' WHERE uid=11",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 2)",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'general', 'text', 2)",
            "INSERT INTO e2ee_spaces(id, server, generation, state, created_by, created_at, updated_at) VALUES('space', 'club', 1, 'on', 'alice', 3, 3)",
            "INSERT INTO e2ee_groups(id, space_id, audience, state, last_epoch_at, created_at) VALUES('group', 'space', 'everyone', 'live', 4, 4)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("INSERT INTO e2ee_app_chats(device_id, grant_id, seq, list, sig, at, updated_at) SELECT e2ee_device_id, id, 1, $1, 'signature', 5, 5 FROM grants WHERE uid=11")
            .bind(b"[]".as_slice())
            .execute(&db)
            .await
            .expect("chat list");
        for sql in [
            "INSERT INTO e2ee_app_device_groups(device_id, group_id, added_at) VALUES('app-device', 'group', 5)",
            "INSERT INTO e2ee_app_device_channels(device_id, group_id, channel_id) SELECT 'app-device', 'group', id FROM channels WHERE server='club'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        let db = open_started(Some(&url)).await.expect("reopen");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM e2ee_app_device_channels c JOIN e2ee_app_device_groups g ON g.device_id=c.device_id AND g.group_id=c.group_id WHERE g.state='listed' AND c.device_id='app-device' AND c.group_id='group'").await, 1);
        for sql in [
            "INSERT INTO e2ee_devices(id, username, signature_pub, history_pub, state, created_at, last_seen_at, app_grant, app_id, cert_version, cert_versions) SELECT 'other', 'alice', 'other-sig', 'other-pub', 'active', 1, 1, id, app_id, 2, 2 FROM grants WHERE uid=11",
            "UPDATE e2ee_devices SET session='session' WHERE id='app-device'",
            "UPDATE e2ee_devices SET app_grant=NULL WHERE id='app-device'",
            "DELETE FROM grants WHERE uid=11",
        ] {
            assert!(sqlx::query(sql).execute(&db).await.is_err(), "{sql}");
        }
        // Account deletion revokes devices before dropping grants.
        let mut tx = db.begin().await.expect("begin");
        crate::e2ee::sessions::purge(&mut tx, "alice", 7).await.expect("purge");
        sqlx::query("DELETE FROM grants WHERE uid=11").execute(&mut *tx).await.expect("delete grant");
        tx.commit().await.expect("commit");
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM e2ee_devices WHERE id='app-device' AND state='revoked' AND app_grant IS NULL AND app_id='pixel' AND cert_version=2 AND cert_versions=2").await,
            1
        );
        for table in ["e2ee_app_chats", "e2ee_app_device_groups", "e2ee_app_device_channels"] {
            assert_eq!(count(&db, &format!("SELECT COUNT(*) FROM {table}")).await, 0, "{table}");
        }
        close(&db).await;
    }).await;
}

#[tokio::test]
async fn reply_preference_is_added_to_an_old_database_and_keeps_its_accounts() {
    on_each_database("reply_preference_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE users DROP COLUMN reply_preference",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, bio, created_at) VALUES('alice', 'Alice', 'fixture', 'text', 'identicon', 'about alice', 5), ('bob', 'bob', 'fixture', 'text', 'identicon', NULL, 6)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((SCHEMA_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM users WHERE username = 'alice' AND display_name = 'Alice' AND bio = 'about alice' AND created_at = 5").await,
                1,
                "{round}: the old account stays as it was"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM users WHERE username = 'bob' AND reply_preference IS NULL").await,
                1,
                "{round}: an old account has no preference"
            );
            let alice = get_user(&db, "alice").await.expect("load").expect("alice");
            assert_eq!(
                alice.reply_preference,
                (round == 1).then_some(ReplyPreference::NoMention),
                "{round}: the column keeps what was written"
            );
            if round == 0 {
                sqlx::query("UPDATE users SET reply_preference = 'no_mention' WHERE username = 'alice'")
                    .execute(&db)
                    .await
                    .expect("choice");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn message_expiry_is_added_to_an_old_database_and_keeps_its_messages() {
    on_each_database("message_expiry_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP INDEX idx_messages_expires",
            "ALTER TABLE messages DROP COLUMN expires_at",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'alice', 'fixture', 'text', 'identicon', 1), ('bob', 'bob', 'fixture', 'text', 'identicon', 1)",
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')",
            "INSERT INTO messages(dm_id, author, content, created_at) SELECT id, 'bob', 'kept in the DM', 5 FROM dms",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((SCHEMA_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'kept in the DM' AND created_at = 5 AND expires_at IS NULL").await,
                1,
                "{round}: the old message stays and never expires"
            );
            assert_eq!(index_count(&db, "idx_messages_expires").await, 1, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM messages WHERE expires_at IS NOT NULL").await,
                round,
                "{round}: the column keeps what was written"
            );
            if round == 0 {
                sqlx::query("INSERT INTO messages(dm_id, author, content, created_at, expires_at) SELECT id, 'alice', 'gone soon', 6, 306 FROM dms")
                    .execute(&db)
                    .await
                    .expect("timed");
            }
            close(&db).await;
        }
    })
    .await;
}

/// The columns of every table of the schema, as a fresh database of either kind has them.
async fn schema_columns(db: &Db) -> Vec<(String, Vec<String>)> {
    let sql = match is_sqlite(db) {
        true => "SELECT name FROM pragma_table_info($1) ORDER BY name",
        false => {
            "SELECT CAST(column_name AS TEXT) FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1 ORDER BY column_name"
        }
    };
    let mut out = Vec::new();
    for (table, _) in transfer::tables() {
        let columns: Vec<String> = sqlx::query_scalar(sql)
            .bind(table)
            .fetch_all(db)
            .await
            .expect("columns");
        assert!(!columns.is_empty(), "{table} exists");
        out.push((table.to_string(), columns));
    }
    if is_sqlite(db) {
        // A table omitted by the transfer parser would otherwise be absent
        // from both sides of the comparison and silently lost during a move.
        // SQLite rebuilds its FTS and channel_index projections on startup.
        let catalog: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'
             AND name NOT LIKE 'messages_fts%'
             AND name NOT IN ('search_postings','search_merge','search_positions',
                              'search_streams','search_documents')
             ORDER BY name",
        )
        .fetch_all(db)
        .await
        .expect("application tables");
        let mut copied: Vec<_> = out.iter().map(|(table, _)| table.as_str()).collect();
        copied.sort_unstable();
        assert_eq!(catalog, copied, "all application tables must transfer");
    }
    out
}

#[tokio::test]
async fn both_databases_get_the_same_tables_and_columns() {
    let seen = std::sync::Mutex::new(Vec::new());
    on_each_database("same_schema", |url| {
        let seen = &seen;
        async move {
            let db = open(Some(&url)).await.expect("open");
            let columns = schema_columns(&db).await;
            seen.lock().expect("seen").push(columns);
            close(&db).await;
        }
    })
    .await;
    let seen = seen.into_inner().expect("seen");
    assert!(seen[0].len() > 100, "{}", seen[0].len());
    if let [sqlite, postgres] = seen.as_slice() {
        assert_eq!(sqlite, postgres);
    }
}

#[tokio::test]
async fn timer_upgrade_keeps_existing_rows_untimed_and_reopens_with_new_deadlines() {
    on_each_database("message_timer_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP INDEX IF EXISTS idx_media_disappear",
            "DROP VIEW IF EXISTS message_clock",
            "ALTER TABLE channels DROP COLUMN disappear_seconds",
            "ALTER TABLE roles DROP COLUMN disappear_seconds",
            "ALTER TABLE media DROP COLUMN disappear_at",
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)",
            "INSERT INTO channels(server, name, created_at) VALUES('club', 'talk', 1)",
            "INSERT INTO roles(server, name, color) VALUES('club', 'reader', '#123456')",
            "INSERT INTO media(id, filename, mime, size, uploaded_at) VALUES('legacy', 'a.txt', 'text/plain', 1, 1)",
            "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'alice', 'kept', 1 FROM channels WHERE server = 'club'",
            "UPDATE settings SET value = '120' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for (ch, role, file) in [(0, 0, 0), (300, 3600, 12345)] {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT disappear_seconds FROM channels WHERE server = 'club'").await, ch);
            assert_eq!(count(&db, "SELECT disappear_seconds FROM roles WHERE server = 'club'").await, role);
            assert_eq!(count(&db, "SELECT COALESCE(disappear_at, 0) FROM media WHERE id = 'legacy'").await, file);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM messages WHERE content = 'kept' AND expires_at IS NULL").await, 1);
            assert!(count(&db, "SELECT instant FROM message_clock").await > 0);
            if ch == 0 {
                for sql in [
                    "UPDATE channels SET disappear_seconds = 300 WHERE server = 'club'",
                    "UPDATE roles SET disappear_seconds = 3600 WHERE server = 'club'",
                    "UPDATE media SET disappear_at = 12345 WHERE id = 'legacy'",
                ] {
                    sqlx::query(sql).execute(&db).await.expect(sql);
                }
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn scim_external_keys_are_added_to_an_old_database() {
    on_each_database("scim_external_key_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP INDEX idx_scim_users_external_key",
            "ALTER TABLE scim_users DROP COLUMN external_key",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'alice', '!', 'text', 'identicon', 1), ('bob', 'bob', '!', 'text', 'identicon', 1)",
            "INSERT INTO scim_users(id, username, user_name_key, external_id, created_at, updated_at) VALUES('a', 'alice', 'ka', 'person-a', 2, 3), ('b', 'bob', 'kb', NULL, 4, 5)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((super::migrate::SCIM_EXTERNAL_KEY_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        let keyed = crate::sso::accounts::oidc_key("person-a");
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                sqlx::query_scalar::<_, Option<String>>("SELECT external_key FROM scim_users WHERE id = 'a' AND username = 'alice' AND user_name_key = 'ka' AND external_id = 'person-a' AND created_at = 2 AND updated_at = 3")
                    .fetch_one(&db)
                    .await
                    .expect("alice")
                    .as_deref(),
                Some(keyed.as_str()),
                "{round}: the external id gets its key"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM scim_users WHERE id = 'b' AND username = 'bob' AND external_id IS NULL AND external_key IS NULL").await,
                1,
                "{round}: an account without an external id keeps no key"
            );
            assert_eq!(index_count(&db, "idx_scim_users_external_key").await, 1, "{round}");
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn server_previews_follow_their_server_across_restarts_and_renames() {
    on_each_database("server_preview_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 7)",
            "DROP TABLE server_previews",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((SCHEMA_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND display_name = 'Club' AND created_at = 7").await, 1);
            if round == 0 {
                assert_eq!(count(&db, "SELECT COUNT(*) FROM server_previews").await, 0);
                sqlx::query("INSERT INTO server_previews(server, revision, layout) VALUES('club', 1, $1)")
                    .bind(r#"{"v":1,"blocks":[]}"#)
                    .execute(&db).await.expect("preview");
            } else {
                sqlx::query("UPDATE servers SET name = 'studio' WHERE name = 'club'")
                    .execute(&db).await.expect("rename");
                assert_eq!(count(&db, "SELECT COUNT(*) FROM server_previews WHERE server = 'studio' AND revision = 1").await, 1);
                sqlx::query("DELETE FROM servers WHERE name = 'studio'").execute(&db).await.expect("delete");
                assert_eq!(count(&db, "SELECT COUNT(*) FROM server_previews").await, 0);
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn account_numbers_are_given_to_an_old_database_and_never_reused() {
    on_each_database("account_uids_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let triggers: &[&str] = match is_sqlite(&db) {
            true => &[
                "DROP TRIGGER users_uid",
                "DROP TRIGGER users_keep_uid",
                "DROP TRIGGER app_link_account",
                "DROP TRIGGER app_link_purge",
            ],
            false => &[
                "DROP TRIGGER users_uid ON users",
                "DROP FUNCTION rchat_users_uid()",
                "DELETE FROM settings WHERE key = 'trigger_version'",
            ],
        };
        for sql in triggers.iter().copied().chain([
            "DROP TABLE user_policy",
            "DROP INDEX idx_users_uid",
            "ALTER TABLE users DROP COLUMN uid",
            "DROP TABLE account_uids",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('bob', 'Bob', 'fixture', 'text', 'identicon', 8), ('zoe', 'Zoe', 'fixture', 'text', 'identicon', 5), ('amy', 'Amy', 'fixture', 'text', 'identicon', 8)",
            "INSERT INTO tokens(token, username, created_at) VALUES('h:kept', 'zoe', 7)",
        ]) {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((ACCOUNT_UIDS_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let numbered: Vec<(String, i64)> =
                sqlx::query_as("SELECT username, uid FROM users WHERE username IN ('amy', 'bob', 'zoe') ORDER BY uid")
                    .fetch_all(&db)
                    .await
                    .expect("numbers");
            let given: [(String, i64); 3] = [("zoe".into(), 1), ("amy".into(), 2), ("bob".into(), 3)];
            assert_eq!(
                numbered,
                given[..3 - round],
                "{round}: oldest first, then by name"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM tokens WHERE token = 'h:kept' AND username = 'zoe' AND created_at = 7").await,
                1,
                "{round}: the old session stays"
            );
            assert_eq!(index_count(&db, "idx_users_uid").await, 1, "{round}");
            if round == 0 {
                sqlx::query("DELETE FROM users WHERE username = 'bob'")
                    .execute(&db)
                    .await
                    .expect("delete");
            }
            close(&db).await;
        }
        let db = open_started(Some(&url)).await.expect("open");
        sqlx::query("INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('bob', 'Another Bob', 'fixture', 'text', 'identicon', 9)")
            .execute(&db)
            .await
            .expect("a raw insert");
        assert_eq!(
            get_user(&db, "bob").await.expect("load").expect("bob").uid,
            4,
            "a name registered again gets a new number"
        );
        assert_eq!(count(&db, "SELECT COUNT(*) FROM account_uids").await, 4);
        assert!(
            sqlx::query("UPDATE users SET uid = 9 WHERE username = 'amy'")
                .execute(&db)
                .await
                .is_err(),
            "a number never changes"
        );
        assert!(
            sqlx::query("UPDATE users SET uid = 3 WHERE username = 'zoe'")
                .execute(&db)
                .await
                .is_err()
        );
        assert_eq!(get_user(&db, "amy").await.expect("load").expect("amy").uid, 2);
        close(&db).await;
    })
    .await;
}

#[tokio::test]
async fn sign_in_proofs_are_added_to_an_old_database_and_keep_its_sessions() {
    on_each_database("sign_in_proofs_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE auth_pending",
            "ALTER TABLE tokens DROP COLUMN amr",
            "ALTER TABLE tokens DROP COLUMN auth_time",
            "ALTER TABLE tokens DROP COLUMN sso_two_factor",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'fixture', 'text', 'identicon', 5)",
            "INSERT INTO tokens(token, username, created_at, sign_in_method) VALUES('h:kept', 'alice', 7, 'backup_phrase')",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((SCHEMA_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM tokens WHERE token = 'h:kept' AND username = 'alice' AND created_at = 7 AND sign_in_method = 'backup_phrase' AND amr = 'pwd' AND auth_time IS NULL AND sso_two_factor IS NULL").await,
                1,
                "{round}: an old session keeps its row, with the defaults"
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM auth_pending").await,
                round,
                "{round}"
            );
            for index in ["idx_auth_pending_expires", "idx_auth_pending_account", "idx_auth_pending_lookup"] {
                assert_eq!(index_count(&db, index).await, 1, "{round}: {index}");
            }
            if round == 0 {
                sqlx::query("INSERT INTO auth_pending(id, kind, uid, data_sealed, created_at, expires_at) VALUES('h:step', 'second_factor', 1, $1, 1, 2)")
                    .bind(vec![1u8, 2, 3])
                    .execute(&db)
                    .await
                    .expect("a step");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn sessions_record_what_their_sign_in_proved_and_when() {
    use crate::db::session_records::{SignIn, issue};
    let (state, path) = temp_state("session_amr").await;
    let t = 1_000_000;
    let mut conn = state.db.acquire().await.expect("conn");
    for (bearer, method) in [
        ("a".repeat(64), SignIn::Password),
        ("b".repeat(64), SignIn::BackupPhrase),
        (
            "c".repeat(64),
            SignIn::Sso {
                evidence: rchat_identity::signin::Sso {
                    mode: rchat_identity::signin::SsoMode::Rchat,
                    amr: vec![],
                },
                second: None,
                provider: "corp",
                sid: None,
            },
        ),
    ] {
        issue(&mut conn, &bearer, "alice", t, method)
            .await
            .expect("issue");
    }
    drop(conn);
    let got: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT sign_in_method, amr, auth_time FROM tokens WHERE username = 'alice' ORDER BY sign_in_method",
    )
    .fetch_all(&state.db)
    .await
    .expect("sessions");
    assert_eq!(
        got,
        [
            ("backup_phrase".into(), "swk".into(), t),
            ("password".into(), "pwd".into(), t),
            ("sso".into(), String::new(), t),
        ]
    );
    done(state, path).await;
}

#[tokio::test]
async fn authenticator_tables_are_added_to_an_old_database_and_keep_its_accounts() {
    on_each_database("authenticator_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE account_factors",
            "DROP TABLE recovery_codes",
            "DROP INDEX idx_users_totp",
            match is_sqlite(&db) {
                true => "DROP TRIGGER app_link_account",
                false => "DROP TRIGGER app_link_account ON users",
            },
            "ALTER TABLE users DROP COLUMN totp_at",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'fixture', 'text', 'identicon', 5)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((SCHEMA_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let alice = get_user(&db, "alice").await.expect("load").expect("alice");
            assert_eq!((alice.display_name.as_str(), alice.created_at), ("Alice", 5), "{round}");
            assert_eq!(alice.totp_at, (round == 1).then_some(9), "{round}: the column keeps what was written");
            for index in ["idx_users_totp", "idx_account_factors_uid", "idx_account_factors_totp"] {
                assert_eq!(index_count(&db, index).await, 1, "{round}: {index}");
            }
            assert_eq!(count(&db, "SELECT COUNT(*) FROM account_factors").await, round, "{round}");
            assert_eq!(count(&db, "SELECT COUNT(*) FROM recovery_codes").await, round, "{round}");
            if round == 0 {
                for sql in [
                    "UPDATE users SET totp_at = 9 WHERE username = 'alice'",
                    "INSERT INTO account_factors(uid, kind, created_at) SELECT uid, 'totp', 9 FROM users WHERE username = 'alice'",
                    "INSERT INTO recovery_codes(uid, key, created_at) SELECT uid, 'r1:x', 9 FROM users WHERE username = 'alice'",
                ] {
                    sqlx::query(sql).execute(&db).await.expect(sql);
                }
                assert!(
                    sqlx::query("INSERT INTO account_factors(uid, kind, created_at) SELECT uid, 'totp', 10 FROM users WHERE username = 'alice'")
                        .execute(&db)
                        .await
                        .is_err(),
                    "one authenticator per account"
                );
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn wrong_code_counts_are_added_to_an_old_database() {
    on_each_database("second_factor_failures_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE second_factor_failures",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, totp_at) VALUES('alice', 'Alice', 'fixture', 'text', 'identicon', 5, 6)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((SCHEMA_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let alice = get_user(&db, "alice").await.expect("load").expect("alice");
            assert_eq!(alice.totp_at, Some(6), "{round}: codes stay on");
            assert_eq!(index_count(&db, "idx_second_factor_failures_day").await, 1, "{round}");
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM second_factor_failures").await,
                round,
                "{round}"
            );
            if round == 0 {
                sqlx::query("INSERT INTO second_factor_failures(uid, grp, hour_start, hour, day, day_count) SELECT uid, '*', 1, 1, 0, 1 FROM users WHERE username = 'alice'")
                    .execute(&db)
                    .await
                    .expect("a count");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn remembered_devices_are_added_to_an_old_database() {
    on_each_database("trusted_devices_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE trusted_devices",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at, totp_at) VALUES('alice', 'Alice', 'fixture', 'text', 'identicon', 5, 6)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((SCHEMA_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            let alice = get_user(&db, "alice").await.expect("load").expect("alice");
            assert_eq!(alice.totp_at, Some(6), "{round}");
            for index in ["idx_trusted_devices_uid", "idx_trusted_devices_expires"] {
                assert_eq!(index_count(&db, index).await, 1, "{round}: {index}");
            }
            assert_eq!(count(&db, "SELECT COUNT(*) FROM trusted_devices").await, round, "{round}");
            if round == 0 {
                sqlx::query("INSERT INTO trusted_devices(id, uid, key, label, created_at, expires_at) SELECT 'd1', uid, 'h:k', 'Phone', 7, 8 FROM users WHERE username = 'alice'")
                    .execute(&db)
                    .await
                    .expect("a device");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn protection_grace_is_added_to_an_old_database() {
    on_each_database("protection_grace_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE protection_grace",
            "INSERT INTO users(username, display_name, password_hash, password_kind, avatar_kind, created_at) VALUES('alice', 'Alice', 'fixture', 'text', 'identicon', 5)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'schema_version'")
            .bind((SCHEMA_VERSION - 1).to_string())
            .execute(&db)
            .await
            .expect("version");
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION, "{round}");
            assert!(get_user(&db, "alice").await.expect("load").is_some(), "{round}");
            assert_eq!(index_count(&db, "idx_protection_grace_key").await, 1, "{round}");
            assert_eq!(count(&db, "SELECT COUNT(*) FROM protection_grace").await, round, "{round}");
            if round == 0 {
                sqlx::query("INSERT INTO protection_grace(uid, key, required_since) SELECT uid, 'totp', 9 FROM users WHERE username = 'alice'")
                    .execute(&db)
                    .await
                    .expect("a grace row");
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn upgrading_onboarding_preserves_channel_choices_and_scopes_each_proof_to_one_member() {
    on_each_database("onboarding_choices", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP INDEX idx_member_onboarding_pow_r",
            "ALTER TABLE member_onboarding DROP COLUMN pow_at",
            "ALTER TABLE member_onboarding DROP COLUMN pow_work",
            "ALTER TABLE member_onboarding DROP COLUMN pow_r",
            "ALTER TABLE member_channels DROP COLUMN shown",
            "INSERT INTO servers(name, display_name, created_at) VALUES('bookclub','Book club',1)",
            "INSERT INTO channels(server, name, created_at) VALUES('bookclub','books',1)",
            "INSERT INTO member_channels(server, username, channel_id) SELECT 'bookclub','frank',id FROM channels WHERE server='bookclub'",
            "INSERT INTO member_onboarding(server, username, created_at) VALUES('bookclub','frank',1), ('bookclub','jane',2)",
            "UPDATE settings SET value = '134' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(index_count(&db, "idx_member_onboarding_pow_r").await, 1);
            assert_eq!(count(&db, "SELECT shown FROM member_channels WHERE server='bookclub'").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM member_onboarding WHERE server='bookclub' AND pow_at IS NULL AND pow_work IS NULL AND pow_r IS NULL").await, 2-round);
            if round == 0 {
                sqlx::query("UPDATE member_onboarding SET pow_at=1, pow_work=256, pow_r='one' WHERE server='bookclub' AND username='frank'").execute(&db).await.expect("record");
                assert!(sqlx::query("UPDATE member_onboarding SET pow_r='one' WHERE server='bookclub' AND username='jane'").execute(&db).await.unwrap_err().as_database_error().unwrap().is_unique_violation());
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn grant_tokens_upgrade_and_delete_with_the_grant() {
    on_each_database("grant_tokens_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE e2ee_app_device_channels",
            "DROP TABLE e2ee_app_device_groups",
            "DROP TABLE e2ee_app_chats",
            "DROP INDEX idx_e2ee_devices_live_app",
            "DROP INDEX idx_e2ee_devices_app",
            "ALTER TABLE e2ee_devices DROP COLUMN app_grant",
            "DROP TABLE application_webhooks",
            "DROP TABLE application_joins",
            "DROP TABLE grant_tokens",
            "DROP TABLE proxy_sessions",
            "DROP TABLE logout_watches",
            "DROP TABLE grant_sessions",
            "DROP TABLE grant_reads",
            "DROP TABLE grant_activity_days",
            "DROP TABLE grant_activity",
            "DROP TABLE logout_grants",
            "DROP TABLE grants",
            "UPDATE settings SET value = '133' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            for index in ["idx_grants_app", "idx_grants_uid", "idx_grants_app_id", "idx_grant_tokens_grant", "idx_grant_tokens_family", "idx_grant_tokens_sid", "idx_grant_tokens_expires"] {
                assert_eq!(index_count(&db, index).await, 1, "{round} {index}");
            }
            assert_eq!(count(&db, "SELECT COUNT(*) FROM grant_tokens").await, round);
            if round == 0 {
                sqlx::query("INSERT INTO grants(uid, kind, scopes, created_at, updated_at) VALUES(11, 'personal', 'friends', 1, 1)")
                    .execute(&db).await.expect("grant");
                sqlx::query("INSERT INTO grant_tokens(key, grant_id, kind, scopes, created_at) SELECT 'h:k', id, 'personal', scopes, 1 FROM grants WHERE uid=11")
                    .execute(&db).await.expect("token");
            } else {
                sqlx::query("DELETE FROM grants WHERE uid=11").execute(&db).await.expect("delete grant");
                assert_eq!(count(&db, "SELECT COUNT(*) FROM grant_tokens").await, 0);
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn application_registry_upgrades_from_135_twice() {
    on_each_database("application_registry_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE application_seat_votes",
            "DROP TABLE application_votes",
            "DROP TABLE application_proposals",
            "DROP TABLE application_removals",
            "DROP TABLE application_members",
            "DROP TABLE application_secrets",
            "DROP TABLE application_icons",
            "DROP TABLE application_audit",
            "DROP TABLE application_name_keys",
            "DROP TABLE application_endorsements",
            "DROP TABLE application_seats",
            "DROP TABLE proxy_sessions",
            "DROP TABLE logout_watches",
            "DROP TABLE logout_grants",
            "DROP TABLE logout_deliveries",
            "DROP TABLE logout_destinations",
            "DROP TABLE proxy_hosts",
            "DROP TABLE proxy_rule_accounts",
            "DROP TABLE applications",
            "UPDATE settings SET value = '135' WHERE key = 'schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            for index in [
                "idx_applications_orphaned", "idx_applications_creator",
                "idx_application_members_uid", "idx_application_members_one_seat",
                "idx_application_secrets_app", "idx_application_keys_held",
                "idx_application_removals_app", "idx_application_proposals_open",
                "idx_application_audit_app", "idx_application_audit_at",
            ] {
                assert_eq!(index_count(&db, index).await, 1, "{round} {index}");
            }
            assert_eq!(count(&db, "SELECT COUNT(*) FROM applications").await, round);
            if round == 0 {
                sqlx::query("INSERT INTO applications(id,kind,name,subject_group,subject_key_v,created_at,updated_at) VALUES('app','oauth','Tool','app',1,1,1)")
                    .execute(&db).await.expect("application");
                sqlx::query("INSERT INTO application_members(app_id,uid,role,state,added_at) VALUES('app',1,'owner','active',1)")
                    .execute(&db).await.expect("owner");
            } else {
                assert_eq!(count(&db, "SELECT COUNT(*) FROM application_members WHERE uid=1 AND role='owner'").await, 1);
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn oauth_keys_upgrade_from_136_twice() {
    on_each_database("oauth_keys_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE oauth_keys",
            "DROP TABLE pairwise_keys",
            "UPDATE settings SET value='136' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM oauth_keys").await, 0);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM pairwise_keys").await, 0);
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn grant_sessions_upgrade_from_137_twice() {
    on_each_database("grant_sessions_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE proxy_sessions",
            "DROP TABLE logout_watches",
            "DROP TABLE grant_sessions",
            "ALTER TABLE users DROP COLUMN profile_updated_at",
            "UPDATE settings SET value='137' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM grant_sessions").await, 0);
            sqlx::query("SELECT profile_updated_at FROM users LIMIT 1")
                .execute(&db)
                .await
                .unwrap();
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn logout_upgrade_from_149_twice() {
    on_each_database("logout_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE logout_watches",
            "DROP TABLE logout_grants",
            "DROP TABLE logout_deliveries",
            "DROP TABLE logout_destinations",
            "INSERT INTO applications(id,kind,name,subject_group,subject_key_v,created_at,updated_at) VALUES('app_kept','oauth','Books','app_kept',1,7,7)",
            "UPDATE settings SET value='149' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM applications WHERE id='app_kept' AND name='Books'").await,
                1
            );
            for sql in [
                "SELECT COUNT(*) FROM logout_watches",
                "SELECT COUNT(*) FROM logout_grants",
                "SELECT COUNT(*) FROM logout_deliveries",
                "SELECT COUNT(*) FROM logout_destinations",
            ] {
                assert_eq!(count(&db, sql).await, 0);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn proxy_upgrade_from_150_twice() {
    on_each_database("proxy_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE proxy_sessions",
            "DROP TABLE proxy_rule_accounts",
            "DROP TABLE proxy_hosts",
            "INSERT INTO applications(id,kind,name,subject_group,subject_key_v,created_at,updated_at) VALUES('app_kept','oauth','Books','app_kept',1,7,7)",
            "UPDATE settings SET value='150' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM applications WHERE id='app_kept' AND name='Books'").await,
                1
            );
            for sql in [
                "SELECT COUNT(*) FROM proxy_sessions",
                "SELECT COUNT(*) FROM proxy_rule_accounts",
                "SELECT COUNT(*) FROM proxy_hosts",
            ] {
                assert_eq!(count(&db, sql).await, 0);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn grant_activity_upgrade_from_138_twice() {
    on_each_database("grant_activity_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE grant_activity_days",
            "DROP TABLE grant_reads",
            "DROP TABLE grant_activity",
            "UPDATE settings SET value='138' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            for sql in [
                "SELECT COUNT(*) FROM grant_activity",
                "SELECT COUNT(*) FROM grant_reads",
                "SELECT COUNT(*) FROM grant_activity_days",
            ] {
                assert_eq!(count(&db, sql).await, 0);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn device_codes_upgrade_from_139_twice() {
    on_each_database("device_codes_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE device_code_misses",
            "ALTER TABLE auth_pending DROP COLUMN device_group",
            "UPDATE settings SET value='139' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM device_code_misses").await,
                0
            );
            assert_eq!(
                count(&db, "SELECT COUNT(device_group) FROM auth_pending").await,
                0
            );
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn automation_cards_upgrade_from_140_twice() {
    on_each_database("automation_cards_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE automation_cards",
            "UPDATE settings SET value='140' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(&db, "SELECT COUNT(id) FROM automation_cards").await,
                0
            );
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn application_reviews_upgrade_from_142_twice() {
    on_each_database("application_reviews_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE application_admin_requests",
            "DROP TABLE client_jtis",
            "DROP TABLE cimd_documents",
            "UPDATE settings SET value='142' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            for sql in [
                "SELECT COUNT(*) FROM application_admin_requests",
                "SELECT COUNT(*) FROM client_jtis",
                "SELECT COUNT(*) FROM cimd_documents",
            ] {
                assert_eq!(count(&db, sql).await, 0);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn application_access_upgrades_from_141_twice() {
    on_each_database("application_access_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE application_webhooks",
            "DROP TABLE application_joins",
            "UPDATE settings SET value='141' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM application_joins").await,
                0
            );
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM application_webhooks").await,
                0
            );
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn application_reports_upgrade_from_145_twice() {
    on_each_database("application_reports_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE reports DROP COLUMN application_id",
            "INSERT INTO reports(kind,target_kind,target_key,form,form_label,reason,snapshot,created_at,updated_at)
             VALUES('instance','server','s:lobby','server','Report a server','spam','{}',1,1)",
            "UPDATE settings SET value='145' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(&db, "SELECT COUNT(*) FROM reports WHERE target_key='s:lobby' AND application_id IS NULL AND target_kind='server'").await, 1
            );
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn application_seats_upgrade_from_146_twice() {
    on_each_database("application_seats_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE application_seats",
            "DROP TABLE application_endorsements",
            "DROP TABLE application_seat_votes",
            "UPDATE settings SET value='146' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            for sql in [
                "SELECT COUNT(*) FROM application_seats",
                "SELECT COUNT(*) FROM application_endorsements",
                "SELECT COUNT(*) FROM application_seat_votes",
            ] {
                assert_eq!(count(&db, sql).await, 0);
            }
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn leaderboard_visibility_upgrade_from_147_twice() {
    on_each_database("leaderboard_visibility_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "ALTER TABLE members DROP COLUMN leaderboard_hidden",
            "DROP INDEX idx_automation_counters_board",
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 1)",
            "INSERT INTO members(server, username, joined_at) VALUES('club', 'jan', 1)",
            "UPDATE settings SET value='147' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for hidden in 0..=1 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(
                    &db,
                    "SELECT leaderboard_hidden FROM members WHERE server='club' AND username='jan'"
                )
                .await,
                hidden
            );
            sqlx::query(
                "UPDATE members SET leaderboard_hidden=1 WHERE server='club' AND username='jan'",
            )
            .execute(&db)
            .await
            .expect("hide");
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn moderator_notes_upgrade_from_152_twice() {
    on_each_database("member_notes_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE member_notes",
            "UPDATE settings SET value='152' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for round in 0..=1 {
            let db=open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db,STORED_SCHEMA).await,SCHEMA_VERSION);
            assert_eq!(count(&db,"SELECT COUNT(*) FROM member_notes WHERE sealed IS NULL AND left_at IS NULL").await,round);
            assert_eq!(index_count(&db,"idx_member_notes_member").await,1);
            assert_eq!(index_count(&db,"idx_member_notes_left").await,1);
            if round==0 {
                sqlx::query("INSERT INTO member_notes(server,username,note,created_at) VALUES('rchat','frank','memo',1)").execute(&db).await.expect("keep note");
            }
            close(&db).await;
        }
    }).await;
}

#[tokio::test]
async fn giveaway_tables_upgrade_from_153_twice() {
    on_each_database("giveaway_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        for sql in [
            "DROP TABLE component_entries",
            "DROP TABLE giveaways",
            "UPDATE settings SET value='153' WHERE key='schema_version'",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        close(&db).await;
        for _ in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(
                count(
                    &db,
                    "SELECT COUNT(*) FROM component_entries WHERE won_in IS NULL"
                )
                .await,
                0
            );
            assert_eq!(index_count(&db, "idx_component_entries_username").await, 1);
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn access_and_remote_profiles_upgrade_from_157_twice() {
    on_each_database("access_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        // Restore the old columns used by accounts, provisioning and Letters.
        for sql in [
            "DROP TABLE user_policy",
            "DROP INDEX idx_users_profile",
            "DROP INDEX idx_users_registered_with",
            "ALTER TABLE users DROP COLUMN site_admin_at",
            "ALTER TABLE users DROP COLUMN site_admin_by",
            "ALTER TABLE users DROP COLUMN site_admin_source",
            "ALTER TABLE users DROP COLUMN site_admin_locked",
            "ALTER TABLE users DROP COLUMN profile_id",
            "ALTER TABLE users DROP COLUMN profile_source",
            "ALTER TABLE users DROP COLUMN policy_rev",
            "ALTER TABLE users DROP COLUMN policy_locked",
            "ALTER TABLE users DROP COLUMN registered_with",
            "DROP INDEX idx_scim_users_profile",
            "ALTER TABLE scim_users DROP COLUMN profile_id",
            "ALTER TABLE settings DROP COLUMN source",
            "ALTER TABLE privacy DROP COLUMN profile_remote",
            "DROP TABLE fed_known_hosts",
            "DELETE FROM profiles",
            "UPDATE settings SET value='157' WHERE key='schema_version'",
            "UPDATE settings SET value='closed' WHERE key='registration'",
            "INSERT INTO users(username,display_name,password_hash,password_kind,avatar_kind,is_site_admin,created_at)
             VALUES('alice','Alice','fixture','text','identicon',1,11),('bob','Bob','fixture','text','identicon',0,12)",
            "INSERT INTO scim_users(id,username,user_name_key,created_at,updated_at) VALUES('directory','bob','key',12,13)",
            "INSERT INTO privacy(username,dms,letters_remote) VALUES('bob','friends','off')",
            "INSERT INTO letter_known(username,address,since) VALUES
             ('bob','a@Peer.example:7777',14),('bob','b@peer.example:7777',16),
             ('bob','previous@old.example',11),('bob','local',23),('gone','other@unused.example',99)",
        ] {
            sqlx::query(sql).execute(&db).await.expect(sql);
        }
        let uid = count(&db, "SELECT uid FROM users WHERE username='bob'").await;
        sqlx::query(
            "INSERT INTO letter_objects(id,cid,author,core,seal,size,ts,received_at) VALUES
             ('a','one','a@accepted.example',$1,$1,1,18,18),('b','two','b@pending.example',$1,$1,1,19,19)",
        )
        .bind(vec![1_u8])
        .execute(&db)
        .await
        .expect("old Letters");
        sqlx::query(
            "INSERT INTO letter_box(username,cid,id,reasons,from_addr,at,request) VALUES
             ('bob','one','a','to','a@accepted.example',18,0),('bob','two','b','to','b@pending.example',19,1)",
        )
        .execute(&db)
        .await
        .expect("old mailbox");
        close(&db).await;

        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            assert_eq!(count(&db, STORED_SCHEMA).await, SCHEMA_VERSION);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM profiles WHERE is_default=1").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM settings WHERE key='registration' AND value='closed' AND source IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM users WHERE username='alice' AND is_site_admin=1 AND site_admin_at=11 AND site_admin_source='first'").await, 1);
            assert_eq!(count(&db, "SELECT uid FROM users WHERE username='bob' AND profile_id IS NULL AND registered_with IS NULL AND site_admin_at IS NULL").await, uid);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM scim_users WHERE id='directory' AND username='bob' AND profile_id IS NULL").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM letter_box WHERE username='bob'").await, 2);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM fed_known_hosts WHERE username='bob' AND host='peer.example:7777' AND since=14 AND last_local=16").await, 1);
            assert_eq!(count(&db, "SELECT COUNT(*) FROM fed_known_hosts").await, 2 - round);
            assert_eq!(count(&db, "SELECT policy_rev FROM users WHERE username='bob'").await, round);
            if round == 0 {
                assert_eq!(count(&db, "SELECT COUNT(*) FROM fed_known_hosts WHERE username='bob' AND host='accepted.example'").await, 1);
                assert_eq!(count(&db, "SELECT COUNT(*) FROM privacy WHERE username='bob' AND profile_remote='known'").await, 1);
                // A restart must not restore a forgotten host or overwrite later privacy choices.
                for sql in [
                    "DELETE FROM fed_known_hosts WHERE host='accepted.example'",
                    "UPDATE privacy SET profile_remote='nobody' WHERE username='bob'",
                    "INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,'letters','false',30 FROM users WHERE username='bob'",
                ] {
                    sqlx::query(sql).execute(&db).await.expect(sql);
                }
            }
            assert_eq!(count(&db, "SELECT COUNT(*) FROM privacy WHERE username='bob' AND dms='friends' AND letters_remote='off' AND profile_remote='nobody'").await, 1);
            close(&db).await;
        }
    })
    .await;
}

#[tokio::test]
async fn manage_apps_inherits_only_admin_and_role_channel_management_once() {
    on_each_database("manage_apps_upgrade", |url| async move {
        let db = open_started(Some(&url)).await.expect("open");
        let channels = Perm::ManageChannels as i64;
        let server = Perm::ManageServer as i64;
        let sets = [
            ("everything", 1i64, 0, 0),
            ("explicit", 1, ALL_PERMS & !APP_RIGHTS, APP_RIGHTS),
            ("channels", 1, channels, APP_RIGHTS),
            ("custom", 1, channels | server, APP_RIGHTS),
            ("unrelated", 1, server, 0),
            ("plain", 0, channels, 0),
        ];
        for (name, admin, bits, _) in sets {
            sqlx::query("INSERT INTO members(server,username,is_admin,perms,joined_at) VALUES('rchat',$1,$2,$3,1)")
                .bind(name).bind(admin).bind(bits).execute(&db).await.unwrap();
            sqlx::query("INSERT INTO roles(server,name,color,perms) VALUES('rchat',$1,'#ffffff',$2)")
                .bind(name).bind(bits).execute(&db).await.unwrap();
        }
        sqlx::query("UPDATE settings SET value=$1 WHERE key='schema_version'")
            .bind((MANAGE_APPS_VERSION - 1).to_string()).execute(&db).await.unwrap();
        close(&db).await;
        for round in 0..2 {
            let db = open_started(Some(&url)).await.expect("upgrade");
            for (name, _, bits, grant) in sets {
                let stored: (i64, i64) = sqlx::query_as(
                    "SELECT m.perms, r.perms FROM members m JOIN roles r ON m.server=r.server AND m.username=r.name WHERE m.server='rchat' AND m.username=$1",
                ).bind(name).fetch_one(&db).await.unwrap();
                let role = if bits & channels != 0 { APP_RIGHTS } else { 0 };
                let expected = if round == 0 { (bits | grant, bits | role) } else { (bits, bits) };
                assert_eq!(stored, expected, "{name}, round {round}");
                for sql in [
                    "UPDATE members SET perms=$1 WHERE server='rchat' AND username=$2",
                    "UPDATE roles SET perms=$1 WHERE server='rchat' AND name=$2",
                ] {
                    sqlx::query(sql).bind(bits).bind(name).execute(&db).await.unwrap();
                }
            }
            close(&db).await;
        }
    }).await;
}
