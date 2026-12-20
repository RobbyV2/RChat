# Verify web visitors before serving pages

This example runs a separate Bun service behind nginx. The service sends a visitor's response to the chosen CAPTCHA provider. RChat has no provider keys and makes no CAPTCHA requests.

1. Register your site's hostname with Cloudflare Turnstile, hCaptcha or Google reCAPTCHA v2. In a private Compose environment set `CAPTCHA_PROVIDER` to `turnstile`, `hcaptcha` or `recaptcha`, then set `CAPTCHA_SITE_KEY` and `CAPTCHA_SECRET_KEY`. Generate a separate `CAPTCHA_COOKIE_SECRET` with `openssl rand -hex 32`.
2. Set `RCHAT_PUBLIC_URL` to your HTTPS origin. Run `docker compose up -d` in this directory and forward your TLS listener to the local nginx listener on port 8080. The pass cookie requires HTTPS. Keep port 8924 private. The [Caddy](Caddyfile) and [Traefik](traefik.yml) files are alternative edge configurations for the same private services.
3. Keep `FEATURE_POW_PAGES=off`. Set `TRUSTED_PROXIES` to the address of the edge that sets `X-Real-IP` and `CLIENT_IP_HEADER=x-real-ip`. If you change the Compose subnet, update the nginx address and that trust entry together. Configure your outer TLS listener as a trusted proxy in nginx if it forwards client addresses.
4. Visit the HTTPS login page in a new browser and complete the challenge. You should return to the original page. The signed cookie lasts 24 hours and is bound to the browser's user agent. Verify the real address and HTTPS origin in the admin Network check. Test that `/api/v1/ready` returns JSON without any cookie.

The gate reserves `/challenge` and `/verify`. API calls, discovery, widgets, provisioning, signaling, OAuth and installed app resources bypass the challenge. For challenges limited to addresses CrowdSec flags, use the Traefik CrowdSec bouncer's `captchaProvider` option instead.

Run `bun test deploy/captcha/server.test.ts` from the repository root for a local verification test with a simulated provider.
