#!/usr/bin/env bash
# Run against an existing server binary on Linux. Requires user namespaces,
# util-linux, iproute2, OpenSSL and Bun. No DNS or network access is needed.
set -euo pipefail
umask 077
server=$(realpath "${RCHAT_SERVER:-target/debug/server}")
test -x "$server" || { echo 'Set RCHAT_SERVER to the server binary' >&2; exit 1; }
runner=$(realpath "$(dirname "$0")/federation.ts")
work=$(mktemp -d /tmp/rchat-federation.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT
cd "$work"

# Only the new namespace has these addresses and host entries. Test the real
# public-address and TLS checks on an interface with no route to another host.
env -i PATH="$PATH" HOME="$PWD" RCHAT_SERVER="$server" \
  unshare --user --map-root-user --net --mount --propagation private --pid --fork --kill-child \
  bash -eu -s -- "$runner" <<'ISOLATED'
ip link set lo up
ip addr add 198.20.0.17/32 dev lo
ip addr add 198.20.0.18/32 dev lo
printf '%s\n' '127.0.0.1 localhost' '198.20.0.17 garden.test' '198.20.0.18 orchard.test' > hosts
mount --bind hosts /etc/hosts
printf 'hosts: files\n' > nsswitch.conf
mount --bind nsswitch.conf /etc/nsswitch.conf

openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1 \
  -subj '/CN=RChat test CA' -addext basicConstraints=critical,CA:TRUE \
  -keyout ca.key -out ca.pem
for host in garden.test orchard.test; do
  mkdir "$host"
  openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -subj "/CN=$host" -keyout "$host/key.pem" -out "$host/request.pem"
  printf 'subjectAltName=DNS:%s\nbasicConstraints=CA:FALSE\n' "$host" > extensions
  openssl x509 -req -in "$host/request.pem" -days 1 -CA ca.pem -CAkey ca.key \
    -CAcreateserial -extfile extensions -out "$host/cert.pem"
done
export NODE_EXTRA_CA_CERTS="$PWD/ca.pem"
exec bun --no-env-file "$1"
ISOLATED
