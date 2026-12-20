#!/bin/sh
set -e

single_port=off
if [ "${RCHAT_SINGLE_PORT:-}" = 1 ] || [ "${RCHAT_SINGLE_PORT:-}" = true ] || [ "${RCHAT_SINGLE_PORT:-}" = on ] || [ "${RCHAT_SINGLE_PORT:-}" = yes ] || [ "${1:-}" = single-port ]; then
    single_port=on
    # Check the same source the server will use. A mounted secret need not end
    # in a newline, and stays in the file instead of entering the environment.
    address=${DATABASE_URL:-}
    if [ -z "$address" ] && [ -f "${DATABASE_URL_FILE:-}" ]; then
        read -r address < "$DATABASE_URL_FILE" || :
    fi
    case "$address" in
        postgres://* | postgresql://*) ;;
        *)
            echo "A single-port deployment requires a PostgreSQL DATABASE_URL or DATABASE_URL_FILE." >&2
            exit 1
            ;;
    esac
    unset address
    export PGSSLMODE="${PGSSLMODE:-require}"
    if [ "${1:-}" = single-port ]; then shift; fi
fi

# A release job may run before the platform assigns a web port.
if [ "${1:-}" = migrate ]; then
    shift
    exec ./server db migrate "$@"
fi

if [ "$single_port" = on ]; then
    case "${PORT:-}" in
        '' | 0* | *[!0-9]* | ??????*) echo "Expected a numeric web port in PORT." >&2; exit 1 ;;
    esac
    if [ "$PORT" -gt 65535 ]; then
        echo "PORT must be between 1 and 65535." >&2
        exit 1
    fi

    export SERVER_PORT="$PORT" HOST=0.0.0.0 FRONTEND_HOST=127.0.0.1
    if [ "$SERVER_PORT" = 3001 ]; then export PORT=3002; else export PORT=3001; fi
    if [ -z "${PUBLIC_URL:-}" ] && [ -n "${RCHAT_PLATFORM_DOMAIN:-}" ]; then
        export PUBLIC_URL="https://$RCHAT_PLATFORM_DOMAIN"
    fi
    export AUTH_REGISTRATION="${AUTH_REGISTRATION:-closed}"
fi

# Docker starts each probe with the original environment. Resolve the port above
# for both the probe and the server, including when PORT belongs to the platform.
if [ "${1:-}" = healthcheck ]; then
    if [ -n "${TLS_CERT_FILE:-}" ]; then
        exec curl -kfs "https://localhost:${SERVER_PORT:-3000}/api/health" > /dev/null
    fi
    exec curl -fs "http://localhost:${SERVER_PORT:-3000}/api/health" > /dev/null
fi

export HOSTNAME="${FRONTEND_HOST:-127.0.0.1}"

database=${DATABASE_URL:-}
if [ -z "$database" ] && [ "${DATABASE_URL_FILE:-}" = /etc/rchat-database ]; then
    database=/data/rchat.db
fi
case "$database" in
    postgres:* | postgresql:* | "") ;;
    *)
        data=$(dirname "${database#sqlite:}")
        if [ -d "$data" ] && [ ! -w "$data" ]; then
            echo "$data is not writable by user $(id -u). Volumes made by images before 0.3.0 belong to root; fix once with: docker run --rm -u 0 -v <volume>:$data --entrypoint chown <image> -R 10001:10001 $data" >&2
            exit 1
        fi
        ;;
esac

peer() {
    cd /app/peer && bun server.mjs
}

bridge() {
    cd /app/bridge && bun main.js
}

if [ "$1" = "bridge" ]; then
    bridge &
    BRIDGE_PID=$!
    trap 'kill $BRIDGE_PID 2>/dev/null; exit 0' TERM INT
    wait $BRIDGE_PID
    exit
fi

if [ "$1" = "peer" ]; then
    peer &
    PEER_PID=$!
    trap 'kill $PEER_PID 2>/dev/null; exit 0' TERM INT
    wait $PEER_PID
    exit
fi

roles=$(printf '%s' "${RCHAT_ROLES:-}" | tr -d ' ' | tr '[:upper:]' '[:lower:]')
case ",$roles," in
    ,,)
        single=on
        if [ "${APP_MODE:-}" = "api-only" ]; then web=off; else web=on; fi
        ;;
    *,all,*) single=on web=on ;;
    *,web,*) single=off web=on ;;
    *) single=off web=off ;;
esac
# The server answers /peerjs itself. The separate PeerJS server runs next to it only when
# RCHAT_PEERJS says so, or when the settings of a single process ask for it (PEERJS_BUILTIN
# off, or PEERJS_PORT, PUBLIC_PEERJS_URL or the web build's NEXT_PUBLIC_PEERJS_* set).
with_peer=off
case "${RCHAT_PEERJS:-}" in
    1 | true | on | yes) with_peer=on ;;
    "")
        if [ "$single" = on ] && (cd /app/peer && bun server.mjs --wanted); then
            with_peer=on
        fi
        ;;
    *) ;;
esac

# The bridge runs next to a single process that also answers /peerjs, with a secret the two
# share: the one set, or one made for this start.
with_bridge=off
case "${BRIDGE_ENABLED:-}" in
    1 | true | on | yes)
        if [ "$single" = on ] && [ "$with_peer" = off ]; then
            with_bridge=on
        fi
        ;;
    *) ;;
esac
if [ "$with_bridge" = on ] && [ -z "${BRIDGE_SECRET:-}" ] && [ -z "${BRIDGE_SECRET_FILE:-}" ]; then
    BRIDGE_SECRET=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
    export BRIDGE_SECRET
fi

if [ "$with_peer" = off ] && [ "$web" = off ] && [ "$with_bridge" = off ]; then
    exec ./server
fi

set --
if [ "$with_peer" = on ]; then
    peer &
    set -- "$@" "$!"
fi
if [ "$web" = on ]; then
    bun server.js &
    set -- "$@" "$!"
    sleep 1
fi
if [ "$with_bridge" = on ]; then
    bridge &
    set -- "$@" "$!"
fi
./server &
SERVER_PID=$!
trap 'kill -TERM $SERVER_PID 2>/dev/null' TERM INT
status=0
wait $SERVER_PID || status=$?
while kill -0 $SERVER_PID 2>/dev/null; do
    status=0
    wait $SERVER_PID || status=$?
done
kill "$@" 2>/dev/null || true
exit $status
