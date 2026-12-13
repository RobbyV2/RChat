---
title: Proxy and TLS
description: Putting a reverse proxy with TLS in front of the server on one domain.
sidebar:
  order: 6
---

A proxy in front of the server serves one domain on port 443, forwarding every path to `SERVER_PORT` and passing WebSocket upgrades for `/api/ws`, `/api/v1/ws` and `/peerjs`. The app, API, realtime connections, P2P signaling and docs share this single address; only browser-to-browser WebRTC and the optional relay's UDP ports go elsewhere.

Set on the server:

- `PUBLIC_URL`: the address people open, for example `https://chat.example.com`. The instance advertises `PUBLIC_URL` in `/api/v1/instance`, sign-in redirects and identity assertions. When unset, the instance uses the request host only if loopback or listed in `ALLOWED_HOSTS`.
- `TRUSTED_PROXIES`: the proxy's address or CIDR range, so the server reads the client address from `X-Forwarded-For` for rate limits. When unset, every client counts as the proxy's address.

Other instances accept this instance's identity assertions only when `PUBLIC_URL` uses port 443.

Offer the hybrid key exchange `X25519MLKEM768` at the proxy, so recorded traffic stays private against a future quantum computer. nginx built with OpenSSL 3.5 or newer takes `ssl_ecdh_curve X25519MLKEM768:X25519;`. Outgoing connections from the server also offer `X25519MLKEM768` first.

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
