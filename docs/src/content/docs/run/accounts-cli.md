---
title: Accounts from the command line
description: Creating accounts and resetting passwords with the server binary, even while the server runs.
sidebar:
  order: 7
---

The server binary manages accounts in the instance's database, reading the server's settings (`DATABASE_URL` and others) and working while the server runs.

```sh
server user create <name>
server user create <name> --display-name "Dana R."
server user reset-password <name>
server user protections <name>
server user clear-protections <name>
```

From source, run `cargo run --bin server -- user create <name>`. In Docker, run `docker exec <container> /app/server user create <name>`. See the [account commands](/docs/reference/commands/user/) for all options and the [command line reference](/docs/reference/command-line/) for global flags.

`user create` makes the account with a temporary password and prints the password once. The new account joins the instance's default servers. On an empty instance this command creates the first site admin in every sign-up mode. Run it before allowing anyone else to register or provision accounts.

`user reset-password` sets a new temporary password on an account and signs out all sessions. A running server closes the account's open connections within about a minute.

## Sign-up

Choose the sign-up mode with `server signup`. The command respects `SETTINGS_PINNED` and records changes in the instance audit log.

| Command                | Effect                                                                                                    |
| ---------------------- | --------------------------------------------------------------------------------------------------------- |
| `server signup open`   | Anyone may sign up. A registration code is optional.                                                      |
| `server signup codes`  | Signing up requires a live registration code. Linked accounts can keep signing in through their provider. |
| `server signup sso`    | Providers configured to create accounts can register people on first sign-in.                             |
| `server signup closed` | Only operators and configured provisioning services can create accounts.                                  |

Password sign-up requires a profile that allows password sign-in. A [registration code](/docs/run/access-profiles/#issue-a-registration-code) can assign that profile even if the default profile disables passwords.

## Managing accounts

`server user list` prints up to 50 usernames. Use `server user list --after <name>` with the last username for the next page.

`server user sessions revoke <name>` signs the account out everywhere. `server user suspend <name>` also blocks sign-in until you run `server user unsuspend <name>`. To clear a sign-in or recovery lockout after verifying the account owner, run `server user unlock <name>`.

`server user delete <name>` signs the account out and schedules deletion in 14 days. Signing in again during that time cancels deletion.

## Audit logs

`server audit export --since 2026-01-01 --until 2026-02-01` writes the instance and server audit logs to standard output, one JSON object per line. Add `--server <name>` for just that server. Site administrators stay unnamed.

The range includes the start and excludes the end. Use a UTC date, an RFC 3339 timestamp in whole seconds or Unix seconds.

## Account recovery

The release archive names the executable `rchat-server`. In the source build and Docker image it is `server`.

Use `user protections <name>` to check required setup and deadlines. After verifying the account owner's identity, use `user clear-protections <name>` to remove the authenticator, recovery codes and remembered devices. This signs out existing sessions and restarts the setup period for any cleared requirement.

`--keep-sessions` leaves existing sessions signed in. `--all` also removes the backup phrase and the account's encrypted key backup header. Check that the owner has an approved device or a separate key export before removing that backup.

## Temporary passwords

A temporary password signs in for `TEMP_PASSWORD_HOURS` (72 by default, 0 for no expiry). `TEMP_PASSWORD_CHANGE` sets what the account does next:

- `required` (default): the user must set a new password before doing anything else.
- `encouraged`: the user is prompted to set a new password, and must change the password once the temporary one expires.

Site administration → Users provides Create Account and New Temporary Password in the browser.
