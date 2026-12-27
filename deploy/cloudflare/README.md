# Cloudflare Tunnel or a proxied DNS record

Enable WebSockets and disable caching for authenticated pages, APIs and discovery. Keep the relay on a DNS-only name. TURN and the relay's UDP ports need a direct network path. Set `PUBLIC_URL` to the HTTPS origin people open.

## Tunnel

Create a locally managed tunnel, route your hostname to it, and set `TUNNEL_CREDENTIALS` to the absolute path of its JSON credentials outside the checkout. Grant read access to the cloudflared container user. Set the UUID in [tunnel.yml](tunnel.yml) and replace the example hostname there and in [compose.tunnel.yml](compose.tunnel.yml). Run `docker compose -f compose.tunnel.yml up -d`. Neither container needs an inbound public port. Only the connector's fixed address belongs in `TRUSTED_PROXIES`. RChat reads `CLIENT_IP_HEADER=cf-connecting-ip`.

## Proxied DNS record

Use Full (strict) TLS. Restrict your origin firewall to Cloudflare's published networks and block private routes there. Run [trusted-proxies.sh](trusted-proxies.sh) with curl and Python 3 to print the matching `TRUSTED_PROXIES` setting. Review it before updating the instance, refresh it when the ranges change and set `CLIENT_IP_HEADER=cf-connecting-ip`. If another proxy sits between Cloudflare and RChat, validate Cloudflare there and trust only that proxy at RChat.

## Browser challenges

Use a custom WAF Managed Challenge rule scoped to page traffic. A site-wide challenge can stop API clients, webhooks and installed apps. For plans with regular expressions, use this expression and a separate block rule for private paths.

```text
(http.host eq "chat.example.com" and
 not http.request.uri.path matches r"^/(?:(?:api|\.well-known|brand|fed|ap|peerjs|scim/v2|widget|_next/static|wasm|pow|oauth|proxy-auth)(?:/|$)|(?:widget\.js|sw\.js|manifest\.webmanifest)$)" and
 not http.request.uri.path matches r"^/(?:_rchat|api/(?:v[0-9]+/)?internal)(?:/|$)")
```

In the admin Network check, verify the public origin and client address from two networks. Check that `/api/v1/ready` answers with JSON and that `/_rchat/metrics` is inaccessible.
