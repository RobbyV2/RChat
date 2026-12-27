---
title: Server plugins
description: Compile trusted local Rust plugins into your own RChat server and check the sources before an upgrade.
sidebar:
  order: 15
---

A server plugin is Rust code linked into your server. **Review the plugin and every helper crate before running a check or a build.** Tests run as your build user. Installed code has the server process's permissions. The typed API, source hashes and unsafe-code lint do not provide a sandbox.

The server never loads a plugin from a directory or downloads one at startup. Adding or removing code requires a new binary. Keep a copy of your previous working binary and the sources and lock that produced it.

## Try the send rule

Use a test instance. Start in the RChat checkout with Bun, Rust and the server's dependencies already cached. All Cargo commands run offline. A release build compiles the full server with the checkout's optimization settings.

```sh
bun scripts/server_plugins.ts new quiet-channels
bun scripts/server_plugins.ts list --json
bun scripts/server_plugins.ts check
bun scripts/server_plugins.ts build --release
```

You can also run these commands with `just server-plugins`, for example `just server-plugins check`.

The example in `plugins/local/quiet-channels/src/lib.rs` subscribes to `gate.send@1`. It returns one answer per subject, in order. For a channel whose name starts with `quiet-`, it returns `Deny`. Elsewhere `Allow` leaves the existing access decision in place. The handler fails closed, so a failed check denies the affected action.

With Cargo's default output layout, the custom executable is `plugins/local/.launcher/target/release/rchat-server` (`.exe` on Windows). Use the same configuration and arguments as for the ordinary server. The example is on by default. As an ordinary member with permission to post, try sending a message in `quiet-archive` and in `general`. The first should be refused and the second allowed. Set `PLUGIN_QUIET_CHANNELS=off` before launch to disable the example. This rule covers the channel message paths that call the hook. It does not hide a channel or protect its history.

## Choose the crates

`new` adds a table to `server-plugins.toml` at the checkout root. For an existing crate, add the table yourself. File order breaks equal-priority ties.

```toml
[[plugin]]
path = "plugins/local/quiet-channels"
id = "quiet_channels"
version = "0.1.0"
```

Only `path` is required. The optional `id`, `version` and `sha256` fields are assertions. For a source pin, copy the complete `hash` from `list --json` into `sha256` after reviewing the files. Even `sync` refuses a mismatched assertion. Set `features = ["metrics"]` only if the crate declares that feature. `list --label` prints a compact `id@version#hash` list with the first 16 hash digits.

- Use a relative path under `plugins/local/` or `plugins/examples/`. You can also use `templates/server-plugin` directly. Source paths must stay inside those directories and contain no symlinks.
- A plugin exports `PLUGIN` and `META` with `rchat_server_api::plugin!(QuietChannels, "quiet_channels");`. Its ID comes from `[package.metadata.rchat].id`, or the package name with hyphens changed to underscores. Use 2 to 24 lowercase ASCII letters, digits or underscores, starting with a letter. The prefixes `core`, `rchat`, `admin` and `x` are reserved. Each ID must be unique. IDs like `note` and `note_en` have overlapping table prefixes and cannot share a build.
- Put the library in `src/lib.rs` and depend directly on the checkout's `crates/server-api` by relative path and version. Selecting its `unstable` feature marks the plugin as unstable. Such hooks may break on upgrade. The kit supports ordinary local path helpers. It rejects remote sources, registry dependencies in plugins, build scripts, extra target declarations and separate development dependencies.
- Use a stable three-part package version. Cargo's version requirement on `rchat-server-api` must match the API in the checkout. The optional `server` requirement in `[package.metadata.rchat]` must match the version in `apps/server/Cargo.toml`. The template uses a comma-separated range.

## Inspect a running configuration

Run the server binary with `--plugins` or `--plugins --json` to list its compiled plugins before startup. This is useful when the operator’s source directory and the deployed binary differ. A stock binary has no registered plugins.

The host reports instance startup and shutdown and notifies interested plugins when validated settings change. The shutdown hook gets at most five seconds within the server’s shutdown budget. Keep callbacks short. A plugin can inspect eligible local channel creation, supply a topic and receive the committed channel event. Channel deletion events also follow commit. Private channels, encrypted spaces and shared rooms stay outside those channel hooks.

For a compiled plugin named `quiet_channels`, `PLUGIN_QUIET_CHANNELS_SETTINGS` accepts a JSON array of settings. Each entry contains a key and string value. A domain number can narrow its scope. An account key also requires the domain. The control allows up to 64 entries and 8 KiB total, with at most 256 bytes per value. Keep credentials out of these settings.

## Check and update

`check` compiles each plugin in its own workspace so one plugin cannot silently supply a missing API feature to another. Rust checks the exported ID, version and API against the build inputs. The kit forbids unsafe code in the plugin crate and runs its tests. A registration test checks handler priorities, failure policies and conflicting replacements against the API. A separate test installs the ordered set with the server. Use `check --plugin quiet_channels` to focus the individual checks while keeping the full installation test. `build` always performs all checks before building the locked binary. Test your actual rules on a staging instance before deployment.

The first successful check or build writes `server-plugins.lock`. It records the resolved Cargo lock, the checkout's lock digest, server and API versions, plugin order, selected features and source hashes. The hashes cover the local crates, helper sources and server API, including manifests. Git metadata, Cargo outputs, lockfiles inside crates and common editor backups are excluded.

Keep `server-plugins.toml`, `server-plugins.lock` and your local crates in your own backups or source control. The checkout ignores them. The generated launcher in `plugins/local/.launcher/` can be recreated.

1. After an edit or checkout upgrade, run `bun scripts/server_plugins.ts list --json`. Compare the reported versions and hashes with your reviewed sources and update any explicit assertions. If an assertion fails, the error includes the current value.
2. Run `bun scripts/server_plugins.ts sync` to accept the new inputs and resolve the lock offline. This replaces the operator lock. It does not run tests.
3. Run `bun scripts/server_plugins.ts build --release`. If the checks fail, keep the previous binary in service and fix the reported crate or version requirement.

To remove a plugin, delete its table and rebuild. With a missing or empty file the kit builds the stock `target/release/server` for a release build. An old custom executable remains on disk until you replace or remove it. Check your service's executable path when switching builds.
