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
| `gateway`    | Realtime connections at `/api/v1/ws` and `/api/v1/ws/g/{key}`.                                                                                  |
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
- Keep site-wide settings consistent across copies. Each copy can have its own roles, tags, ID and replica URLs. Before a rolling deployment, follow the [database upgrade steps](/docs/run/backups-and-upgrades/#upgrades).
- With `WS_SOCKETS_MAX` set, run the `gateway` role on dedicated copies: a copy at `WS_SOCKETS_MAX` answers `/api/v1/ready` with 503.

## Copies and placement groups

Give each process a distinct `RCHAT_COPY_ID`. For example, a background worker might advertise `RCHAT_TAGS=region=west,pool=large`. Check **Copies** in site administration for each copy's roles, version, tags and pool size. Keep a worker available for servers with no placement group.

In **Placement**, create a group and assign servers to it. Required tags narrow the set of workers and preferred tags rank matching copies. Check the effective assignment after changing tags or stopping a copy. The list shows when a group falls back because its requested workers are unavailable. `RCHAT_DEDICATED=on` reserves a tagged copy for matching groups.

A group can ask for its own Redis realtime stream. A single process uses the shared stream. Clients can open a second WebSocket at `/api/v1/ws/g/{key}`. Send upgrades there to the gateway role, just as for `/api/v1/ws`. The main connection handles delivery until the group socket is ready. Verify by moving a test server between groups while two clients exchange messages. Close the group connection and check that the conversation catches up without duplicate messages.

A new voice call can choose a matching SFU copy when the Redis bus carries sealed frames and the SFU advertises readiness. Each SFU needs its own reachable UDP endpoint. A running call keeps its assignment when a server changes groups. To check routing, have two members join the same channel through different gateway copies and confirm they hear one another.

Moving a server keeps existing files, installed apps and memberships in place. Set the group’s file store and app engine for new allocations under **Placement**. See [named stores and app databases](/docs/run/storage/#named-stores-and-app-databases).

To manage a group's policy through the config file, use `[placement.groups.classrooms]` with `name = "Classrooms"` and a tag map such as `require = { pool = "classes" }`. With no `servers` key an administrator can still choose the members of that group. A supplied list manages all membership from the file. An empty list removes all members. Check the changes in **Config** and inspect the result under **Placement**.

## Serving several domains

Set `PUBLIC_URL` to the primary HTTPS origin. Route every hostname to this installation with a valid certificate and preserve the external host at your trusted proxy. Leave `PUBLIC_API_URL`, `PUBLIC_WS_URL` and `PUBLIC_PEERJS_URL` unset so each address can serve its own clients. Federation uses the primary address.

For aliases with shared defaults, set `SITE_DOMAINS=students.example.org,staff.example.org:8443`. For separate registration and branding, add a domain section to the existing server configuration file. Use one source per address.

```toml
[domains.students]
host = "students.example.org"
listed = false
registration = "codes"
instance_name = "Student chat"
guests_enabled = false
```

Review the file in **Config** before applying it. Check **Domains** for the source, visibility, account count and sessions of each address. An unlisted name stays out of the general address list. When you offer that address as a sign-in source, the target advertises it to people signing in. Removing a file-managed domain disables that address and ends its sessions. Preserve all the domains you want to keep in each new version of the file.

### Profiles and identity providers

`signup_profile` chooses a profile for new accounts. Use `cap_profile` to limit what signed-in accounts can do on this address. An account keeps its existing restrictions. A cap cannot give an account more access. Both fields name profiles from this installation.

For a domain-specific OpenID Connect sign-in button, set `sso_providers = ["school"]` in the domain section. Use IDs from the site's [SSO configuration](/docs/run/sso/). Keep client credentials in that configuration. Activate and check the address, then open **Domains → Domain details → Show provider registration**. Register the exact callback, post-logout redirect and back-channel logout addresses displayed for the provider. The same provider can have several callbacks. Recheck the list after changing a domain.

Use a fresh browser session to check the buttons on the primary and on each alias. Confirm that a sign-in started on the alias returns there and that the selected profile cap applies. Keep a working administrator sign-in on the primary while applying changes.

### Sign in on another domain

An address added through **Domains** starts pending. Activate only host names you manage through the server configuration. To offer sign-in between two active, listed addresses, configure an ordered pair in that same file. For example, set `listed = true` for the students address and add the following section.

```toml
[[handoff]]
from = "primary"
to = "students"
mode = "ask"
```

Check **both** addresses in the domain administration page. The public HTTPS checks verify that both names reach the same instance. Each address returned for the alias must also belong to the primary. An unverified, disabled or stale address cannot participate. Verification lasts two hours. A reverse direction requires a second ordered pair.

Configure pairs only between sites you control. Anyone operating the receiving domain can issue sessions for accounts that approve a transfer. In a browser on the target domain, choose the other address on the sign-in page, then review the account and destination before continuing. Each transfer needs approval. Signing out also ends sessions linked by that transfer. Keep the normal sign-in options available for people who use single sign-on or who cannot complete the transfer.

## A local mesh gateway

On the jobs copy connected to the node, set `MESH_NODE=tcp:127.0.0.1:4403` to use an existing loopback Meshtastic stream. Leave it unset on other copies. Only an IP address on loopback is accepted. The node must already have a region, a supported preset and an encrypted secondary channel named RChat. The gateway refuses licensed amateur mode. It reads the configuration and never rewrites it.

Leave `MESH` and `MESH_UPLINK` on so the gateway can authenticate packets. To offer delivery to a paired node, also enable `MESH_DOWNLINK=on` on the jobs and API copies. Radio transmissions require the device owner's choice for each space, a recent authenticated packet and a node with transmitting enabled and MQTT forwarding off. Keep `MESH_DOWNLINK` off for a receive-only gateway. `MESH_HOP_LIMIT` defaults to 3.

In a browser with Web Serial support, open **Settings → Network → Mesh** and choose a USB node. Check its settings and select only the conversations to pair. Configure the secondary channel in Meshtastic first. The browser reads the current MQTT setting and requires separate consent if the node already allows forwarding.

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
