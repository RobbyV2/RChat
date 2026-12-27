---
title: Single sign-on
description: OIDC sign-in providers, SCIM provisioning and group mapping.
sidebar:
  order: 8
---

On a fresh database, create the local site admin with `server user create <name>` before turning on single sign-on or provisioning. Only open registration promotes the first account created through sign-on or provisioning to site admin.

## Sign-in providers (OIDC)

`OIDC_PROVIDERS` lists provider ids (`a` to `z` and `0` to `9`, comma separated). Each provider reads settings prefixed by the uppercase id, for example `OIDC_AUTHENTIK_ISSUER` for `authentik`:

| Setting                                                                                             | What it sets                                                                                                                                                                                             |
| --------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `OIDC_<ID>_ISSUER`                                                                                  | The issuer URL: https, or http on localhost.                                                                                                                                                             |
| `OIDC_<ID>_CLIENT_ID`, `OIDC_<ID>_CLIENT_SECRET`                                                    | The client. Leave the secret unset for a public client, or load the secret from a file via `OIDC_<ID>_CLIENT_SECRET_FILE`.                                                                               |
| `OIDC_<ID>_NAME`                                                                                    | The button label.                                                                                                                                                                                        |
| `OIDC_<ID>_SCOPES`, `OIDC_<ID>_USERNAME_CLAIM`, `OIDC_<ID>_DISPLAY_CLAIM`, `OIDC_<ID>_GROUPS_CLAIM` | What to ask for and which claims hold the username, the display name and the groups.                                                                                                                     |
| `OIDC_<ID>_ALLOWED_GROUPS`                                                                          | Only these groups may sign in.                                                                                                                                                                           |
| `OIDC_<ID>_AUTO_CREATE`, `OIDC_<ID>_SYNC_PROFILE`                                                   | Create an account at the first sign-in, and follow the provider's display name.                                                                                                                          |
| `OIDC_<ID>_TWO_FACTOR`                                                                              | `rchat` asks for a local second factor when enabled. `amr` also accepts `mfa`, `otp`, `hwk` or `swk` in the verified ID token. Use `provider` only when the provider always enforces two-factor sign-in. |
| `OIDC_<ID>_END_SESSION`, `OIDC_<ID>_TOKEN_AUTH`                                                     | End the provider session on sign-out, and send the client secret by `basic` or `post`.                                                                                                                   |

Single sign-on works only with `PUBLIC_URL` set. At the provider, register `<API>/auth/oidc/<id>/callback` as the redirect URI and `<API>/auth/oidc/<id>/backchannel_logout` for logout, where `<API>` is `PUBLIC_API_URL` or `PUBLIC_URL` followed by `/api`. With `OIDC_<ID>_END_SESSION=true`, also register `PUBLIC_URL/login` as the post-logout URI.

`AUTH_REGISTRATION=sso` closes password sign-up and leaves new accounts to the providers. In `codes` and `closed` modes, sign-in through an existing link works, but a new provider login cannot create an account. SCIM can provision accounts in all four modes. People can link and unlink providers on their own account in Settings → Profile → Sign-in.

## Provisioning (SCIM 2.0)

Set `SCIM_TOKEN` (32 characters or more, or `SCIM_TOKEN_FILE`) and configure the provider's SCIM base URL as `PUBLIC_URL/scim/v2` with `SCIM_TOKEN` as the bearer token.

- `SCIM_DELETE`: `deactivate` (default) suspends a deleted user and keeps their data, `delete` deletes the account.
- `SCIM_PROVIDER`: sign-ins from this OIDC provider link to the SCIM account whose `externalId` is their `sub` claim.
- `SSO_GROUP_MAP`: JSON mapping each group to servers to join and roles to grant, for example `'{"engineering":[{"server":"eng","role":"Developer"},{"server":"lobby"}]}'`. Roles given by hand stay.

The [settings reference](/docs/reference/settings/) has notes for Okta and Auth0. `deploy/authentik/README.md` walks through a local Authentik instance with sign-in, provisioning and group mapping.

## Assign access profiles at sign-in

In [Access profiles](/docs/run/access-profiles/), add sign-on rules in priority order.
The first exact group match wins. You can also supply the rules with
`SSO_GROUP_PROFILES` or in the instance configuration file.

```toml
[sso]
group_profiles = [
  { group = "support-leads", profile = "Leads" },
  { group = "support", profile = "Support" }
]
```

Create the profiles first. The profile value can be a file key or a name.
Group matching uses provider claims and SCIM group names and external IDs.
With rules enabled, an empty group list or no match refuses sign-in by
default. Set `SSO_UNMATCHED` to a profile key or name to assign a fallback.
If the provider omits the list or reports too many groups to send, an
existing account keeps its profile. A new account follows the fallback.

A SCIM client can set the `profile` attribute on the
`urn:ietf:params:scim:schemas:extension:rchat:2.0:User` extension. It takes
precedence over group rules. A profile pinned by an administrator or the
configuration file stays in effect across sign-ins and SCIM updates.
Choose **Let sign-on decide** on the account to release a manual assignment.
For a file-managed account, remove the file assignment and reload the
configuration first.
