---
title: Backups and upgrades
description: What to back up, and how a new release changes the database.
sidebar:
  order: 11
---

## What to back up

An instance keeps state in three places:

- The database (`DATABASE_URL`): accounts, servers, messages, settings, the instance id and keys, and uploads unless they go to S3.
- The S3 bucket, when uploads go there.
- The secrets you set outside the database (`PASSWORD_PEPPER`, `ACCOUNT_SECRETS_KEY`, `RELAY_SECRET`, `P2P_SECRET`, `INSTANCE_SIGNING_KEY`, `SCIM_TOKEN`, OIDC client secrets) and your `.env.local`.

Back up SQLite with `server db backup FILE --recipient age1...`, which writes an age-encrypted snapshot while the server runs, or on a schedule with `BACKUP_RECIPIENTS` and `SQLITE_BACKUP_HOURS` (see [Scaling](/docs/run/scaling/)). Back up Postgres with `pg_dump`. Check a backup with `server db verify FILE --identity KEYFILE` and restore it with `server db restore FILE --identity KEYFILE --to FOLDER`. A backup holds the root keys only when made with `--with-keys`; otherwise keep `ENCRYPTION_KEYS` with your other secrets. Changing `PASSWORD_PEPPER` after the first start invalidates every temporary server password and ticket; back up `PASSWORD_PEPPER` with the database.

P2P chats and files are not on the instance: each person's devices hold them (see [What is stored where](/docs/p2p/storage/)).

## Upgrades

When upgrading to a version with [workspace apps](/docs/run/workspace-apps/), review who can install apps. Roles and administrators holding **Manage channels** gain **Manage apps** once. You can revoke it independently after the upgrade.

Check [proof of work compatibility](/docs/run/proof-of-work/#upgrading-an-instance) before the first start. Older installed apps and scripts need an update or a change to the instance settings.

A new release upgrades the schema on startup, adding tables, columns and indexes without dropping or renaming existing ones. Indexes on large tables (`messages`, `reactions`, `members` and others) build in the background after startup, and Site administration → Config shows their progress.

Back up the database and keys before upgrading. An older build refuses to start on a newer schema with `the database has schema version N, but this build only knows version M`. To roll back, restore the matching backup before starting the older build.

Before deploying, run the new binary with the same database configuration as the running server.

```sh
server db status
server db migrate --check
```

Both commands inspect the database without applying changes. A missing SQLite file stays absent. The status report includes the database size, stored and built schema versions, and pending or invalid online indexes. The migration check exits with status `0` when the schema is current, `3` when changes are pending, and `1` if the check fails. Run `server db migrate` to apply pending changes after following the shutdown or rolling upgrade steps below.

With **SQLite**, stop the server before running `server db migrate` or starting its replacement. A running copy can still have statements prepared for the previous column layout.

With **Redis or Valkey**, upgrade every role, including the `embeds` workers. Copies can exchange realtime events, queued link previews and workspace app signals as Protobuf. Each copy reads older JSON entries and waits until it has caught up and every live copy reports support before writing Protobuf. Hub snapshots and payloads outside the Protobuf limits keep their JSON format.

Before rolling back, let the newer `embeds` workers finish queued previews and stop all copies. An older worker can discard a Protobuf job it cannot read.

If the API and media server run on **separate workers**, drain active calls and upgrade the API and SFU workers together. Their internal signaling uses Protobuf. Client WebSocket negotiation does not change the format between workers. Check that a new call can join and play audio before reopening traffic.

With **PostgreSQL**, the simplest upgrade is to drain and stop all copies, run `server db migrate` with the new binary, then start the new copies. For a rolling upgrade between compatible releases, prepare the running copies before the migration.

1. Add `statement-cache-capacity=0` to the old copies' `DATABASE_URL` and any read replica URLs. Use `?statement-cache-capacity=0` for the first query parameter or `&statement-cache-capacity=0` after existing parameters. Restart the old copies one at a time so every pool uses the setting. Otherwise, a query that returns new columns can fail with `cached plan must not change result type`.
2. Run `server db migrate` once with the new binary against the primary. Wait for the command to succeed and for replicas to catch up.
3. Start the new copies with their usual connection settings. Check `/api/ready` before sending traffic to them. Drain and stop the old copies, which cannot restart on the upgraded database.

## Enabling two-factor after an upgrade

Stop every copy that accepts a password alone before allowing authenticator setup. With Redis or Valkey, the new server checks the other copies for at least two minutes when setup is first requested. Retry after the old copies have stopped.

On PostgreSQL without a shared realtime service, confirm **Site administration → Encryption → Every copy runs this build** after replacing every copy. Keep the account keys with your backups. Restoring only the database can leave enrolled accounts unable to sign in.

## Changing the account key

If you use `ACCOUNT_SECRETS_KEY` without a key service or general encryption keys, generate a key with a new id using `server keys new --id k2`. Put it first in the comma-separated list on every copy, leaving the old key in place.

Once every copy has both keys, run `server keys rewrap` or wait for the copies to do it automatically with Redis or Valkey. Check `server keys status` for the new id (`acct:k2`) on the active secrets key. Remove the old key from the running copies only when no remaining data key needs it. Keep it with backups made before the change.

## Release channels

Releases are on GitHub: stable releases, and weekly pre-releases every Monday (`weekly-YYYY-MM-DD`). The Docker tags follow them: `latest` and `weekly`.
