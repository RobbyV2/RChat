# Use RChat to sign in to another service

The reverse proxy asks RChat to authorize each request to `wiki.example.com`. The wiki receives identity headers after authorization. Keep the wiki and RChat's internal address reachable only from your private network.

1. Set `PUBLIC_URL=https://chat.example.com`, `FORWARD_AUTH_HOSTS=wiki.example.com` and set `FORWARD_AUTH_CHECK_PEERS` to the proxy's direct IP address or a narrow CIDR for its peers. Use a separate public address for RChat.
2. Choose **Site administration → Applications → New proxy application**. Enter the protected host, select the RChat header preset and set who can sign in. **Test sign-in** checks whether the first host can start the flow. Visit the service to check the installed proxy configuration.
3. In one of the examples below, replace `application_7Qk` with the application ID. Replace `wiki.example.com`, the private RChat address `rchat:3000` and the service address `wiki:8080` throughout. Serve the protected host over HTTPS.
4. Visit the wiki signed out, sign in, and check that you return to the requested page. Sign out at `/_rchat/proxy/sign_out` on the wiki and check that the next visit asks you to sign in.

## Choose a reverse proxy

- [nginx](nginx.conf) needs the auth request module. Include the two server blocks in the HTTP context. Set the TLS certificate and key there or in the wiki server. Keep a single rejecting default server on this listener and keep both header validation settings.
- [Traefik](traefik.yml) uses the dynamic file provider and TLS routers. Configure a certificate for the wiki. The headers middleware clears 100 exact names. Other headers with those prefixes can still reach the wiki, so trust only the fields listed in `authResponseHeaders`.
- [Caddy](Caddyfile) needs version 2.11.2 or later. Keep the `route` block so Caddy clears incoming identity fields before copying RChat's response. The check must send the internal address as its Host.

Only the five browser paths in each example go directly to RChat on the wiki's host. Keep checks on RChat's private address. For services that can verify signed assertions, validate `X-RChat-Assertion` with the issuer's published keys and check the issuer, application ID and expiry. No preset sends email.

Run `bun scripts/forward_auth_examples.ts` from the repository root to regenerate the files and `bun test scripts/forward_auth_examples.test.ts` to check them. With a debug server build, Docker on Linux, curl and OpenSSL, run `bun scripts/identity/forward_auth.ts` to check sign-in, identity headers and sign-out over local TLS.

## Measure check latency

On an idle Linux host, build the server in release mode and run `RCHAT_SERVER=target/release/server bun scripts/identity/proxy_load.ts`. The script starts its own loopback site, signs in a test account and warms up the check before measuring 10,000 authenticated requests over five seconds. It includes local HTTP time and checks for a 99th percentile below 2 ms at 2,000 requests per second. The separate container run checks the TLS and proxy configuration.
