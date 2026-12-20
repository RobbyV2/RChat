# HAProxy with PROXY protocol v2

Use [haproxy.cfg](haproxy.cfg) with a private RChat listener. Update the server address, health check host and frontend bind. Terminate HTTPS on the frontend for public use. Run `haproxy -c -f haproxy.cfg` before reloading.

Set `PROXY_PROTOCOL=required`, `PROXY_PROTOCOL_PEERS=10.0.0.10` (replace this with HAProxy's exact backend address), `CLIENT_IP_HEADER=proxy-protocol` and `PUBLIC_URL=https://chat.example.com`. Restrict access to that listener to HAProxy. Its connections, including readiness checks, start with a PROXY header. Point ordinary HTTP probes at the frontend. The declared client address never grants permission to set additional headers.

The frontend sends all public paths to RChat, including WebSocket upgrades, and denies the instance's private paths. The example permits 500 requests per ten seconds per source address. Adjust this before serving large shared networks. Check that the admin Network check shows your client address, HAProxy as the peer and `proxy-protocol` as the source.
