---
title: Proxy and TLS
description: Putting a reverse proxy with TLS in front of the server on one domain.
sidebar:
  order: 6
---

A reverse proxy serves the app, API, realtime connections, P2P signaling and docs on one domain over HTTPS. Forward public requests to `SERVER_PORT` and pass WebSocket upgrades, including `/api/ws`, `/api/v1/ws` and `/peerjs`. Browser-to-browser WebRTC and the optional relay's UDP ports need their own network paths.

Set the public address and trusted proxy addresses on the server.

- `PUBLIC_URL`: the address people open, for example `https://chat.example.com`. The instance advertises `PUBLIC_URL` in `/api/v1/instance`, sign-in redirects and identity assertions. When unset, the instance uses the request host only if loopback or listed in `ALLOWED_HOSTS`.
- Set `TRUSTED_PROXIES` to the addresses or CIDR ranges of your proxies, separated by commas. Without a trusted proxy, the server uses the direct connection address.
- Have the proxy replace client-supplied forwarding headers. For rate limits the server checks `X-Forwarded-For`, then `X-Real-IP`, then `Forwarded`. It walks a chain from the right until it reaches an address outside the trusted ranges.
- Set `CLIENT_IP_HEADER` to read just one source. For HTTP proxies the choices are `x-forwarded-for`, `forwarded`, `x-real-ip`, `cf-connecting-ip`, `true-client-ip` and `fastly-client-ip`. A missing or invalid client address falls back to the connection address.
- When `PUBLIC_URL` is unset, trusted proxies can supply `X-Forwarded-Host`, `X-Forwarded-Proto` and `X-Forwarded-Port`. When the address comes from `Forwarded`, its `host` and `proto` fill missing values. The public host and port must pass the same `ALLOWED_HOSTS` check.

For [other instances](/docs/run/other-instances/), include any non-default HTTPS port in `PUBLIC_URL`. `OTHER_INSTANCE_PORTS` limits the ports this site accepts from other instances. Leave it empty to accept any port, or set it to `443` for the default HTTPS port only.

Offer the hybrid key exchange `X25519MLKEM768` at the proxy, so recorded traffic stays private against a future quantum computer. nginx built with OpenSSL 3.5 or newer takes `ssl_ecdh_curve X25519MLKEM768:X25519;`. Outgoing connections from the server also offer `X25519MLKEM768` first.

## Check the connection

Open `/api/v1/network/self` on the site. It shows your client address, address family, whether a trusted proxy supplied the address, and the public scheme and host. Compare these with the address you used to open the site. A shared proxy address can cause unrelated visitors to share one rate limit.

The site administrator can also check `/api/v1/admin/network` for the socket peer, which header supplied the address, the rate-limit group and proxy configuration hints. To check the proxy before creating the first account, temporarily set `NETWORK_SELF_PUBLIC=on` and restart. This makes the full diagnostics available to anyone. Turn it off and restart again when setup is complete.

## Browser challenges and CDNs

Apply a CAPTCHA, Anubis or a CDN browser challenge only to HTML pages. Keep the following paths available without a browser check. RChat still enforces the permissions, rate limits and [proof of work](/docs/run/proof-of-work/) for each request.

| Public paths                                                           | What needs them                                              |
| ---------------------------------------------------------------------- | ------------------------------------------------------------ |
| `/api` and all versions beneath it                                     | Apps, scripts, files, WebSockets, webhooks and health probes |
| `/.well-known/`, `/oauth/`, `/forward-auth`, `/scim/v2/`               | Discovery, sign-in callbacks and provisioning                |
| `/fed/` and its descendants                                            | Signed calls between instances                               |
| `/peerjs/`, `/widget.js`, `/widget/`                                   | P2P signaling and embedded chat                              |
| `/sw.js`, `/manifest.webmanifest`, `/_next/static/`, `/wasm/`, `/pow/` | Installed apps, updates and the puzzle solver                |

Block private routes first. These include `/_rchat`, `/api/internal` and `/api/v1/internal` and their descendants. A readiness probe at `/api/v1/ready` should get JSON, even without cookies. A request from outside to `/_rchat/metrics` should fail.

Disable shared caching for API responses, discovery and signed-in pages. Enable WebSockets and verify TLS to the origin. Restrict direct access to the origin so only your proxy or tunnel connector can reach it. If another proxy sits between a CDN and RChat, have it verify the CDN's address and replace incoming client address headers. Check the result from two networks.

In the desktop app's **Only this computer** mode, a raw TCP tunnel can make visitors look local and exempt them from proof of work. Choose **Through an HTTPS address** for a shared server.

## Proxy sign-in

Use this option when a trusted proxy authenticates people for RChat. Require authentication on the exact `/forward-auth` path. Remove any anonymous or bypass rule that covers it. Keep the API available to apps that sign in without a browser.

1. Set `PUBLIC_URL`, turn on `FORWARD_AUTH` and list the immediate proxy addresses in `FORWARD_AUTH_PEERS`. Leave `TRUST_PROXY` off. Set `TRUSTED_PROXIES` separately for client addresses.
2. Choose a `FORWARD_AUTH_PRESET`. For Authelia, Authentik or oauth2-proxy, generate a random shared secret and point `FORWARD_AUTH_SECRET_FILE` to a private file containing it. For Pomerium, configure `FORWARD_AUTH_JWKS_URL`, `FORWARD_AUTH_ISSUER` and `FORWARD_AUTH_AUDIENCE` for the signed assertion.
3. At the sign-in location, overwrite every identity header with the authenticated response, clearing missing values. Supply the secret from the proxy configuration. Strip identity headers, assertions and the secret from every other request, including every API route.
4. Create the first administrator locally or set `FORWARD_AUTH_FIRST_SUBJECT` to their exact upstream subject before enabling automatic account creation. Use a stable subject. Check the sign-in and sign-out flows in a fresh browser.

The examples in `deploy/nginx`, `deploy/caddy` and `deploy/traefik` show the header rules. The stand-alone nginx configuration below serves a site with proxy sign-in disabled.

## Use RChat to protect another site

[Proxy applications](/docs/run/applications/#protect-a-service-behind-a-reverse-proxy) let another site sign people in with RChat. On the protected host, route only the five sign-in and sign-out pages under `/_rchat/proxy/` to RChat. Keep access checks on the private listener. Continue blocking `/_rchat/` on the public RChat host.

## TCP load balancers

When a TCP load balancer sends the PROXY protocol, it puts the client address before the HTTP request or TLS handshake. RChat accepts versions 1 and 2 on the same port. The default is `PROXY_PROTOCOL=off`.

```dotenv
PROXY_PROTOCOL=required
PROXY_PROTOCOL_PEERS=192.0.2.10,192.0.2.11
CLIENT_IP_HEADER=proxy-protocol
```

List only load balancers that generate their own PROXY headers. Use individual addresses or restricted CIDR ranges. This list is independent of `TRUSTED_PROXIES`. In required mode, RChat closes connections from listed balancers that omit the header. Health probes from outside the list still use normal HTTP or HTTPS. Restrict direct access at the firewall if every client must pass through a balancer.

RChat allows five seconds and up to 536 bytes for a header. A LOCAL header uses the balancer's own address. A declared address can never authorize HTTP forwarding headers. Setting `CLIENT_IP_HEADER=proxy-protocol` also disables forwarded headers for direct connections. Set `PUBLIC_URL` when the balancer terminates TLS.

Use `PROXY_PROTOCOL=optional` only during a migration where every listed peer is a PROXY-capable balancer. RChat logs missing headers and uses the socket address for those requests. Connections through a listed peer in optional mode never qualify for loopback or network proof-of-work exemptions.

## nginx

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}

server {
    listen 443 ssl;
    server_name chat.example.com;
    # ssl_certificate and ssl_certificate_key for the domain
    # ssl_ecdh_curve X25519MLKEM768:X25519;  # with OpenSSL 3.5 or newer

    client_max_body_size 65m;

    location ~ ^/(?:_rchat|api/(?:v[0-9]+/)?internal)(?:/|$) {
        return 404;
    }

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_read_timeout 3600s;
    }
}
```

`client_max_body_size` lets through the largest upload (`UPLOAD_MAX_MIB`, 25 MiB by default) and the largest P2P backup (`P2P_BACKUP_MAX_MIB`, 64 MiB). Raise `client_max_body_size` when raising either limit. `deploy/nginx.conf` is the configuration of the scaled Compose example, which routes paths to the role containers.
