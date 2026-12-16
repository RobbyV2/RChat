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
- The secrets you set outside the database (`PASSWORD_PEPPER`, `RELAY_SECRET`, `P2P_SECRET`, `INSTANCE_SIGNING_KEY`, `SCIM_TOKEN`, OIDC client secrets) and your `.env.local`.

Back up SQLite with `server db backup FILE --recipient age1...`, which writes an age-encrypted snapshot while the server runs, or on a schedule with `BACKUP_RECIPIENTS` and `SQLITE_BACKUP_HOURS` (see [Scaling](/docs/run/scaling/)). Back up Postgres with `pg_dump`. Check a backup with `server db verify FILE --identity KEYFILE` and restore it with `server db restore FILE --identity KEYFILE --to FOLDER`. A backup holds the root keys only when made with `--with-keys`; otherwise keep `ENCRYPTION_KEYS` with your other secrets. Changing `PASSWORD_PEPPER` after the first start invalidates every temporary server password and ticket; back up `PASSWORD_PEPPER` with the database.

P2P chats and files are not on the instance: each person's devices hold them (see [What is stored where](/docs/p2p/storage/)).

## Upgrades

A new release upgrades the schema on startup, adding tables, columns and indexes without dropping or renaming existing ones. Indexes on large tables (`messages`, `reactions`, `members` and others) build in the background after startup, and Site administration → Config shows their progress.

A database upgraded by a newer release refuses older builds: the server stops at start with `the database has schema version N, but this build only knows version M`. Run the matching or a newer release. With several copies, upgrade all of them together.

Releases are on GitHub: stable releases, and weekly pre-releases every Monday (`weekly-YYYY-MM-DD`). The Docker tags follow them: `latest` and `weekly`.
