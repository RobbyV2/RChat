//! Account numbers: one per account, assigned by the database on every insert and never reused
//! or changed. `account_uids` keeps every number ever given out, so a deleted account's number
//! never goes to a later account of the same name.

use sqlx::AnyConnection;

/// Gives an account inserted without a number the next one.
pub(super) const SQLITE_ASSIGN: &str = "CREATE TRIGGER IF NOT EXISTS users_uid AFTER INSERT ON users WHEN NEW.uid IS NULL BEGIN INSERT INTO account_uids(created_at) VALUES(NEW.created_at); UPDATE users SET uid = last_insert_rowid() WHERE rowid = NEW.rowid; END";

/// Refuses any change of a number once given.
pub(super) const SQLITE_KEEP: &str = "CREATE TRIGGER IF NOT EXISTS users_keep_uid BEFORE UPDATE OF uid ON users WHEN OLD.uid IS NOT NULL AND NEW.uid IS NOT OLD.uid BEGIN SELECT RAISE(ABORT, 'Account numbers never change'); END";

pub(super) const POSTGRES_FUNCTION: &str = "CREATE OR REPLACE FUNCTION rchat_users_uid() RETURNS trigger LANGUAGE plpgsql AS $f$ BEGIN IF TG_OP = 'INSERT' THEN IF NEW.uid IS NULL THEN INSERT INTO account_uids(created_at) VALUES(NEW.created_at) RETURNING uid INTO NEW.uid; END IF; ELSIF OLD.uid IS NOT NULL AND NEW.uid IS DISTINCT FROM OLD.uid THEN RAISE EXCEPTION 'Account numbers never change'; END IF; RETURN NEW; END $f$";

pub(super) const POSTGRES_DROP: &str = "DROP TRIGGER IF EXISTS users_uid ON users";

pub(super) const POSTGRES_TRIGGER: &str = "CREATE TRIGGER users_uid BEFORE INSERT OR UPDATE OF uid ON users FOR EACH ROW EXECUTE FUNCTION rchat_users_uid()";

/// Numbers every account that has none, oldest first (`created_at`, then `username`), 500 at a
/// time.
pub(super) async fn assign(conn: &mut AnyConnection) -> sqlx::Result<u64> {
    let mut assigned = 0;
    loop {
        let batch: Vec<(i64, String)> = sqlx::query_as(
            "SELECT created_at, username FROM users WHERE uid IS NULL ORDER BY created_at, username LIMIT 500",
        )
        .fetch_all(&mut *conn)
        .await?;
        if batch.is_empty() {
            return Ok(assigned);
        }
        for (created_at, username) in batch {
            let uid: i64 =
                sqlx::query_scalar("INSERT INTO account_uids(created_at) VALUES($1) RETURNING uid")
                    .bind(created_at)
                    .fetch_one(&mut *conn)
                    .await?;
            sqlx::query("UPDATE users SET uid = $1 WHERE username = $2 AND uid IS NULL")
                .bind(uid)
                .bind(&username)
                .execute(&mut *conn)
                .await?;
            assigned += 1;
        }
    }
}
