# Building a Rust plugin in a browser

Rust builds are optional. This release has **no approved RChat compiler**. The regular
JavaScript export path stays available. Developers who already have a compatible compiler
can opt in to a local build. No compiler, registry, or build service is contacted.

## Build and export

1. Open **Settings → Plugins** in a desktop browser over HTTPS or localhost. Enter the
   package ID, name, version and license. Turn on **Developer mode for Rust builds**.
2. Select `manifest.json`, `rustc.wasm.gz` and `sysroot.tar.gz` together. Enter the
   SHA-256 of the manifest from an independent trusted source. An author-supplied hash
   alone cannot establish trust in a compiler. Allow RChat to open its builder tab.
3. Choose **Verify and install toolchain**. RChat checks the compressed and raw lengths
   and hashes, then stores one toolchain in this origin's private browser storage (OPFS).
   Reopening the builder requires the pin again. **Remove toolchain** deletes the stored
   compiler, sysroot and dependency cache. Browsers can evict these files.
4. Choose a UTF-8 `.rs` file or an offline Rust source ZIP. Review the file list, preview
   and source digest. A single file gets a generated edition 2024 plan. Its displayed
   hash covers the generated source archive. Previews show up to 64 KiB per file.
5. Choose **Build Rust plugin**. Each crate compiles in the isolated tab. Cancel in
   either tab to stop the job. Export the resulting unsigned `.rchat-plugin`.
   Building does not install or execute the plugin.

The package contains a fixed `worker.js` adapter, `plugin.wasm`, a canonical manifest
with both file hashes and `abi = "rchat-1"`, and unsigned `BUILD.json` metadata.
The existing CLI can sign and verify this archive. Only activation in the plugin worker
instantiates the output. The adapter supports the private Rust SDK's current
`rchat_dispatch` result and the example `rchat_on_message` text transform through
`rust.message`. It provides no general host-call, filesystem or network API.

## Inputs and limits

The compiler must itself target `wasm32-wasip1-threads` with in-process linking,
shared `env.memory`, `wasi.thread-spawn`, `_start` and `wasi_thread_start`.
The output target is a plain `wasm32-wasip1` reactor. The sysroot is a gzip-compressed
ustar containing only regular files under `lib/rustlib/wasm32-wasip1/`, including
the target's hashed core and standard library rlibs. The manifest names `id`, `host`,
`targets` and `artifacts.rustc` and `artifacts.sysroot`. Each artifact records
`url` (the exact local filename), `encoding` (`gzip`), `bytes`, `sha256`, `gzBytes`
and `gzSha256`. Each file is limited to 64 MiB compressed and 128 MiB raw.

For a working single-file input, use `crates/plugin-sdk/src/lib.rs` in this checkout.
For dependencies, supply a ZIP with the root `rchat-build.json` in the
`rchat-build-v0` format illustrated by the [browser fixture](../../apps/web/app/lib/__tests__/browser/plugin_rust.ts).
The plan pins the toolchain ID, target and profile. List vendored libraries in dependency
order under `vendor/<crate>/`, followed by the final `cdylib` in `src/`. Resolve
features and freeze any build-script outputs in `generated/` before packaging.
Cargo, build scripts, procedural macros, native libraries and prebuilt rlibs are
unsupported. The planner supplies compiler arguments and environment variables.

The builder accepts at most 64 MiB of source, 4,096 files, 8 MiB per source file and
300 crates. One job runs per origin with five workers per compiler process, 256 MiB
of compiler linear memory, 128 MiB of scratch space, ten minutes per crate and twenty
minutes per job. Total browser memory can exceed 1 GB. Output is limited to 16 MiB
and plugin memory to 64 MiB. The session can reuse up to 96 MiB of dependency outputs.
Cache keys cover the compiler pin, arguments, environment and the actual bytes visible
to each crate. RChat rechecks each cached output against its session digest.

Only the standalone `/plugin-builder/` route sets COOP and COEP. Deployments must
preserve those headers and serve the bundled `/plugin-rust/` scripts. Shared memory,
WebAssembly, workers, BroadcastChannel, Web Locks and writable OPFS are required.
The capability check refuses unsupported browsers before installation. Mobile and
desktop shells do not offer this browser build path.

## Verification

Run the focused browser test from the checkout root with a locally prepared toolchain.
The runner intercepts site requests and rejects unexpected network access.

```sh
TMPDIR="$(build-dir plugin-browser-test)" bun scripts/plugin_rust_browser.ts \
  "$MANIFEST_SHA256" "$DIR/manifest.json" "$DIR/rustc.wasm.gz" "$DIR/sysroot.tar.gz"
```

Chromium is the default. Set `PLUGIN_BROWSER=firefox` or `PLUGIN_BROWSER=webkit`
to select another engine. An installed executable can be supplied with `CHROMIUM_PATH`,
`FIREFOX_PATH` or `WEBKIT_PATH`. Use `PLUGIN_EXPECT_UNAVAILABLE=1` only for the
explicit shared-memory refusal test. Optional source archives named `plugin-nostd.zip`,
`plugin-std.zip` and `plugin-json.zip` run the corresponding reference transforms.

The app's `toolchain.lock.json` remains empty until a release compiler and sysroot
are qualified. A developer pin verifies local file integrity only. It cannot qualify
a toolchain or establish a release match. Release comparisons require verified release
inputs, identical source and builder versions, an approved reproducible toolchain,
and equal canonical manifest and executable file hashes.
