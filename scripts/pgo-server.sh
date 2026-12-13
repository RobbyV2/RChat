#!/usr/bin/env bash
# Opt-in Profile-Guided Optimization (PGO) build for the RChat server binary.
# Not used by default, in CI, or in release workflows.
#
# Usage:
#   bash scripts/pgo-server.sh [--profile <merged.profdata>] [--dry-run] [--help]
#
# Environment variables:
#   PGO_DIR       Directory for raw and merged profile data (default: <target>/pgo-data)
#   PGO_WORKLOAD  Optional shell command run against the instrumented server
#                 (receives SERVER_URL and SERVER_BIN in env)
#   PGO_TARGET    Optional Rust target triple passed to cargo --target
#   PGO_LTO       Optional LTO override for the final build (e.g. fat or thin)
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: bash scripts/pgo-server.sh [--profile <merged.profdata>] [--dry-run] [--help]

Builds an opt-in PGO-optimized `server` release binary:
  1. Compiles an instrumented server with -Cprofile-generate
  2. Exercises API hot paths (or runs $PGO_WORKLOAD) and flushes .profraw files
  3. Merges profiles with llvm-profdata
  4. Compiles the final release binary with -Cprofile-use

Options:
  --profile <path>  Skip instrumentation/training and build with an existing .profdata file
  --dry-run         Print the resolved commands without building
  -h, --help        Show this help text
EOF
}

PROFILE_IN=""
DRY_RUN=0

while [ "$#" -gt 0 ]; do
  case "$1" in
    --profile)
      [ "$#" -ge 2 ] || { echo "error: --profile requires a path" >&2; exit 2; }
      PROFILE_IN="$2"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
PGO_DIR="${PGO_DIR:-$TARGET_DIR/pgo-data}"
GEN_TARGET_DIR="$TARGET_DIR/pgo-gen"
RAW_DIR="$PGO_DIR/raw"
MERGED_PROFILE="${PROFILE_IN:-$PGO_DIR/merged.profdata}"

find_llvm_profdata() {
  if command -v llvm-profdata >/dev/null 2>&1; then
    command -v llvm-profdata
    return 0
  fi
  local sysroot host candidate
  sysroot="$(rustc --print sysroot 2>/dev/null || true)"
  host="$(rustc -vV 2>/dev/null | awk '/^host:/{print $2}')"
  candidate="$sysroot/lib/rustlib/$host/bin/llvm-profdata"
  if [ -x "$candidate" ]; then
    printf '%s\n' "$candidate"
    return 0
  fi
  return 1
}

CARGO_TARGET_ARGS=()
if [ -n "${PGO_TARGET:-}" ]; then
  CARGO_TARGET_ARGS=(--target "$PGO_TARGET")
fi

LTO_ARGS=()
if [ -n "${PGO_LTO:-}" ]; then
  LTO_ARGS=(--config "profile.release.lto=\"${PGO_LTO}\"")
fi

BASE_RUSTFLAGS="${RUSTFLAGS:-}"
GEN_RUSTFLAGS="${BASE_RUSTFLAGS:+$BASE_RUSTFLAGS }-Cprofile-generate=${RAW_DIR}"
USE_RUSTFLAGS="${BASE_RUSTFLAGS:+$BASE_RUSTFLAGS }-Cprofile-use=${MERGED_PROFILE} -Cllvm-args=-pgo-warn-missing-function"

if [ "$DRY_RUN" = 1 ]; then
  echo "PGO_DIR=$PGO_DIR"
  echo "MERGED_PROFILE=$MERGED_PROFILE"
  if [ -z "$PROFILE_IN" ]; then
    echo "STEP 1: CARGO_TARGET_DIR=$GEN_TARGET_DIR RUSTFLAGS=\"$GEN_RUSTFLAGS\" cargo build --release --bin server ${CARGO_TARGET_ARGS[*]}"
    echo "STEP 2: run training workload against instrumented server"
    echo "STEP 3: llvm-profdata merge -o \"$MERGED_PROFILE\" \"$RAW_DIR\""
  fi
  echo "STEP 4: RUSTFLAGS=\"$USE_RUSTFLAGS\" cargo build --release --bin server ${CARGO_TARGET_ARGS[*]} ${LTO_ARGS[*]}"
  exit 0
fi

if [ -z "$PROFILE_IN" ]; then
  LLVM_PROFDATA="$(find_llvm_profdata || true)"
  if [ -z "$LLVM_PROFDATA" ]; then
    echo "error: llvm-profdata not found. Install it with: rustup component add llvm-tools" >&2
    exit 1
  fi

  rm -rf "$RAW_DIR"
  mkdir -p "$RAW_DIR"

  echo "==> [PGO 1/4] Building instrumented server..."
  CARGO_TARGET_DIR="$GEN_TARGET_DIR" \
    RUSTFLAGS="$GEN_RUSTFLAGS" \
    cargo build --release --bin server "${CARGO_TARGET_ARGS[@]}"

  if [ -n "${PGO_TARGET:-}" ]; then
    INSTRUMENTED_BIN="$GEN_TARGET_DIR/$PGO_TARGET/release/server"
  else
    INSTRUMENTED_BIN="$GEN_TARGET_DIR/release/server"
  fi

  echo "==> [PGO 2/4] Running training workload..."
  WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/rchat-pgo.XXXXXX")"
  SERVER_PID=""
  cleanup() {
    if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
      kill -TERM "$SERVER_PID" 2>/dev/null || true
      wait "$SERVER_PID" 2>/dev/null || true
    fi
    rm -rf "$WORK_DIR"
  }
  trap cleanup EXIT

  PORT="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
  SERVER_URL="http://127.0.0.1:${PORT}"

  APP_MODE=api-only \
  SERVER_PORT="$PORT" \
  DATABASE_URL="$WORK_DIR/pgo.db" \
  UPLOAD_DIR="$WORK_DIR/uploads" \
  LLVM_PROFILE_FILE="$RAW_DIR/rchat-%p-%m.profraw" \
    "$INSTRUMENTED_BIN" >"$WORK_DIR/server.log" 2>&1 &
  SERVER_PID=$!

  READY=0
  for _ in $(seq 60); do
    if curl -sf "${SERVER_URL}/api/ready" >/dev/null 2>&1; then
      READY=1
      break
    fi
    sleep 0.5
  done
  if [ "$READY" != 1 ]; then
    echo "error: instrumented server did not become ready" >&2
    cat "$WORK_DIR/server.log" >&2 || true
    exit 1
  fi

  if [ -n "${PGO_WORKLOAD:-}" ]; then
    SERVER_URL="$SERVER_URL" SERVER_BIN="$INSTRUMENTED_BIN" bash -c "$PGO_WORKLOAD"
  else
    # Default lightweight HTTP training loop over hot unauthenticated and setup endpoints.
    for _ in $(seq 1 40); do
      curl -sf "${SERVER_URL}/api/health" >/dev/null
      curl -sf "${SERVER_URL}/api/ready" >/dev/null
      curl -sf "${SERVER_URL}/api/config" >/dev/null || true
      curl -sf "${SERVER_URL}/api/settings/public" >/dev/null || true
    done
  fi

  # Graceful SIGTERM ensures LLVM flushes .profraw files to $RAW_DIR.
  kill -TERM "$SERVER_PID"
  wait "$SERVER_PID" || true
  SERVER_PID=""

  if ! compgen -G "$RAW_DIR/*.profraw" >/dev/null; then
    echo "error: no .profraw files were generated in $RAW_DIR" >&2
    exit 1
  fi

  echo "==> [PGO 3/4] Merging profile data..."
  "$LLVM_PROFDATA" merge -o "$MERGED_PROFILE" "$RAW_DIR"/*.profraw
else
  [ -f "$MERGED_PROFILE" ] || { echo "error: profile not found: $MERGED_PROFILE" >&2; exit 1; }
fi

echo "==> [PGO 4/4] Building PGO-optimized server..."
RUSTFLAGS="$USE_RUSTFLAGS" \
  cargo build --release --bin server "${CARGO_TARGET_ARGS[@]}" "${LTO_ARGS[@]}"

if [ -n "${PGO_TARGET:-}" ]; then
  echo "PGO-optimized server ready: $TARGET_DIR/$PGO_TARGET/release/server"
else
  echo "PGO-optimized server ready: $TARGET_DIR/release/server"
fi
