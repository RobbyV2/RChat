#!/usr/bin/env bash
# Run after building server and rchat-cli. Requires Bun with XML support,
# Bubblewrap, FFmpeg with libvpx and OpenSSL on Linux with user namespaces.
set -euo pipefail
server=$(realpath "${RCHAT_SERVER:-target/debug/server}")
cli=$(realpath "${RCHAT_CLI_BIN:-target/debug/rchat-cli}")
test -x "$server" && test -x "$cli" || {
  echo 'Set RCHAT_SERVER and RCHAT_CLI_BIN to the executables.' >&2
  exit 1
}
runner=$(realpath "$(dirname "$0")/publish_cli.ts")

# The CLI verifies ownership of every ancestor of its data directory.
# Bubblewrap gives this user a private root and a loopback-only network.
exec bwrap --unshare-all --as-pid-1 --die-with-parent --clearenv \
  --ro-bind /usr /usr --ro-bind /lib /lib --ro-bind-try /lib64 /lib64 \
  --dev /dev --proc /proc --tmpfs /tmp --dir /work --chdir /work \
  --ro-bind "$server" /server --ro-bind "$cli" /rchat-cli \
  --ro-bind "$(command -v bun)" /bun --ro-bind "$runner" /identity/publish_cli.ts \
  --ro-bind "$(dirname "$runner")/instance.ts" /identity/instance.ts \
  --ro-bind "$(dirname "$runner")/publish_services.ts" /identity/publish_services.ts \
  --setenv PATH /usr/bin --setenv HOME /work --setenv OPENSSL_CONF /dev/null \
  --setenv RCHAT_SERVER /server --setenv RCHAT_CLI_BIN /rchat-cli \
  /usr/bin/bash -eu -s <<'ISOLATED'
umask 077
for name in ca other; do
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1 \
    -subj "/CN=RChat publishing test $name" -addext basicConstraints=critical,CA:TRUE \
    -keyout "$name.key" -out "$name.pem"
done
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
  -subj '/CN=127.0.0.1' -keyout server.key -out server.csr
printf 'subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' > extensions
openssl x509 -req -in server.csr -days 1 -CA ca.pem -CAkey ca.key \
  -CAcreateserial -extfile extensions -out server.pem
# Two original, silent frames on the disposable filesystem.
ffmpeg -nostdin -v error -f lavfi -i color=c=teal:s=32x16:r=10:d=0.2 \
  -an -c:v libvpx -threads 1 -map_metadata -1 clip.webm
exec /bun --no-env-file /identity/publish_cli.ts
ISOLATED
