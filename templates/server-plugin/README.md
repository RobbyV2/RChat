# Quiet channels

This example answers `gate.send@1` for every subject in a batch. A channel name beginning with `quiet-` gets `Deny`. Elsewhere `Allow` leaves the server's own decision in place. If the hook fails, the host denies the affected actions.

From the RChat checkout, run `bun scripts/server_plugins.ts new quiet_channels` to create your own copy and add it to `server-plugins.toml`. Change the rule and its test in `src/lib.rs`. Keep the ID in `plugin!` and `[package.metadata.rchat]` identical.

Run `bun scripts/server_plugins.ts check` to test the crate and register it with the server. After reviewing changes to pinned sources, run `bun scripts/server_plugins.ts sync` to refresh the lock, then `bun scripts/server_plugins.ts build --release`. See the [operator guide](/docs/run/server-plugins/) for the trust model and update instructions.
