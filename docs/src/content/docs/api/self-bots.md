---
title: Automate your account
description: Use a personal token and proof of work to call RChat from a script.
sidebar:
  order: 2
---

You can run a script, sometimes called a self-bot, on your own RChat account. It follows the same channel permissions, slow modes and rate limits as the app. Give each script its own personal token so you can turn it off independently.

The [Python and Rust client library](/docs/api/client-library/) handles proof of work, retries and reconnects for scripts built from the RChat source.

## Make a token

Open **Settings → Security → Personal tokens → Create a token**. Name the script, choose an expiry, select its permissions and limit it to the servers it needs. For the examples below, choose read access and the `account` permission for `GET /api/v1/me`. The API console's **Make a token for this** button can select permissions for a request.

Save the secret when it appears. Use a secret manager or an owner-only file. Keep it out of source control, command history and logs. In the same settings section, rotate a token to replace its secret or revoke it to stop the script. A new proof of work cannot restore a revoked permission.

## Read your profile

The personal token identifies the account. A separate trust token pays for requests on instances with [proof of work](/docs/run/proof-of-work/). Use both with the same instance and personal token. To check whether you need a trust token, call `GET /api/v1/pow/status` with the bearer token. Look for `needs.general`. The endpoint returns 404 when the feature is off.

### curl

Build the helper from the repository with `cargo build --release -p rchat-pow --features cli --bin rchat-pow`. Set `RCHAT_URL` to your instance's HTTPS origin without a trailing slash and load `RCHAT_TOKEN` from your secret manager. The following example assumes proof of work is on. It sends the secrets to the tools over standard input.

```sh
RCHAT_TRUST=$(printf '%s' "$RCHAT_TOKEN" |
  target/release/rchat-pow token "$RCHAT_URL" --session-stdin --show-secret) || exit 1
printf 'Authorization: Bearer %s\nX-Trust-Token: %s\n' "$RCHAT_TOKEN" "$RCHAT_TRUST" |
  curl --fail-with-body --header @- "$RCHAT_URL/api/v1/me"
```

If the instance needs no proof, omit the helper and send just the authorization header. The API console's **Copy as curl** uses the same variable names.

### JavaScript

Run this module from the repository root with Node or Bun. Both examples read `RCHAT_URL` and `RCHAT_TOKEN` from the environment. Keep the returned trust token in memory for later calls.

```js
import { trust } from './scripts/pow/solve.mjs'

const { RCHAT_URL: base, RCHAT_TOKEN: account } = process.env
const { token } = await trust(base, account)
const response = await fetch(base + '/api/v1/me', {
  redirect: 'error',
  headers: { Authorization: 'Bearer ' + account, 'X-Trust-Token': token },
})
if (!response.ok) throw Error('Profile returned HTTP ' + response.status)
console.log((await response.json()).username)
```

### Python

The Python helper uses the standard library. Start Python from the repository root. This example requests a general challenge, exchanges its answer for a token and reads the profile over the same connection.

```python
import http.client
import json
import os
from urllib.parse import urlsplit
from scripts.pow.solve import solve, wire

site = urlsplit(os.environ["RCHAT_URL"])
if site.scheme != "https" or not site.hostname:
    raise ValueError("Use an HTTPS instance")
conn = http.client.HTTPSConnection(site.hostname, site.port, timeout=30)
headers = {"Authorization": "Bearer " + os.environ["RCHAT_TOKEN"],
           "Content-Type": "application/json"}

def call(method, path, data=None):
    body = None if data is None else json.dumps(data)
    conn.request(method, "/api/v1/" + path, body, headers)
    response = conn.getresponse()
    result = response.read()
    if response.status != 200:
        raise RuntimeError(f"{path} returned HTTP {response.status}")
    return json.loads(result)

puzzle = call("POST", "pow/challenge", {"class": "general"})
answer = solve(puzzle["challenge"], puzzle["k"], int(puzzle["target"]))
grant = call("POST", "pow/token", {"challenge": puzzle["challenge"],
                                   "nonces": wire(answer)})
headers["X-Trust-Token"] = grant["token"]
print(call("GET", "me")["username"])
conn.close()
```

## Reuse and renew the proof

An account normally gets 30,000 units for twelve hours. A read usually costs one unit, a write two and a search five. The operator can change those amounts. Keep using the token until it approaches expiry or spends its budget.

- `X-Trust-Remaining` shows the remaining units. On `X-Trust-Renew: 1`, get another token for subsequent calls. The request already succeeded if its status was successful.
- On HTTP 429 with `X-Trust-Required: general`, obtain a new proof and retry once. If the value includes `level=N`, pass that number as `min_work` in the challenge request. Sign-in uses a separate `signin` proof with the username.
- For a rate limit without a proof request, follow `Retry-After`. Solving again cannot raise a rate limit. See [Limits and errors](/docs/api/limits-and-errors/).

## Listen for updates

Select `realtime` and the permissions for the events you want. Open `wss://chat.example.com/api/v1/ws` on your instance and send the following first frame within ten seconds. Omit `trust` when proof is off.

```json
{ "type": "auth", "token": "<personal token>", "trust": "<trust token>" }
```

Opening the socket normally costs five units, then one unit every five minutes. When you receive `{"type":"trust_low"}`, obtain a new general token and send `{"type":"trust","trust":"<new trust token>"}` on that socket. If it closes with 4029, renew before reconnecting. Respect the delay in a `reconnect` frame.
