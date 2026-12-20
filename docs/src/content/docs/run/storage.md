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

## Settings and keys

The database also holds the instance's id and signing key, the admin page's choices and the secrets the server generates. `PASSWORD_PEPPER`, `RELAY_SECRET`, `P2P_SECRET` and `INSTANCE_SIGNING_KEY` keep them out of the database when set. Set identical values on every copy of the server.
