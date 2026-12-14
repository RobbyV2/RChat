# Encryption benches and harnesses

Run from the repository root, after `bun run build:wasm`. Each run prints `/proc/loadavg` next to its numbers.

## Benches

```sh
cargo bench -p rchat-e2ee --bench mls -- run --json "$HOME/rchat-load/e2ee-native.json"
cargo bench -p rchat-e2ee --bench mls -- batch --sizes 5000
cargo bench -p rchat-e2ee --bench mls -- fixtures "$HOME/rchat-load/e2ee-fixtures"
bun scripts/load/e2ee/bench_bun.ts "$HOME/rchat-load/e2ee-fixtures"
bun scripts/load/e2ee/bench_chrome.ts "$HOME/rchat-load/e2ee-fixtures"
```

`run` times each MLS step natively at 2, 50, 500 and 5,000 leaves (`--sizes` changes them) and prints sizes in bytes. `batch` times Add commits of 1, 10 and 50 and Remove commits of 1, 10, 50 and 100. `fixtures` writes the groups that `bench_bun.ts` and `bench_chrome.ts` replay with the wasm module in bun and in headless Chromium. `--json <file>` saves a run. `bench_chrome.ts` uses Chromium from `PLAYWRIGHT_BROWSERS_PATH` (default `~/.cache/ms-playwright`).

## Budget

```sh
bun scripts/load/e2ee/budget.ts "$HOME/rchat-load/e2ee-native.json"
```

It costs a day of a 5,000-leaf group at the default limits with the sizes of a `run` that includes 5,000 leaves, and exits 1 when a figure is over twice its expected value.

## Delivery service

```sh
TEST_POSTGRES_URL=postgres://postgres:pw@127.0.0.1:55411/postgres \
  cargo test -p rchat-server --lib api::e2ee::load_tests -- --ignored
```

It runs 200 concurrent joins into 200 DM groups and 50 concurrent committers and 20 racing resyncs in one group, on SQLite and, with `TEST_POSTGRES_URL`, on Postgres. It fails on any error other than a lost race.

## Interop

`bun scripts/load/e2ee/interop.ts` works one group with devices in the wasm module and the delivery service's native view, and prints `interop ok`.
