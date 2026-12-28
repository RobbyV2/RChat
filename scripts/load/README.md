# Load harness

Run from the repository root.

## Local delivery and restart check

On Linux with Bun, `ss` and a built `target/debug/server`, run the following checks separately.
The first uses SQLite. The second needs the local Docker socket and an already cached
`postgres:16-alpine` image. Pass `--server PATH` to test a different server binary.

```sh
bun scripts/load/local.ts
bun scripts/load/local.ts --db postgres
```

Each command starts a fresh API server on an ephemeral IPv4 loopback port. The test supplies
its own database and ignores `BASE`, `WS_BASE` and `DATABASE_URL`. PostgreSQL uses a private
Unix socket in a container with networking disabled. The test removes its temporary state on exit.

The server grows from one account to 4, 12, 24 and 48. In each stage every user opens a
WebSocket and posts eight messages while reading history, checking unreads, marking messages
read and looking up members or their profile. A successful run checks 712 posts, 24,328
individual deliveries and 712 private read updates. It checks the complete ordered history
and each read position again after restarting RChat. A missing, duplicate or misdirected
message, a failed request or a failed restart makes the command exit unsuccessfully.

The `metrics` lines report p50, p95, p99 and maximum latency in milliseconds. Delivery starts
at the message POST and ends when each socket receives its copy. The rates cover the mixed
workload and exclude setup and verification. Proof of work is off and the general rate limit
is raised for these short bursts. The larger load scripts below use a separate seeded site.

## Postgres and the server

```sh
docker run -d --name rchat-load-pg -e POSTGRES_PASSWORD=pw -p 127.0.0.1:55411:5432 postgres:16-alpine \
  -c shared_preload_libraries=pg_stat_statements -c shared_buffers=1GB
until docker exec rchat-load-pg pg_isready -U postgres -h 127.0.0.1; do sleep 1; done
docker exec rchat-load-pg psql -U postgres -c 'CREATE EXTENSION pg_stat_statements'
cargo build --release --bin server
DATABASE_URL=postgres://postgres:pw@127.0.0.1:55411/postgres SERVER_PORT=3411 PORT=3412 \
  APP_MODE=api-only TRUST_PROXY=true RATE_LIMIT_PER_SECOND=1000 RATE_LIMIT_BURST=100000 \
  MESSAGE_SEARCH_PER_MINUTE=1000 target/release/server &
export SERVER_PID=$!
```

For `client.ts`, start the server with `APP_MODE=full` instead, and the web app on `PORT`:

```sh
bun run build
PORT=3412 HOST=127.0.0.1 bun run start &
```

## Seed

The password must be `load-pass-1`. Register `admin` first, then `pwref`.

```sh
for u in admin pwref; do
  curl -s -H 'Content-Type: application/json' http://127.0.0.1:3411/api/v1/auth/register \
    -d "{\"username\":\"$u\",\"password\":\"load-pass-1\",\"avatar_kind\":\"identicon\"}" >/dev/null
done
docker exec -i rchat-load-pg psql -U postgres < scripts/load/seed.sql
```

The last row shows users 5002, servers 201, messages 1000002 and wrong_counts 0.

## Scripts

```sh
mkdir -p "$HOME/rchat-load"
export BASE=http://127.0.0.1:3411 PG_CONTAINER=rchat-load-pg OUT="$HOME/rchat-load/results.txt"
bun scripts/load/run.ts
PHASES=storm,presence,send bun scripts/load/run.ts
bun scripts/load/join.ts
bun scripts/load/count.ts
bun scripts/load/perms.ts
bun scripts/load/mem.ts
bun scripts/load/client.ts
bun scripts/load/automations.ts
```

Run `mem.ts` against a freshly started server. `PHASES` with `presence` or `send` must have `storm` before them.

| Variable                   | Used by                        | Meaning                                                                                                                                                                      |
| -------------------------- | ------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `BASE`                     | all                            | Server address. Required.                                                                                                                                                    |
| `WS_BASE`                  | all                            | WebSocket address of the sockets. Default: `BASE` with `/api/v1/ws`. Set it to another copy for cross-copy delivery (sends and the presence phase's new users go to `BASE`). |
| `SERVER_PID`               | all                            | Server process, for its CPU and RSS. Required by `mem.ts`.                                                                                                                   |
| `PG_CONTAINER`             | `count.ts`, `perms.ts`         | Postgres container with `pg_stat_statements`. Required there.                                                                                                                |
| `OUT`                      | all                            | File the results are appended to. `client.ts` also saves screenshots next to it.                                                                                             |
| `PHASES`                   | `run.ts`                       | Comma list of `login`, `ready`, `storm`, `presence`, `send`, `members`, `search`, `unreads`. Default: all.                                                                   |
| `CONC`                     | `join.ts`                      | Concurrent joins. Default 200.                                                                                                                                               |
| `SOCKETS`                  | `run.ts`, `perms.ts`, `mem.ts` | Sockets to open. Default 1000.                                                                                                                                               |
| `FROM`                     | `mem.ts`                       | First user number. Default 2000 (light users); 1000 for users in 200 servers.                                                                                                |
| `VIEW`                     | `mem.ts`                       | Server the sockets view. Default none.                                                                                                                                       |
| `HOLD`                     | `mem.ts`                       | Seconds to keep the sockets open after measuring. Default 0.                                                                                                                 |
| `PLAYWRIGHT_BROWSERS_PATH` | `client.ts`                    | Where Chromium is. Default `~/.cache/ms-playwright`.                                                                                                                         |
| `FED_KEYS_PORT`            | `fed.ts`                       | Port its key server listens on. Required there.                                                                                                                              |
| `FED_KEYS_HOST`            | `fed.ts`                       | Address its key server listens on. Default `127.0.0.1`.                                                                                                                      |
| `FED_AUD`                  | `fed.ts`                       | The target's own origin, as its `PUBLIC_URL` says. Default: `BASE`.                                                                                                          |
| `FED_SUFFIX`               | `fed.ts`                       | Domain of the simulated hosts, ending in `.test`, `.example`, `.invalid` or `.localhost`. Default `load.test`.                                                               |
| `FED_ALLOW_REMOTE`         | `fed.ts`                       | Set to `1` to allow a `BASE` that is not a loopback or private address.                                                                                                      |
| `FED_HOSTS`                | `fed.ts`                       | Honest hosts. Default 10.                                                                                                                                                    |
| `FED_RATE`                 | `fed.ts`                       | Honest calls a second. Default 500.                                                                                                                                          |
| `FED_SECONDS`              | `fed.ts`                       | Length of the run. Default 60.                                                                                                                                               |
| `FED_MINTED`               | `fed.ts`                       | Minted hosts saying Hello, a minute. Default 600.                                                                                                                            |
| `FED_NETWORKS`             | `fed.ts`                       | Source networks of the minted hosts. Default 120.                                                                                                                            |
| `FED_STAMPED`              | `fed.ts`                       | Minted Hellos with a stamp, a minute. Default 10.                                                                                                                            |
| `FED_NEIGHBOUR`            | `fed.ts`                       | Calls a second from a host on the `pressed` host's network. Default 50.                                                                                                      |
| `FED_STAMP_WORK`           | `fed.ts`                       | Work of a stamp the target did not size. Default 2000000.                                                                                                                    |

## Proof of work

Start the server with `FEATURE_POW=on` and `TRUST_PROXY=true`, then run `bun scripts/load/trust.ts`. Each client solves a challenge, trades it for a token and makes gated reads. With `FEATURE_POW=off` the same reads run without tokens. For several copies, start them on one Postgres with one `REDIS_URL` and list them in `BASES`. The script samples up to 50 tokens after the copies flush their counts.

The default read measures the gate with minimal handler work. A guest pays one unit, then `/api/v1/report_forms` returns 401 because it requires a signed-in account. Use `READ=/api/v1/push/config` for a guest read that returns 200 and queries the database. Keep the sum of all copies' `DATABASE_MAX_CONNECTIONS` within the Postgres connection budget, leaving room for other clients. For example, four copies can each use 16 connections on a Postgres installation with 97 available.

| Variable    | Meaning                                                                    |
| ----------- | -------------------------------------------------------------------------- |
| `CLIENTS`   | Clients, each with its own address and token. Default 2000.                |
| `REQUESTS`  | Gated reads per client. Set to 0 to time redemption alone. Default 100.    |
| `FROM`      | First client address number for this process. Default 1.                   |
| `REDEEM_AT` | Start redeeming prepared solutions at this Unix timestamp in milliseconds. |
| `CONC`      | Requests in flight. Default 200.                                           |
| `READ`      | Path of the gated read. Default `/api/v1/report_forms`.                    |
| `BASES`     | Comma list of copies. Default: `BASE`.                                     |
| `BUDGET`    | Units of a guest token, as `POW_GUEST_BUDGET` sets it. Default 3000.       |

To measure the token endpoint separately from the solver, give several processes the same start time and non-overlapping address ranges. Use a short puzzle on an isolated server, for example `POW_WORK=4096`. Allow enough time to solve the puzzles before the start, within the lifetime of a challenge. Each process exits with an error if it misses the start or a challenge is refused.

```sh
export CLIENTS=1000 REQUESTS=0 REDEEM_AT=$(($(date +%s) * 1000 + 20000))
for first in 1 1001 2001 3001; do
  FROM=$first bun scripts/load/trust.ts &
done
wait
```

Divide the total successful redemptions by the time from the common start to the latest token window end across all processes. Check the reported refusals and server errors alongside the rate.

## Replica visibility

Set `DATABASE_URL` and `REPLICA_URL` to the benchmark primary and its streaming replica, then run `bun scripts/load/replica.ts`. Set `SAMPLES` for the number of writes (default 100). It writes to a scratch table and reports first-read misses and visibility latency. Run it again during `PHASES=storm,send` to measure replication under load.

## Instance protocol

`fed.ts` signs calls as simulated instances `h0` to `h9`, `pressed`, `neighbour`, `new` and minted
hosts under `FED_SUFFIX`, and serves their keys at `/.well-known/jwks.json` on `FED_KEYS_PORT`. The
target must resolve those hosts to that port, trust `X-Forwarded-For`, and have `BASE` reach its
`/fed/` routes. It exits 1 when an honest call is refused or a forged or stale one is taken.

```sh
FED_KEYS_PORT=3480 FED_AUD=https://target.example bun scripts/load/fed.ts
```

## Upgrade check

```sh
bun scripts/load/upgrade.ts --old <old server binary> --new target/debug/server --db sqlite \
  --check "$HOME/rchat-load/check.sql"
bun scripts/load/upgrade.ts --old <old server binary> --new target/debug/server --db postgres \
  --pg-url postgres://postgres:pw@127.0.0.1:55411/postgres --check "$HOME/rchat-load/check.sql"
```

For a rolling PostgreSQL upgrade, add `--rolling` to the second command. The harness disables
statement caching on the old process, runs the new binary's `db migrate` while the old copy serves
requests, then checks that each copy can read messages sent through the other. It also registers
an account through the old copy and opens that account on the new one. Both modes restart the new
server and check the original accounts and messages. SQLite runs with one process at a time.

With `--wait <seconds>` the check runs while the new build is up, every second until every row is true
or the time is over. Use it for indexes that Postgres builds after the start.

Statements in the check file end with `;` at the end of a line, optionally followed by a `--` comment.
More than one statement per line is rejected. Each must return at least one row, and the first column
of every row must be true.

## Automation load

Use a disposable instance. Messages stay in the database. The script deletes each rule and
role it creates, including after failed setup, and exits unsuccessfully if cleanup fails.
The seeded owner is `u00000`. The default senders are `u01000` through `u01199`.

For the queue run, set `AUTOMATION_RUNS_PER_MINUTE=100000` on the test servers so the
per-rule limit covers the burst. Start both on one Postgres and one Redis or Valkey, with
`PEERJS_BUILTIN=false`. Set `BASE` to the first address and list both in `BASES`. The
throughput calculation starts at the first send and ends when every rule has recorded
the expected count. The per-copy number is the average over the listed copies. The script
also checks the outcomes still available in the run history.

```sh
BASES="$BASE,http://127.0.0.1:3413" bun scripts/load/automations.ts
AUTOMATION_PHASE=guards bun scripts/load/automations.ts
AUTOMATION_PHASE=press bun scripts/load/automations.ts
docker exec -i rchat-load-pg psql -U postgres < scripts/load/waiting.sql
AUTOMATION_PHASE=waiting bun scripts/load/automations.ts
cargo run --locked --release -p rchat-automation --example guards
```

The guard run compares the same traffic before and after enabling 25 rules. A blocked
probe on each copy confirms that the rules are active. The panel run presses one role
button. The waiting-list run follows the cursor to the end and checks for 10,000 distinct
pending members. Apply the waiting-list seed once after the normal seed.

Choose `queue` (default), `guards`, `press` or `waiting` with `AUTOMATION_PHASE`.
Set `AUTOMATION_SERVER` and `AUTOMATION_USER` for the server and owner number.
`AUTOMATION_MESSAGES` sets the number of sends or presses. `AUTOMATION_SENDERS` sets
the number of accounts. `AUTOMATION_CONC` bounds in-flight requests, `AUTOMATION_RATE`
sets requests per second (0 for a burst), `AUTOMATION_AUTOMATIONS` sets the number of
message rules for the queue and `AUTOMATION_TIMEOUT` sets the queue or panel wait in ms.

### Measurements

Local Postgres 16, loopback, optimized server without link-time optimization, proof of
work off, 5,000 members and one channel without prior history. The waiting-list fixture
added another 10,000 members. The two-copy run shared Valkey 8. Other builds were running.
The last column gives the one, five and fifteen minute load averages.

| Work                                   | Result                                                   | Load              |
| -------------------------------------- | -------------------------------------------------------- | ----------------- |
| 1,000 messages, no guards              | 1,000/s issued, 457/s completed, p99 1,258 ms            | 11.04 14.49 14.91 |
| 1,000 messages, 25 guards              | 1,000/s issued, 369/s completed, p99 1,749 ms, up 491 ms | 12.15 14.66 14.96 |
| 500 presses, 200 accounts              | 500/s issued, 175/s completed, p99 1,963 ms              | 12.32 14.61 14.94 |
| 10,000 pending members, 200 pages      | p50 68.6 ms, p99 106.2 ms per page                       | 11.30 14.27 14.82 |
| 1,000 queue jobs, two copies           | 8.42 s to drain, 118.7 jobs/s, average 59.4 per copy     | 11.19 14.20 14.80 |
| 25 guards, 5,000 keywords, 50 patterns | slowest accepted full scan p99 458 µs                    | 13.63 10.36 12.24 |

The requests all succeeded. Each paced burst lasted one second, with responses still
arriving afterward. The p99 difference includes queueing and database work. The separate
scan benchmark timed 480 scans per pattern family over the 4,000-character corpus.
Four families passed at save time. The word-boundary family exceeded the calibrated
300 µs budget and was rejected.

## Encryption

The encryption benches, the budget and the delivery service load are in `scripts/load/e2ee/README.md`.

## Crypto module

```sh
bun scripts/load/crypto/bench.ts 1000 --json "$HOME/rchat-load/crypto.json"
```

Run this after `bun run build:wasm`. It times signature, key exchange and sealing operations in the WebAssembly and JavaScript builds. It also checks a signed P2P batch event by event and through the Rust room engine. One fifth of the events are control events.
