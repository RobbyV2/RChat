# Traefik with Anubis and optional Authelia

1. Choose a chat hostname and a challenge hostname under a shared domain you control. Replace the example names and cookie domain in the Compose and route files. Use a domain with only trusted subdomains.
2. Put an HTTPS load balancer in front of the local port for both names. In [traefik.yml](traefik.yml), replace the example trusted address with the load balancer's exact address. Preserve the original host, HTTPS scheme and client address. Include its address in RChat's `TRUSTED_PROXIES` if it appends an extra hop to the forwarded chain. Keep `CLIENT_IP_HEADER=x-forwarded-for`.
3. Run `docker compose up -d`. The single space in Anubis's `TARGET` selects redirect mode. Leave `FEATURE_POW_PAGES=off`. A new browser should visit the challenge host and return to the requested page. Verify `/api/v1/ready` returns JSON directly and check the visitor address, peer and origin in the admin Network check.

To offer Authelia sign-in, attach Authelia to Traefik's private network and mount [signin.yml](signin.yml) at `/etc/traefik/routes/signin.yml`. Require authentication for `/forward-auth` with no anonymous exception. Give Traefik and RChat the same fresh random `FORWARD_AUTH_SECRET`, for example 32 bytes from `openssl rand -hex 32`. Keep it out of the route files. Set `FORWARD_AUTH=on`, `FORWARD_AUTH_PRESET=authelia` and `FORWARD_AUTH_PEERS=10.240.94.20` on RChat. Recreate the services.

Every router strips identity fields first. Only the exact sign-in router copies the authenticated identity and adds the secret after success. Keep that middleware chain off the other routers. The page challenge leaves API requests, discovery, signaling, widgets and installed app resources alone.
