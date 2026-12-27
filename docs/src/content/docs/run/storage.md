---
title: Database and file storage
description: SQLite or Postgres, where uploads live, S3, and how long files stay.
sidebar:
  order: 9
---

## Database

`DATABASE_URL` is a SQLite file (`rchat.db` by default) or a `postgres://` URL. SQLite fits one server process. Several processes, or several copies of the server, share one Postgres database. The server creates and upgrades the schema at start.

Pools and timeouts are settings: `DATABASE_MAX_CONNECTIONS`, `DATABASE_ACQUIRE_TIMEOUT_SECS`, `DATABASE_STATEMENT_TIMEOUT_SECS` and the others under Database in the [settings reference](/docs/reference/settings/). Indexed channel search on Postgres uses the `btree_gist` and `intarray` extensions: install them, or let the server's database user create them.

## Changing database backends

Make a backup and stop every server using the source. Keep `DATABASE_URL` set to the source, update it with `server db migrate`, then run `server db move --to <destination>`. Use an empty Postgres database when moving from SQLite or a new SQLite file when moving from Postgres. Avoid putting passwords in the command line. Postgres accepts a connection URL without a password when the account has a password file.

The command copies the application tables in a transaction and compares row counts and SHA-256 digests. It keeps the source database. Encrypted values stay encrypted. Bring the same root keys to the new server, including any key file next to the SQLite database. Keep the existing upload bucket configured.

Point `DATABASE_URL` at the destination and run `server db migrate` to build any remaining indexes. Check `server db status` and `server storage verify` before starting the instance. Verify sign-in, search and downloads before retiring the source.

## Uploads

Files uploaded to the instance live in the database by default. These four settings send new uploads to an S3 bucket:

```sh
S3_ENDPOINT=https://s3.example.com
S3_BUCKET=rchat
S3_ACCESS_KEY=...
S3_SECRET_KEY=...
# S3_REGION=us-east-1
```

The server addresses the bucket by path (`https://s3.example.com/rchat/...`), which MinIO and most S3-compatible stores accept. For a store whose certificate comes from a private CA, add the CA to the system trust store, or point `SSL_CERT_FILE` at a PEM file of trusted roots.

On AWS, you can use a projected web identity token. Leave both static keys unset. Set the IAM role's trust policy to the exact service account and `sts.amazonaws.com` audience. Grant it read, write and delete access to `media/*` and `sealed/*` in this bucket. Allow listing those prefixes for storage checks.

```sh
S3_ENDPOINT=https://s3.eu-west-1.amazonaws.com
S3_BUCKET=chat-files
AWS_REGION=eu-west-1
AWS_ROLE_ARN=arn:aws:iam::123456789012:role/chat-media
AWS_WEB_IDENTITY_TOKEN_FILE=/run/identity/token
```

Allow HTTPS to the regional S3 and STS endpoints. The server reads the projected token again five minutes before each session expires. If renewal fails, it retries with the current session until AWS expires it. Uploads stay on the configured store. To use the global STS endpoint in the standard partition, set `AWS_STS_REGIONAL_ENDPOINTS=legacy`. If the bucket is in a different region, set `S3_REGION` and use that region's S3 endpoint.

| Setting                    | Default | Limit                                                                         |
| -------------------------- | ------- | ----------------------------------------------------------------------------- |
| `UPLOAD_MAX_MIB`           | 25      | Largest upload, 1 to 512 MiB.                                                 |
| `UPLOAD_BUDGET_MIB`        | 2048    | MiB one account uploads in a day.                                             |
| `UPLOAD_EXPIRY_MAX_DAYS`   | 0       | The longest file expiry a server may choose, 0 to 365 days. 0 means no limit. |
| `FEATURE_FILE_UPLOADS`     | on      | Uploads to this instance at all.                                              |
| `AVATAR_UPLOAD_MAX_MIB`    | 8       | Largest profile picture upload, 1 to 64 MiB.                                  |
| `FEATURE_PROFILE_PICTURES` | on      | Uploaded profile pictures.                                                    |

A file is removed 1 day after upload unless the server configured a longer expiry. The message stays and shows that the file was removed. P2P attachments never reach the instance (see [Files](/docs/p2p/files/)).

Profile and server pictures live in the database. The server keeps a square crop of each at 64, 128 and 512 pixels and nothing else of the uploaded file. An animated upload also keeps animated GIFs at 128 and 512 pixels, within `AVATAR_ANIMATION_MAX_FRAMES` (250), `AVATAR_ANIMATION_MAX_SECS` (20) and `AVATAR_ANIMATION_MAX_MEGAPIXELS` (400, over all frames). An animation past a bound is refused. `FEATURE_ANIMATED_PROFILE_PICTURES=off` keeps only the first frame.

## Checking and cleaning uploads

Run `server storage verify` to check stored sizes, chunk order, encrypted records and objects in the configured bucket. It reads the contents of the uploads, so allow time and bandwidth for a full scan. The command prints upload IDs that need attention and exits with status 1 if it finds problems.

`server storage gc --dry-run` counts expired uploads. Use `server storage gc` to remove them and mark the files as expired on their messages. Add `--older-than 3600` to either command to include only files whose expiry was at least an hour ago. Keep the bucket configured while cleaning up.

An object without a matching upload might belong to a transfer in progress. The check reports it and cleanup leaves it in place. Check again when uploads are idle before removing anything by hand.

## Moving uploads

Back up the database, keep the same encryption keys available and stop every server process using this database. Configure the bucket on the command line host for either direction. Run `server storage verify` before and after the move.

- Use `server storage move --to s3` to put database uploads in the bucket. Keep S3 configured when restarting.
- Use `server storage move --to local` to bring uploads into the database. Remove the S3 settings before restarting if new uploads should also stay in the database.

The command compares both copies with SHA-256 before removing the source. It preserves the encrypted bytes. If interrupted, keep the same bucket and rerun the same command. If two copies differ, the command stops and keeps both. Check the upload ID it reports against your backup.

## Named stores and app databases

A [placement group](/docs/run/scaling/#copies-and-placement-groups) can choose a bucket for new uploads to its servers. Give each store a distinct bucket and a stable name. Set the same names and destinations on every copy, including the processes that run cleanup, verify storage and rotate keys.

```ini
S3_STORES=west
S3_WEST_ENDPOINT=https://s3.example.org
S3_WEST_BUCKET=chat-west
S3_WEST_REGION=us-west-2
S3_WEST_ACCESS_KEY_FILE=/run/secrets/west-access-key
S3_WEST_SECRET_KEY_FILE=/run/secrets/west-secret-key
```

In **Placement**, pick the store once all copies report it. In the configuration file, use `store = "west"` inside the group's section. Upload a test attachment to a channel there and use `server storage verify` to check the objects. Move the test server to a group with a different store. Verify that the old attachment still downloads and that a new upload appears in the new location.

Keep old buckets and credentials available until their last files and pending deletions are gone. A missing store can stop a copy from starting. The `server storage move` command acts on default storage. Back up named buckets alongside the default destination.

`APPS_DATABASE_URL_FILE` can hold a comma-separated list of app database destinations with optional labels. For example, `west=postgres://db-west/apps_a,west=postgres://db-west/apps_b` lets the allocator choose within the west pool for new apps. Set `apps_db = "west"` on the placement group. Keep database credentials out of the group configuration. For a new PostgreSQL app database, `APPS_PARTITIONS` accepts `0` (the default), `8`, `16`, `32` or `64`. An existing database needs a separate migration to change partitioning. Include each configured database in your backup and recovery plan.

## Settings and keys

The database also holds the instance's id and signing key, the admin page's choices and the secrets the server generates. `PASSWORD_PEPPER`, `RELAY_SECRET`, `P2P_SECRET` and `INSTANCE_SIGNING_KEY` keep them out of the database when set. Set identical values on every copy of the server.

## Placement of new files

Open **Storage** in site administration to check the active backend and file classes. The instance destination uses the configured database or S3 bucket. A server manager can narrow the options within the site's policy. The uploader needs a destination that is both allowed and available. Selecting an unavailable destination explicitly stops the upload.

The `STORAGE_PLACEMENT` setting accepts a version 1 JSON table or `default` to restore the shipped rules. Existing files keep their locations. Hosted uploads currently write to the instance destination. Setting a rule alone cannot enable publishing to an external network.

A signed-in client can use `GET /api/v1/storage/offer?class=attachment&channel=123` to check options for a channel. Use `GET /api/v1/media/{id}/where` to inspect storage for a file the account may read.

### Private device copies

When policy permits it, the uploader can keep a small eligible attachment as an encrypted block on a personal device. An active session and access to the original message are required each time the block is opened. The original file may be up to 960 KiB. The sealed block is limited to 1 MiB including overhead. The grant lasts at most 12 hours and expires sooner if the attachment expires. Shared devices, disappearing content and end-to-end encrypted attachments are excluded.

The original remains on the instance. A private device copy cannot replace a backup or provide access while the server is offline.

### Encrypted IPFS copies

Set `IPFS_KUBO_API=http://127.0.0.1:5001` on an installation with a local Kubo RPC service. Keep this API private. The media and cleanup processes need access to the same node. Configure Kubo for the network you intend to use. Other nodes may retain blocks after this instance unpins them.

Enable IPFS for the file class in the site and server policies. The uploader must choose to pin the attachment and confirm the retention warning. The copy contains padded ciphertext. The client needs the original session, current access and the private receipt to open it. Eligible files come from the database or an assigned named S3 store. The 960 KiB limit and the session and expiry restrictions on private copies also apply.

The original upload and each pin share the uploader's storage budget. RChat reserves the padded size when pinning starts, so a concurrent upload also counts the reservation. Unpinning releases that space even if the jobs process still needs to contact Kubo for cleanup.

Verify against a private test swarm with a disposable file. Check that opening succeeds in the uploading session and fails in a second session. Unpin in the first session and confirm it can no longer open the block. Leave the jobs role running to finish cleanup.

### Filecoin tier checks

**Storage** shows the per-class tier schedule and the site's monthly cap. A zero cap blocks new commitments. Temporary pins expire with their grants. Saving a schedule spends nothing. Keep the original file and backups even when a schedule is enabled.

To stage an eligible, encrypted IPFS block with your local Curio provider, set `FILECOIN_NETWORK=calibration`, a loopback `FILECOIN_PDP_URL` and a service token in `FILECOIN_PDP_TOKEN_FILE`. For a controlled test, use an IPFS-enabled class, set the warm delay to zero days and set `FILECOIN_MIN_MIB=0`. The default minimum of 4 MiB exceeds the size of a temporary pin. Keep the feature disabled or the monthly cap at zero unless you intend to enable staging. The uploader must approve the transfer for that file. The server checks the temporary piece by reading it back. The check creates no deal or permanent replica. For testing, use an isolated emulator with disposable test credentials. Cold storage remains unavailable.
