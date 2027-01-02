---
title: What is stored where
description: What a device keeps of P2P identities, chats and files, and what an instance keeps.
sidebar:
  order: 5
---

## On each device

The web app keeps a separate IndexedDB database for each P2P identity on each account and instance. The browser adapter in `apps/web/app/lib/p2p/db.ts` uses the store definitions in `crates/p2p/src/store/schema.rs`. The native client keeps its records in redb and protects private data with its local vault. A new profile or device receives history when you sync with a peer or import an export.

| Store                                   | What it holds                                                                                     |
| --------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `self`, `idents`                        | Your identities: keys, device certificates and key chains.                                        |
| `contacts`                              | Contact cards and their state (outgoing, incoming, mutual).                                       |
| `rooms`, `events`, `children`, `outbox` | DM and server rooms, their signed events and the events waiting to reach peers.                   |
| `blobs`, `blob_parts`, `blob_hashes`    | Attachments, in 1 MiB blocks.                                                                     |
| `codes`                                 | Invite codes of P2P servers.                                                                      |
| `dropped`                               | Ids of P2P server events this device let go of, fetched again only when another event cites them. |
| `search`                                | The local search index.                                                                           |
| `meta`                                  | Settings and checks this browser made, such as account badge results.                             |

Browsers may evict site data under storage pressure. The app requests persistent storage (`navigator.storage.persist()`), though Safari on iPhone and iPad may still clear site data after 7 days without a visit; an installed app retains data longer. Settings → Sync config exports an encrypted copy of an identity, and the app shows the space P2P data takes in Settings → P2P.

## Using the same identity in several tabs

One tab holds the browser's Web Lock for the identity and runs its connections. Other tabs can read different conversations and keep their own drafts. Select **Use here** to move the connections to the current tab and send messages from it. When the active tab closes, a waiting tab takes over.

The active tab sends a snapshot and numbered updates over `BroadcastChannel`. A tab that misses an update requests a fresh snapshot. It asks separately for the messages, threads, pins and Inbox previews it needs. If the active tab is suspended or runs an older version, readers can still show locally stored history. See `apps/web/app/lib/p2p/app/reader.ts` and `reader_pages.ts` in the same directory.

In browsers with worker support, `apps/web/app/lib/p2p/p2p.worker.ts` handles peer sessions over a dedicated `MessagePort` per link. It also plans changes to channels, permissions and roles using the Rust code in `crates/p2p/src/server/`. Child workers evaluate room permissions. The active tab signs accepted changes and writes them to IndexedDB.

## On the instance

The instance can keep the following P2P data.

- The PeerJS registrations of connected tabs, in memory while they are connected.
- For a P2P file attached to a message on the instance: the message, with the file's name, size, type, hash and expiry.
- Per account, at most 8 identity records (`/api/v1/me/p2p_identity`): the creation record and key chain of identities made with a recovery phrase. They hold no secrets, and only the account reads them back.
- [Encrypted P2P backups](/docs/use/p2p/#move-to-another-device) of the identity and contacts, optionally including servers and chat history. `FEATURE_P2P_BACKUP` controls uploads to `/api/v1/me/p2p_backup`. Turning it off leaves existing copies available. `P2P_BACKUP_MAX_MIB` limits each version and `P2P_BACKUP_TOTAL_MIB` limits each account. Setting the per-version limit to zero disables storage and retrieval.

Account badges are signed on request and not stored. The instance profanity filter never reads or changes P2P content or P2P file names. Each person's own display filter only changes what they see.
