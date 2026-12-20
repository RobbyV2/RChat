---
title: Sign in with this instance
description: Register OpenID Connect clients, manage access and protect other sites behind a reverse proxy.
sidebar:
  order: 13
---

Set `PUBLIC_URL` to the public HTTPS origin, such as `https://chat.example.com`. Leave `FEATURE_OAUTH_PROVIDER=on`. Publish `/.well-known/openid-configuration`, `/oauth/` and the ordinary app and API routes on that origin. The issuer stays fixed even when the server receives a different Host header.

## Connect an OpenID client

1. In **Settings → Developer**, register the service. Add the exact callback and post-sign-out URLs the service supplies. For web services use HTTPS and keep client secrets on the server. Installed apps with a loopback callback use a public client.
2. Configure the service with the issuer, client ID and, for a confidential client, the secret shown at registration. Use the authorization code flow with PKCE and the S256 challenge method.
3. Request `openid profile`. Add permissions only for features people choose to use. A second RChat instance can request `servers servers.members.read` to receive groups for the servers the person selects. Match those values in `SSO_GROUP_MAP` on the second instance.
4. Sign in from the service. Review the name, owners, return host and requested permissions on this instance. In **Settings → Connected applications**, review activity, end the application's sign-ins or remove its permissions.

An application can act only as the person who authorized it and within the permissions they granted. Use the issuer and the pairwise `sub` as the service's account key. A username can change. The service receives no email claim.

In **Site administration → Applications**, control who can register clients, review requests for site administration permissions and pause an application. Changing registration rules leaves existing clients in place. When `APP_METADATA_DOCUMENTS` is enabled, the server can fetch the application description, public keys and logo from the addresses supplied for that service.

## End a sign-in

A service can open the issuer's `end_session_endpoint` with an ID token hint, or its client ID and a registered return address. The person confirms whether to end that sign-in or also sign out of this instance. The return address must match a registered URL exactly.

For immediate sign-out at the service, register its HTTPS back-channel URL. The server sends the service a signed logout notice containing its own account identifier and, where applicable, a session identifier. Verify the signature against the issuer's published keys and check the issuer, audience, expiry and event. Accept each notice ID once. Return HTTP 200 or 204.

The delivery worker retries after 10 seconds, one minute and five minutes. Owners can check **Developer → Deliveries** for the last seven days. A service on an internal network needs an explicit entry in `WEBHOOK_ALLOWED_HOSTS`. Only local test clients should enable `APP_ALLOW_LOOPBACK_LOGOUT` for an HTTP loopback address.

## Protect a service behind a reverse proxy

Use this option for a service that accepts identity headers. To have a proxy sign people in to RChat itself, follow [Proxy sign-in](/docs/run/proxy/#proxy-sign-in).

1. Set `FORWARD_AUTH_HOSTS=wiki.example.com,.sites.example.org` to allow one exact host and subdomains of another domain. Set `FORWARD_AUTH_CHECK_PEERS` to the direct IP addresses or narrow CIDR ranges of your reverse proxies. Restart each copy with the same values. Leave `PROXY_APPS=admins` to allow creation.
2. Open **Site administration → Applications → New proxy application**. List up to 20 exact hosts, each on one line. Include nonstandard ports. Only one live application can protect each host. Prefer a host-only cookie. A shared domain cookie reaches every host under that domain.
3. Choose who may sign in. You can allow everyone, members of a server, members holding selected roles, or up to 500 listed accounts. A listed account can qualify independently of the server rule. Reusing the name of a deleted account gives no access. You can also require two-factor authentication.
4. Choose the header format your service uses. Save the application, select nginx, Caddy or Traefik and enter the internal addresses. Install the generated configuration with TLS. **Test sign-in** checks the first host inside RChat. Visit the protected service to verify the full route.

On the protected host, forward exactly `start`, `callback`, `sign_out`, `denied` and `needs_two_factor` under `/_rchat/proxy/`. Send access checks only from the proxy to the internal RChat address. The check URL includes `?application=` and the application ID. Keep the protected service off the public network. Strip every incoming identity header before copying the response fields approved for the service. With Traefik, trust only the exact configured names.

The RChat preset includes `X-RChat-Assertion`. Verify the signature with the issuer's keys, require type `rchat-proxy+jwt`, check the issuer and application ID as audience, and reject expired assertions. Each assertion lasts one minute.

To end just this browser's proxy session, open `/_rchat/proxy/sign_out` on the protected host. Proxy sessions also end after 12 hours without use or at the configured lifetime, 24 hours by default. Pausing the site, revoking its grant or ending the underlying RChat session cuts off access.
