#!/usr/bin/env bash
# Runs the web unit tests (apps/web) with the test files, and the tests in each file, in a random
# order, so a test that needs what another one left behind fails here and not later in CI.
# When they fail it prints the seed. SEED=<number> runs that order again. SHARD=k/n selects
# 1-based shard k of n (sorted deterministically by path). Arguments go to `bun test`.
set -euo pipefail

cd "$(dirname "$0")/../apps/web"
seed=${SEED:-$(od -An -N4 -tu4 /dev/urandom | tr -d ' ')}
targets=(app)
if [ -n "${SHARD:-}" ]; then
  if [[ ! "$SHARD" =~ ^([1-9][0-9]*)/([1-9][0-9]*)$ ]]; then
    echo "Invalid SHARD '$SHARD' (expected k/n, e.g. 1/4)" >&2
    exit 2
  fi
  shard_idx=${BASH_REMATCH[1]}
  shard_total=${BASH_REMATCH[2]}
  if [ "$shard_idx" -gt "$shard_total" ]; then
    echo "Invalid SHARD '$SHARD': shard index exceeds total" >&2
    exit 2
  fi
  targets=()
  idx=0
  # Bun treats paths without ./ as substring filters, so a .ts filter can also run .tsx.
  while IFS= read -r file; do
    if (( idx % shard_total == shard_idx - 1 )); then
      targets+=("$file")
    fi
    idx=$((idx + 1))
  done < <(find ./app -type f \( -name '*.test.ts' -o -name '*.test.tsx' \) | LC_ALL=C sort)
  if (( ${#targets[@]} == 0 )); then
    exit 0
  fi
fi
if ! bun test "${targets[@]}" --randomize --seed="$seed" "$@"; then
  prefix=""
  if [ -n "${SHARD:-}" ]; then prefix="SHARD=$SHARD "; fi
  again="${prefix}SEED=$seed bun run test:ui"
  echo "Web tests failed in the order of seed $seed. Run the same order again: $again" >&2
  if [ "${GITHUB_ACTIONS:-}" = true ]; then
    echo "::error title=Web tests failed (seed $seed)::Run the same order again: $again"
  fi
  exit 1
fi
