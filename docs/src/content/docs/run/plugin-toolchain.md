---
title: Browser Rust toolchain
description: Prepare or verify local compiler files for the optional Rust plugin builder.
sidebar:
  order: 17
---

This release has no approved browser Rust compiler. Developers who already have trusted local files can check them offline from the RChat checkout with Bun. The script never downloads, installs or runs a compiler. It does not change the app's release pins.

**Get the expected SHA-256 values through an independent trusted channel.** Use a verified build record or a separately authenticated handoff from your toolchain maintainer. A checksum packaged with the files or supplied by a plugin author cannot establish their origin. Stop if you lack the expected digests. Use 64 lowercase hexadecimal characters for each.

## Verify an existing bundle

Set `BUNDLE` to the local directory containing `manifest.json`, `rustc.wasm.gz` and `sysroot.tar.gz`. Set `MANIFEST_SHA256` to the expected digest of the exact manifest bytes.

```sh
bun --no-install scripts/plugin_toolchain.ts verify "$BUNDLE" \
  --manifest-sha256 "$MANIFEST_SHA256"
```

This checks the manifest before reading either payload. It checks the compressed and raw lengths and hashes, the compiler's WebAssembly structure and the sysroot layout. To copy just the three checked files, add `--out "$NEW_DIR"`. Choose a fresh directory under an existing private parent. Verification alone writes nothing.

## Prepare a bundle from raw inputs

Use this path only when you have **both** independent raw file digests and the matching toolchain ID. Keep the original inputs and trusted records separately. Set `RAW` to a directory containing these regular files.

- `rustc.wasm` must be a `wasm32-wasip1-threads` compiler with in-process linking, shared memory and WASI thread support.
- `sysroot.tar` must be an uncompressed ustar of regular files under `lib/rustlib/wasm32-wasip1/`, including the matching hashed core and standard library rlibs. Pin the exact tar bytes.

Each input is limited to 128 MiB raw and 64 MiB compressed. Choose a new output directory for the rebuildable bundle.

```sh
bun --no-install scripts/plugin_toolchain.ts prepare "$RAW" --id "$TOOLCHAIN_ID" \
  --rustc-sha256 "$RUSTC_SHA256" --sysroot-sha256 "$SYSROOT_SHA256" \
  --out "$NEW_DIR"
```

Both commands exit nonzero on failure. Success prints JSON with `id` and `manifestSha256`. When preparing your own bundle, retain this digest separately so you can verify the exact bundle again. The digest binds the files to the inputs you trusted. It cannot establish redistribution rights, compiler behavior or reproducible output.

## Use the files in a desktop browser

In **Settings → Plugins**, turn on **Developer mode for Rust builds**. Select all three bundle files together and enter the trusted manifest SHA-256. Choose **Verify and install toolchain**. RChat checks the files again and keeps one toolchain in this site's browser storage. Provide the digest again in a new session. Use **Remove toolchain** before replacing it. Developer builds cannot claim a verified release match.
