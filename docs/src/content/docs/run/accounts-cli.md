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
```

From source, run `cargo run --bin server -- user create <name>`. In Docker, run `docker exec <container> /app/server user create <name>`. The [command line reference](/docs/reference/command-line/) lists every flag.

`user create` makes the account with a temporary password and prints the password once. The new account joins the instance's default servers. The first account of an instance becomes the site admin, even while sign-up is closed (`AUTH_REGISTRATION=closed` or `sso`). An instance without open sign-up gets an admin this way.

`user reset-password` sets a new temporary password on an account and signs out all sessions. A running server closes the account's open connections within about a minute.

## Temporary passwords

A temporary password signs in for `TEMP_PASSWORD_HOURS` (72 by default, 0 for no expiry). `TEMP_PASSWORD_CHANGE` sets what the account does next:

- `required` (default): the user must set a new password before doing anything else.
- `encouraged`: the user is prompted to set a new password, and must change the password once the temporary one expires.

Site administration → Users provides Create Account and New Temporary Password in the browser.
