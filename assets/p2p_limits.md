# P2P device limits

The server, the protocol library and the web client share [p2p_limits.json](p2p_limits.json).
Each `local` entry holds the default, minimum and maximum, in that order. Names use
`section.key` or `section.key.index` for a list. A device accepts fractions only if one
of the three numbers is fractional. Times are in milliseconds unless the key gives another unit.

After editing the registry, run `bun scripts/p2p_bindings.ts` with the web Wasm built.
Commit the updated generated TypeScript alongside the registry. The agreed admission
limits live in [the Rust ACL crate](../crates/p2p-acl/src/limits.rs). To change those,
refresh the `web_constants` fixture before running the bindings generator.

## How the limits interact

- A name in `start` has a single allowed value. The app can read it before it knows the
  account or instance. This covers automation caps and runner timings, the evaluator's
  algorithm switches, signature caches and the wait for instance settings.
- Each `refresh` rule compares the sum of its intervals multiplied by `times` with an expiry.
  The result must be at most the expiry, or strictly below it when `below` is true. The
  device restores every value in each broken rule to its default and checks again because
  two rules can share a value.
- A voice relay can wait up to `relayMs` for a refresh. A second delay of up to `gapMs`
  can matter when the next refresh lands just as the gap ends. `voice.lostMs` must cover
  `refreshMs + relayMs` and exceed `refreshMs + gapMs`.

## Connection and history budgets

- `node.handshakes` reserves space for connections that have yet to authenticate. The
  separate `memberSessions` budget protects mutual contacts when a device joins many rooms.
  It grows by `memberSessionsPerRoom` up to `memberSessionsMax`.
- `session.handshakeMs` covers both the handshake and the hello. Pings do not extend it.
  `framesPerSec` and `frameBurst` pace incoming frames. Each waiting frame costs at
  least `frameCost` bytes against `frameBacklogBytes`.
- `sync.horizon` defers older messages to Load older. ACL state sync instead pulls the
  whole graph at `statePerMin` per link. At most `pullLinks` links pull one room's
  state at once. They avoid asking for the same ID for `pullHoldMs` unless a link closes.
  A checkpoint over `cpMaxBytes` falls back to normal sync.
- `gossip.candidates` controls simultaneous link requests. The longer `dialList` lets
  the dialer skip unresponsive members. New invitees and inviters get priority for
  `preferMs`. Leaving a room keeps links alive for `leaveMs` to exchange final events
  and acknowledgements.

## Storage and files

- `dag.serverCap` and `dag.serverBytes` give server content its own allowance so it
  cannot crowd out direct messages. ACL events stay available. `backGraceMs` protects
  restored message bodies from immediate eviction.
- `server.storeMs` limits storage passes while `causesMs` bounds the time between passes
  with active causes. A hidden body becomes eligible for purging once its cause has
  persisted for `purgeAfter` and the storage rules permit it. Space pressure can
  shorten this delay.
- `server.sealMs` starts at the first unsealed chat event. A device also seals when it
  reaches `sealAfter` events and before leaving. A message without a seal after
  `sealWaitMs` appears unverified.
- `bulk.window` bounds outstanding block requests across downloads on one pipe.
  The holder's advertised credit can lower this limit. `writes` bounds verified blocks
  awaiting storage. `queueBytes` covers queued frames beyond the bytes already requested.
  Cancelled blocks in flight can use `graceBytes` before the pipe is replaced.
- `bulk.smallMeta` lets small files carry their block hashes in a `blob_has` response.
  `bulk.stallMs` lets a different holder supply a block when the pipe stops progressing.
  `bulk.margin` reserves free space beyond the file size.
