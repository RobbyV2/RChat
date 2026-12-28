---
title: Rooms and sessions
description: How P2P devices find each other, open encrypted sessions and keep server rooms in sync.
sidebar:
  order: 2
---

P2P DMs and P2P servers run between browsers. The instance relays WebRTC signaling (PeerJS at `/peerjs` on the instance's address) and optional STUN and TURN for connections across networks. The instance never sees content: every byte between devices is encrypted end to end.

## Transport

A device registers a peer on the home instance's PeerJS server and opens reliable binary data channels to other devices: `rcp1` for messages and `rcp1b` for attachments, opened when a file moves. ICE servers come from `GET /api/v1/p2p/ice`: the instance's STUN list and, with the built-in relay on, TURN credentials that last one hour. A person can add their own relays in Settings.

## Handshake

A session starts with a SIGMA-I handshake over the data channel (`crates/p2p-proto/src/handshake.rs`). The signaling server relays the SDP and could sit in the middle of DTLS. Confidentiality never relies on DTLS:

1. The initiator sends an ephemeral X-Wing key (X25519 and ML-KEM-768) and a nonce.
2. The responder encapsulates a shared secret to the initiator's key and answers with the ciphertext plus an encrypted device certificate and device-key signature over a transcript bound to both peer ids.
3. The initiator replies with an encrypted device certificate and signature.

The responder proves a device key first, and the initiator's identity travels encrypted afterwards, so an active prober answering a dial learns nothing about the caller. Traffic keys come from HKDF-SHA512 over the shared secret and the transcript, so traffic recorded today stays private against a future quantum computer. In this hybrid version, each side's encrypted payload also carries the identity's upgrade statement and hybrid device certificate ([Identities](/docs/p2p/identities/#hybrid-keys)), signed by the hybrid device key.

Devices running release 0.3.0 speak only the classical version of the handshake (X25519, SHA-256, Ed25519 signatures). A device that closes on the hybrid version is dialed again with the classical handshake, unless the identity has already presented a hybrid key. A device that has spoken the hybrid version, or any device of an identity that has, is refused on the classical handshake afterwards.

After the handshake, frames are `type (1 byte) | length (4 bytes) | payload`. Data frames use AES-256-GCM with a 96-bit counter nonce per direction, and a frame whose counter is not exactly the next one is refused: frames can't be replayed, dropped or reordered unnoticed (`crates/p2p-proto/src/frames.rs`). Both sides then exchange `hello` and typed messages. A device that sends malformed frames or abuses the session collects strikes and is dropped. Fields, operations and kinds a device does not know are ignored without a strike.

## Peer messages

The encrypted `hello` uses the original JSON encoding so older devices can read it. When both devices list `pb1` in `caps`, the session sends each supported message as one binary Protobuf `PeerFrame` before chunking and encryption. Attachment control messages use the same format as their session. File blocks keep their binary layout. A session with an older device keeps using JSON, as do extensions that the schema cannot represent.

The schema in `proto/rchat/p2p/v1/peer.proto` gives each operation its own tag. A letter page carries the original signed object and snapshot bytes. A room event carries the canonical bytes used for its id and content hash, plus its signatures. After decoding, the recipient still checks the sender, signatures, room access and delivery permissions. A file holder checks access again when a paused transfer resumes.

## DMs

A P2P DM is a room of two identities whose events form a DAG: each event lists seen room heads in `prev`, and both devices sync missing events when connected. DM calls are signaled over the encrypted session (`crates/p2p-proto/src/signal.rs`), binding media keys to device keys.

## P2P servers

A P2P server is a shared room identified by the genesis event's id, keeping two DAGs: ACL (roles, members, invites, bans and settings) and content (messages, edits, reactions, pins). Each event lists the ACL heads the author knew, and every device computes from those heads whether the author was authorized. Nothing an author asserts about their own authority counts.

Every event is signed by the authoring device. In a rules-6 server, post-genesis ACL events also carry a hybrid signature from the author's identity ([Identities](/docs/p2p/identities/#hybrid-keys)), and the event id covers the identity key digest (`ikd`). A server pins each identity to the first hybrid key seen: a genesis owner entry names the owner's key digest (covered by the owner's device certificate), and a join or device addition pins the signing key. ACL events under a different key are refused. In rules 6, every acted-on record uses a pinned hybrid key: self-posted device revocations and rotations are signed on the event, relayed revocations carry the identity's hybrid signature and key, upgrade countersignatures carry each other genesis owner's hybrid signature and key, and both sides of an equivocation proof are identity-signed events (ACL events or seals). Servers of earlier rules keep Ed25519 alone.

Messages, edits and reactions stay signed by the device alone, and each device's content events chain through `cprev`. In a rules-6 server, each device seals chat with a `seal` content event signed by both the device and the identity's hybrid key, vouching for every event reachable along `cprev`. A device seals within 5 seconds of the first unsealed event, immediately after 32 unsealed events, and before disconnecting. A message displays as unverified pending until covered by a seal from the authoring device, and as unverified after 2 minutes without a seal (`crates/p2p/src/server/seals.rs`). A seal also fixes the covered positions in the device's chain: any conflicting message at or descended from those positions is hidden without blame. Only identity-signed records (seals, sealed messages and control events) prove a device fork; unsealed disagreements decide nothing. Single and bulk deletions are sealed immediately, and peers apply a deletion once the covering seal arrives.

Nobody connects to everyone. A member links a room with a bounded number of sessions, choosing some directly and drawing random candidates weighted toward shared-room members, moderators and existing peers. Events spread hop by hop over these links (`crates/p2p/src/sync/gossip.rs`). Presence and typing travel one hop and only between joined members of the room.

People join with invite codes. A joiner can take a server's state from a checkpoint signed by a genesis owner's device, shown while every event is checked again in the background. In rules 6, the checkpoint also carries the owner's hybrid signature and key matching the genesis entry's digest, anchoring the checkpoint to the server id in the invite code. A member serves another member only what belongs to their history: everything, only events since they joined, only the ACL (an invited person, or one redeeming a code), or nothing (`crates/p2p/src/server/serve.rs`).

Voice channels connect each pair of participants directly (`crates/p2p/src/voice.rs`). Past the call threshold, participants signed in on one instance with the media server enabled send audio to the media server once instead. Each participant draws a 32-byte frame secret, sends the secret to other participants in `gvkey` frames over P2P sessions, and rotates the secret whenever someone joins or leaves. Frames are sealed before leaving the device, so the media server forwards opaque frames (`sfu/p2p_keys.ts`). Participants on other instances or older apps stay on direct connections. Direct P2P calls and voice channels also seal frames, exchanging each participant's key in call signals (`fk` in `rtc.ts`); older apps without a key fall back to unsealed media.

## Link previews

A P2P message carries link previews inline. The sender's app requests previews from the sender's instance (`POST /api/v1/link_previews`, up to 3 links) and puts the title, description and a JPEG thumbnail of at most 6 KiB into the message. Readers show what the message carries and send no request.

The instance learns the links it builds previews for. **Settings > Privacy** has the choice per account: Off, Ask (the default, a preview is built when you press **Add preview**) or Always. `FEATURE_LINK_PREVIEWS` turns the requests off for the whole instance.

A preview shows only for a link outside a spoiler. In a P2P server, previews also require the Embed links permission, and text-only channels hide previews.

## Webhooks

A P2P server takes posts from scripts and services through incoming webhooks. Members with Manage webhooks or Manage server make them under Server settings, Webhooks.

The server's records name each webhook, channel and keeper (the member whose devices sign webhook posts). The URL lives on the keeper's instance (`POST /api/v1/p2p/hooks/{id}/{token}`) and never enters the server.

A post queues on the keeper's instance until a keeper device comes online, signs the post as a message and acknowledges delivery. At most `P2P_HOOK_QUEUE_MAX` posts (100 by default) wait per webhook, for at most `P2P_HOOK_POST_HOURS` hours (72 by default). A post carries text and embeds, no files, and is refused above `P2P_HOOK_POST_BYTES` bytes (16384 by default). The instance does not filter the text.

A message shows the webhook's name and badge only when authored by the keeper while holding Manage webhooks. Another manager can take over a webhook in Server settings, issuing a new URL on the new keeper's instance and invalidating the old URL.

Outgoing webhooks send P2P server events to a URL when the instance has `OUTGOING_WEBHOOKS` on. Server records name each webhook, subscribed events and keeper. The URL and signing secret live on the keeper's instance and never enter the server. A keeper device forwards events to the keeper's instance (`POST /api/v1/p2p/out_hooks/{id}/events`, at most 50 per call), and the instance signs, sends and retries them like hosted-server webhooks, with the server id as `server`. Nothing is sent while no device of the keeper is online. A server has at most 10, and an account keeps at most `P2P_OUT_HOOKS_PER_ACCOUNT` (50 by default).
