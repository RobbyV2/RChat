---
title: Proxy and TLS
description: Putting a reverse proxy with TLS in front of the server on one domain.
sidebar:
  order: 6
---

A proxy in front of the server serves one domain on port 443, forwarding every path to `SERVER_PORT` and passing WebSocket upgrades for `/api/ws`, `/api/v1/ws` and `/peerjs`. The app, API, realtime connections, P2P signaling and docs share this single address; only browser-to-browser WebRTC and the optional relay's UDP ports go elsewhere.

Set the public address and trusted proxy addresses on the server.

- `PUBLIC_URL`: the address people open, for example `https://chat.example.com`. The instance advertises `PUBLIC_URL` in `/api/v1/instance`, sign-in redirects and identity assertions. When unset, the instance uses the request host only if loopback or listed in `ALLOWED_HOSTS`.
- Set `TRUSTED_PROXIES` to the addresses or CIDR ranges of your proxies, separated by commas. Without a trusted proxy, the server uses the direct connection address.
- Have the proxy replace client-supplied forwarding headers. For rate limits the server checks `X-Forwarded-For`, then `X-Real-IP`, then `Forwarded`. It walks a chain from the right until it reaches an address outside the trusted ranges.
- Set `CLIENT_IP_HEADER` to read just one source. For HTTP proxies the choices are `x-forwarded-for`, `forwarded`, `x-real-ip`, `cf-connecting-ip`, `true-client-ip` and `fastly-client-ip`. A missing or invalid client address falls back to the connection address.
- When `PUBLIC_URL` is unset, trusted proxies can supply `X-Forwarded-Host`, `X-Forwarded-Proto` and `X-Forwarded-Port`. When the address comes from `Forwarded`, its `host` and `proto` fill missing values. The public host and port must pass the same `ALLOWED_HOSTS` check.

Other instances accept this instance's identity assertions only when `PUBLIC_URL` uses port 443.

Offer the hybrid key exchange `X25519MLKEM768` at the proxy, so recorded traffic stays private against a future quantum computer. nginx built with OpenSSL 3.5 or newer takes `ssl_ecdh_curve X25519MLKEM768:X25519;`. Outgoing connections from the server also offer `X25519MLKEM768` first.

## Check the connection

Open `/api/v1/network/self` on the site. It shows your client address, address family, whether a trusted proxy supplied the address, and the public scheme and host. Compare these with the address you used to open the site. A shared proxy address can cause unrelated visitors to share one rate limit.

The site administrator can also check `/api/v1/admin/network` for the socket peer, which header supplied the address, the rate-limit group and proxy configuration hints. To check the proxy before creating the first account, temporarily set `NETWORK_SELF_PUBLIC=on` and restart. This makes the full diagnostics available to anyone. Turn it off and restart again when setup is complete.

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
