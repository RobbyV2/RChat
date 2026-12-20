---
title: Events and signatures
description: The signed event formats of P2P DMs and P2P servers, how they are checked and how they stay compatible.
sidebar:
  order: 3
---

Everything said in a P2P room is a signed event. An event has a hashed, signed core and external content bound to the core by the content hash `ch`. A redaction drops the content and keeps the core and signature: the event stays verifiable and stays in the room's DAG.

The event id is the base64url SHA-256 of a domain tag and the canonical JSON of the core. The device key signs a second tag and the id. A device verifies every event in full before storing.

## DM events (format 1)

Defined in `crates/p2p-proto/src/event1.rs`.

| Field           | Meaning                                                                                              |
| --------------- | ---------------------------------------------------------------------------------------------------- |
| `v`             | `1`                                                                                                  |
| `room`          | The room id.                                                                                         |
| `type`          | `msg`, `edit`, `redact`, `react`, `pin`, `move` or `call`.                                           |
| `sender`, `dev` | The identity key and the device key.                                                                 |
| `ts`            | The sender's clock in milliseconds, clamped by receivers to at most 5 minutes ahead of arrival time. |
| `depth`, `prev` | One more than the deepest head, and up to 10 room heads the sender saw.                              |
| `ch`            | The hash of the content.                                                                             |

Tags: `rchat-p2p-ev1` for the id, `rchat-p2p-sig1` for the signature. A message body holds up to 4000 characters, 20 mentions and 50 files. A reply with `noping: true` in content does not ping the replied-to author. An identity advertises reply preferences to mutual contacts in `rpref` (`mention` or `no_mention`) beside the signed profile. A `move` event, written by a new device after a device move, vouches for events created by the old device before the move.

## Server events (format 2)

Defined in `crates/p2p-proto/src/event2.rs`. A P2P server is the DAG growing from a genesis event, and the server id is the genesis event's id.

| Field            | Meaning                                                                          |
| ---------------- | -------------------------------------------------------------------------------- |
| `v`              | `2`                                                                              |
| `srv`            | The server id; absent only on the genesis.                                       |
| `t`, `L`         | The event type and layer: `a` for ACL, `c` for content.                          |
| `a`, `dev`       | The author's identity key and the signing device.                                |
| `seq`            | Counts the device's events in the server, strictly increasing.                   |
| `ap`             | The ACL heads the author knew.                                                   |
| `aprev`, `iprev` | The device's previous ACL event, and the identity's previous identity operation. |
| `prev`, `cprev`  | Content parents in display order, and the device's previous content event.       |
| `ts`, `ch`       | The time and the content hash.                                                   |

Tags: `rchat-p2p-ev2` and `rchat-p2p-sig2`. Content events are `msg`, `edit`, `redact`, `react`, `pin`, `call` and `move`, posted in a channel. ACL events cover membership (`add`, `uninvite`, `join`, `leave`, `kick`, `ban`, `unban`, `timeout`), roles (`role_create`, `role_move`, `role_bits`, `role_del`, `assign`), admins (`admin`), how people join (`join_mode`), channels and their permissions (`channel`, `chperm`), invite codes (`code`, `code_revoke`), settings and profiles (`settings`, `profile`) and keys (`device_add`, `device_revoke`, `primary_rotate`, `revoke`, `upgrade`, `migrate`). A `msg` reply takes `noping` as in format 1, and a `profile` write carries the identity's `rpref`.

Admission computes authority from the event's position in the ACL DAG: whether the author held the permission (see the [permission bits](/docs/reference/permissions/)) at the ACL heads in `ap`. A member who is timed out can still delete in a channel, and nothing else. Concurrent ACL changes resolve deterministically on every device.

## Revoked devices

An event signed by a device that was revoked later, with a time before the revocation, cannot be told apart from a backdated event made with a stolen key. A device keeps a pre-revocation event only if already stored locally or vouched for by an active device of the sender.

## Compatibility

Every parser ignores unknown fields, operations and kinds without issuing a strike. Unknown fields are preserved (for signing and hashing) and never read. Events of unknown type are verified, stored and synced like known events, and never shown. The DAG stays whole when a newer device writes one. Strikes are only for malformed known fields, bad signatures, abuse volume or requests the sender is not entitled to.
