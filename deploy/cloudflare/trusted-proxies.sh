#!/bin/sh
# Print a complete setting only when both official address lists are valid.
set -eu
v4=$(curl --proto '=https' --fail --silent --show-error --max-time 15 https://www.cloudflare.com/ips-v4)
v6=$(curl --proto '=https' --fail --silent --show-error --max-time 15 https://www.cloudflare.com/ips-v6)
python3 - "$v4" "$v6" <<'PY'
import ipaddress
import sys

ranges = []
for version, data in zip((4, 6), sys.argv[1:]):
    if not data.strip():
        sys.exit(f"Empty IPv{version} list")
    for line in data.splitlines():
        network = ipaddress.ip_network(line.strip())
        if network.version != version or network.prefixlen == 0 or not network.is_global:
            sys.exit(f"Unexpected IPv{version} network: {network}")
        ranges.append(str(network))
print("TRUSTED_PROXIES=" + ",".join(ranges))
PY
