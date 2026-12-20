# Challenge browser pages with Anubis

Run `docker compose up -d` here and open http://localhost:8080. The default starts nginx, Anubis and a single private RChat backend with persistent data. Set `RCHAT_IMAGE` to choose your image. If you change `RCHAT_HTTP_PORT`, set `RCHAT_PUBLIC_URL` to match.

For a public site, terminate TLS, set the public HTTPS origin, and configure Anubis's `REDIRECT_DOMAINS` for your hostname. Give replicas a shared signing key. Check the address nginx receives from your load balancer before trusting it. If the example subnet overlaps another network, change it and the two references to nginx's address together.

The proxy sends API traffic, discovery, widgets, signaling, OAuth, provisioning, installed app files and the solver straight to RChat. Private server paths return 404. For other pages nginx asks Anubis to check the browser. A 401 sends the original request to Anubis for a challenge. [Caddyfile](Caddyfile) shows the same routing with Caddy 2.11.2 or later.

Leave `FEATURE_POW_PAGES=off` to avoid a second page challenge. RChat can still require proof of work for API requests. Set `TRUSTED_PROXIES` to your edge proxy and `CLIENT_IP_HEADER=x-real-ip`. In the admin Network check verify the trusted peer, client address and public URL. A fresh browser opening the login page should meet Anubis. Fetching `/api/v1/health` should return JSON immediately.
