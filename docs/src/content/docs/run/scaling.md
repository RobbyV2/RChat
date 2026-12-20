---
title: Scaling
description: Server roles, Redis, Postgres pools and read replicas for instances with more load.
sidebar:
  order: 10
---

One process with all roles fits most instances. For more load, run multiple copies of the image or binary against one Postgres database and one Redis server, splitting work by role. Both examples, [Docker Compose](/docs/run/compose/) and [Kubernetes](/docs/run/kubernetes/), are set up this way.

## Roles

`RCHAT_ROLES` (or `--roles`) is `all` or a comma list. When unset, `APP_MODE=full` runs every role and `APP_MODE=api-only` runs every role except `web`.

| Role         | Serves                                                                                                                                          |
| ------------ | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| `api`        | The REST API, SCIM, `/.well-known` and `/docs`.                                                                                                 |
| `gateway`    | Realtime connections at `/api/v1/ws`.                                                                                                           |
| `media`      | Uploads and downloads at `/api/v1/media`.                                                                                                       |
| `search`     | Message and server search.                                                                                                                      |
| `embeds`     | Link preview fetches.                                                                                                                           |
| `jobs`       | Background work: sweeps of expired files and sessions, resumed deletions, voice timeouts, outgoing webhooks.                                    |
| `web`        | The web app (through the Next.js server) and `/docs`.                                                                                           |
| `relay`      | The STUN and TURN relay, when `RELAY_ENABLED` is on.                                                                                            |
| `sfu`        | The media server for calls, when `SFU_ENABLED` is on.                                                                                           |
| `compliance` | The compliance archive and export at `/api/v1/admin/e2ee/compliance/export`, when `E2EE_COMPLIANCE_KEY_FILE` and `E2EE_COMPLIANCE_DIR` are set. |

A process that runs only part of the backend refuses to start unless `DATABASE_URL` is Postgres and `REDIS_URL` is set. `/api/v1/health` and `/api/v1/ready` answer on every role.

Set the two compliance settings on one copy only, route `/api/v1/admin/e2ee/compliance/` to that copy, and keep `E2EE_COMPLIANCE_DIR` on encrypted storage.

## Shared state

- `REDIS_URL` carries realtime events between copies, and makes message rates, friend requests, invite previews and joins count across them. Use a password and a private network. Choose Redis or Valkey with cluster mode disabled. The bus needs multi-key reads. Use `rediss://` for TLS and `REDIS_CA_FILE` for a private CA.
- With `RCHAT_REMOTE=true`, the bus requires TLS and each Postgres URL must specify at least `sslmode=require`. Choose `sslmode=verify-full` to check the certificate and host name. Set `DATABASE_CA_FILE` to trust a private CA on the primary and all replicas.
- P2P signaling at `/peerjs` is per process. With several copies, set `PEERJS_BUILTIN=false` on all of them and send `/peerjs` to one separate PeerJS server (`deploy/peer`).
- Move codes and the move relay (`/api/v1/move/slots`, `/api/v1/move/claims`, `/api/v1/move/relay`) are per process. With several copies, route these three paths to one copy.
- Start every copy with identical settings. Before a rolling deployment, follow the [database upgrade steps](/docs/run/backups-and-upgrades/#upgrades).
- With `WS_SOCKETS_MAX` set, run the `gateway` role on dedicated copies: a copy at `WS_SOCKETS_MAX` answers `/api/v1/ready` with 503.

## Postgres

Every copy has a separate pool (`DATABASE_MAX_CONNECTIONS`, two per core from 8 to 32 by default). Keep Postgres `max_connections` above the sum of the pools plus room for maintenance. The jobs role builds indexes on large tables in the background, on one connection from its pool. Allow at least two connections if the copy handles other requests during a build. Site administration → Config shows this copy's pools and index builds.

`DATABASE_REPLICA_URLS` lists streaming replicas (up to 16) for the copies that serve searches and older pages. Give each replica a replication slot and at least the primary's `max_connections`, and drop the slot when retiring the replica. `DATABASE_REPLICA_MAX_LAG_MS` (2000) is the largest replay delay at which a copy still reads from a replica.

Large installations keep uploads in S3 (see [Database and file storage](/docs/run/storage/)).

## Restart and recovery

Use `GET` or `HEAD` on `/api/v1/health` for liveness and `/api/v1/ready` for readiness.
During shutdown, liveness stays healthy while readiness and new WebSocket upgrades return 503.
The server spreads reconnects over `WS_DRAIN_SECS` (20 seconds by default). Set the termination
grace period at least 20 seconds longer to allow for HTTP requests and database cleanup.
The Helm chart calculates this automatically. When changing the drain window in the plain
Kubernetes manifests, update `terminationGracePeriodSeconds` on every RChat Deployment.
Back up the database and keys before running `server db migrate` with the new binary. Stop the SQLite server first. On PostgreSQL, either stop all copies or [prepare their connection pools](/docs/run/backups-and-upgrades/#upgrades) before the migration. An older server can refuse to start on a newer schema.

For SQLite, set `BACKUP_RECIPIENTS` to an age public key and `SQLITE_BACKUP_HOURS` to 1 through 168. The jobs process writes encrypted archives under `backups/` beside the database. It keeps
the latest seven by default. Use `SQLITE_BACKUP_KEEP` to change the count. Back up the root keys
separately and copy the archives off the machine. Run `server db verify FILE --identity KEYFILE`
on a trusted machine to decrypt the archive and check its contents.
