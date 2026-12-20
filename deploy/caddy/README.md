# HTTPS and optional proxy sign-in with Caddy

Use Caddy **2.11.2 or later**. CVE-2026-30851 affected how earlier versions copied a header missing from an authentication response.

1. Point your hostname at the host. Replace `chat.example.com` in both files and adjust the example trusted load balancer address or remove it for direct connections.
2. Run `docker compose up -d`. Keep the data volumes for certificates and chat data. RChat trusts only Caddy at `10.240.95.20` and reads `CLIENT_IP_HEADER=x-real-ip`. Caddy forwards WebSockets automatically.
3. Confirm HTTPS, the peer and the actual visitor address in the admin Network check. Check that `/api/v1/ready` answers without a browser login.

For sign-in through Authelia, attach its service on a private network, require authentication on the exact `/forward-auth` path and mount [signin.caddy](signin.caddy) at `/etc/caddy/optional/signin.caddy`. Set a new random `FORWARD_AUTH_SECRET` of at least 32 bytes on Caddy and RChat. On RChat also set `FORWARD_AUTH=on`, `FORWARD_AUTH_PRESET=authelia` and `FORWARD_AUTH_PEERS=10.240.95.20`. Keep the secret out of the configuration files. Validate the mounted files with `docker compose exec caddy caddy validate --config /etc/caddy/Caddyfile` and recreate the containers after changing environment variables.

The main route strips every preset's identity fields and the secret before any check. Only a successful check on the sign-in path supplies new fields. Never add an anonymous rule for that path. API clients, discovery, widgets and installed app files go straight to the backend. To challenge other pages, see [the Anubis example](../anubis/README.md).
