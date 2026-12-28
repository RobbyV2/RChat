#!/usr/bin/env bash
# Exercise the release tools on two tiny fixtures. This job has no release secrets.
set -euo pipefail
umask 077
signer=$(dirname "$0")/sign-android.sh
work=$(mktemp -d "${RUNNER_TEMP:-/tmp}/rchat-sign-test.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
export RUNNER_TEMP="$work"
tools=$(printf '%s\n' "$ANDROID_HOME"/build-tools/* | sort -V | tail -n 1)
platform=$(printf '%s\n' "$ANDROID_HOME"/platforms/android-*/android.jar | sort -V | tail -n 1)

export ANDROID_KEY_ALIAS=fixture
export ANDROID_KEYSTORE_PASSWORD ANDROID_KEYSTORE ANDROID_CERT_SHA256
unset ANDROID_KEY_PASSWORD
ANDROID_KEYSTORE_PASSWORD=$(openssl rand -hex 20)
store=(-keystore "$work/test.p12" -storetype PKCS12 -storepass:env ANDROID_KEYSTORE_PASSWORD)
keytool -genkeypair "${store[@]}" -alias fixture -keyalg RSA -keysize 2048 -validity 30 -dname CN=Fixture
ANDROID_KEYSTORE=$(base64 -w0 "$work/test.p12")
ANDROID_CERT_SHA256=$(keytool -exportcert "${store[@]}" -alias fixture | sha256sum | cut -d ' ' -f 1)
bash "$signer" --check

for version in 1.0.0 1.0.1-weekly.20260102; do
  code=1
  if [[ $version == *weekly* ]]; then code=2; fi
  cat > "$work/AndroidManifest.xml" <<XML
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="com.example.signingtest" android:versionCode="$code" android:versionName="$version">
    <uses-sdk android:minSdkVersion="24" android:targetSdkVersion="35" />
    <application android:hasCode="false" />
</manifest>
XML
  "$tools/aapt2" link -I "$platform" --manifest "$work/AndroidManifest.xml" -o "$work/app.apk"
  # jarsigner signs a ZIP. A minimal bundle entry is enough to exercise its signature checks.
  mkdir -p "$work/base/manifest"
  cp "$work/AndroidManifest.xml" "$work/base/manifest/"
  jar --create --no-manifest --file "$work/app.aab" -C "$work" base
  VERSION=$version bash "$signer" "$work" "$work/signed"
  base="$work/signed/RChat_${version}_android"
  "$tools/apksigner" verify --print-certs-pem "$base.apk" > "$work/verified.pem"
  actual=$(openssl x509 -in "$work/verified.pem" -outform DER | sha256sum | cut -d ' ' -f 1)
  [[ "$actual" == "$ANDROID_CERT_SHA256" ]]
  jarsigner -verify -strict "${store[@]}" "$base.aab" fixture
done

for setting in ANDROID_KEYSTORE= ANDROID_KEYSTORE_PASSWORD=wrong ANDROID_KEY_ALIAS=other \
  ANDROID_CERT_SHA256= ANDROID_CERT_SHA256="$(openssl rand -hex 32)"; do
  if env "$setting" VERSION=1.0.2 bash "$signer" "$work" "$work/rejected" >"$work/log" 2>&1; then
    echo "Unexpected signing success for ${setting%%=*}" >&2
    exit 1
  fi
  [[ ! -e "$work/rejected" ]]
done
! compgen -G "$work/rchat-sign.*" >/dev/null
