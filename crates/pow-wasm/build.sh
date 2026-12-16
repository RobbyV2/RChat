#!/bin/sh
# Rebuilds the committed solver module (apps/web/public/pow/rchat_pow.wasm) and its source hash.
# The toolchain and every profile key the bytes depend on are named here and nowhere else, so the
# workspace's profiles can't change the module. This file is part of the source hash.
set -eu
cd "$(dirname "$0")/../.."
cargo +1.99.1 build -p rchat-pow-wasm --release --target wasm32-unknown-unknown \
  --config 'profile.release.opt-level=3' \
  --config 'profile.release.lto=true' \
  --config 'profile.release.codegen-units=1' \
  --config 'profile.release.panic="abort"' \
  --config 'profile.release.strip=true' \
  --config 'profile.release.debug=false' \
  --config 'profile.release.debug-assertions=false' \
  --config 'profile.release.overflow-checks=false' \
  --config 'profile.release.incremental=false' \
  --config 'profile.release.package.rchat-e2ee.opt-level=3' \
  --config 'profile.release.package.rchat-e2ee-wasm.opt-level=3' \
  --config 'profile.release.package.openmls.opt-level=3' \
  --config 'profile.release.package.openmls_rust_crypto.opt-level=3' \
  --config 'profile.release.package.hpke-rs.opt-level=3' \
  --config 'profile.release.package.hpke-rs-rust-crypto.opt-level=3' \
  --config 'profile.release.package.ed25519-dalek.opt-level=3' \
  --config 'profile.release.package.x25519-dalek.opt-level=3' \
  --config 'profile.release.package.curve25519-dalek.opt-level=3' \
  --config 'profile.release.package.aes-gcm.opt-level=3' \
  --config 'profile.release.package.aes.opt-level=3' \
  --config 'profile.release.package.sha2.opt-level=3' \
  --config 'profile.release.package.rchat-crypto.opt-level=3' \
  --config 'profile.release.package.rchat-crypto-wasm.opt-level=3' \
  --config 'profile.release.package.ml-dsa.opt-level=3' \
  --config 'profile.release.package.ml-kem.opt-level=3' \
  --config 'profile.release.package.x-wing.opt-level=3' \
  --config 'profile.release.package.module-lattice.opt-level=3' \
  --config 'profile.release.package.sha3.opt-level=3' \
  --config 'profile.release.package.keccak.opt-level=3' \
  --config 'profile.release.package.shake.opt-level=3' \
  --config 'profile.release.package.chacha20poly1305.opt-level=3' \
  --config 'profile.release.package.chacha20.opt-level=3' \
  --config 'profile.release.package.poly1305.opt-level=3' \
  --config 'profile.release.package.polyval.opt-level=3' \
  --config 'profile.release.package.ghash.opt-level=3' \
  --config 'profile.release.package.argon2.opt-level=3' \
  --config 'profile.release.package.blake2.opt-level=3' \
  --config 'profile.release.package.hkdf.opt-level=3' \
  --config 'profile.release.package.hmac.opt-level=3' \
  --config 'profile.release.package.str0m.opt-level=3' \
  --config 'profile.release.package.rchat-pow.opt-level=3'
mkdir -p apps/web/public/pow
install -m 644 "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/rchat_pow_wasm.wasm" \
  apps/web/public/pow/rchat_pow.wasm
POW_WASM_WRITE=1 cargo test -p rchat-pow-wasm --test sidecar
