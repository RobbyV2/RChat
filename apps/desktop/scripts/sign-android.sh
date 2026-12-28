#!/usr/bin/env bash
# The same certificate signs every weekly and tagged Android release.
set -euo pipefail
umask 077

: "${ANDROID_KEYSTORE:?Missing Android release keystore}"
: "${ANDROID_KEYSTORE_PASSWORD:?Missing Android keystore password}"
: "${ANDROID_KEY_ALIAS:?Missing Android release key alias}"
: "${ANDROID_CERT_SHA256:?Missing Android certificate fingerprint}"
export ANDROID_KEY_PASSWORD="${ANDROID_KEY_PASSWORD:-$ANDROID_KEYSTORE_PASSWORD}"

work=$(mktemp -d "${RUNNER_TEMP:-/tmp}/rchat-sign.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
ks="$work/release.p12"
printf '%s' "$ANDROID_KEYSTORE" | base64 --decode > "$ks"
unset ANDROID_KEYSTORE
store=(-keystore "$ks" -storepass:env ANDROID_KEYSTORE_PASSWORD)
keytool -exportcert "${store[@]}" -alias "$ANDROID_KEY_ALIAS" > "$work/expected.der"
cert=$(sha256sum "$work/expected.der" | cut -d ' ' -f 1)
if [[ "$cert" != "$ANDROID_CERT_SHA256" ]]; then
  echo 'Android signing certificate changed. Restore the original release keystore.' >&2
  exit 1
fi
echo "Android signing certificate SHA-256 $cert"
if [[ $# == 1 && $1 == --check ]]; then
  # Exporting a certificate alone does not exercise the private key or its password.
  keytool -certreq "${store[@]}" -alias "$ANDROID_KEY_ALIAS" -keypass:env ANDROID_KEY_PASSWORD >/dev/null
  exit 0
fi

if [[ $# != 2 || ! ${VERSION:-} =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[A-Za-z0-9.-]+)?$ ]]; then
  echo 'Expected an Android release version, input directory and output directory.' >&2
  exit 1
fi
if [[ ! -s "$1/app.apk" || ! -s "$1/app.aab" ]]; then
  echo 'Both an unsigned APK and an unsigned Android App Bundle are required.' >&2
  exit 1
fi
tools=$(printf '%s\n' "$ANDROID_HOME"/build-tools/* | sort -V | tail -n 1)
apk="$work/RChat_${VERSION}_android.apk"
aab="$work/RChat_${VERSION}_android.aab"
"$tools/zipalign" -f -P 16 4 "$1/app.apk" "$work/aligned.apk"
"$tools/apksigner" sign --ks "$ks" --ks-key-alias "$ANDROID_KEY_ALIAS" \
  --ks-pass env:ANDROID_KEYSTORE_PASSWORD --key-pass env:ANDROID_KEY_PASSWORD \
  --out "$apk" "$work/aligned.apk"
"$tools/zipalign" -c -P 16 4 "$apk"
# The signer labels vary between Build Tools releases. Compare the certificate itself.
"$tools/apksigner" verify --print-certs-pem "$apk" > "$work/verified.pem"
if [[ $(grep -c '^-----BEGIN CERTIFICATE-----' "$work/verified.pem") != 1 ]] ||
  ! openssl x509 -in "$work/verified.pem" -outform DER | cmp -s "$work/expected.der" -; then
  echo 'The APK does not have the expected release signer.' >&2
  exit 1
fi

jarsigner "${store[@]}" -keypass:env ANDROID_KEY_PASSWORD -signedjar "$aab" "$1/app.aab" "$ANDROID_KEY_ALIAS"
jarsigner -verify -strict "${store[@]}" "$aab" "$ANDROID_KEY_ALIAS"
mkdir -p "$2"
mv "$apk" "$aab" "$2/"
if [[ -f "$apk.idsig" ]]; then mv "$apk.idsig" "$2/"; fi
