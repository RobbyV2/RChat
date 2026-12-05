---
title: Rooms and sessions
description: How P2P devices find each other, open encrypted sessions and keep server rooms in sync.
sidebar:
  order: 2
---

P2P DMs and P2P servers run between browsers. The instance relays WebRTC signaling (PeerJS at `/peerjs` on its own address) and, when it offers them, STUN and TURN for connections across networks. It never sees the content: every byte between devices is encrypted by the devices themselves.

## Transport

A device registers a peer on the PeerJS server of its home instance and opens reliable binary data channels to other devices: `rcp1` for messages and `rcp1b` for attachments, opened when a file moves. ICE servers come from `GET /api/v1/p2p/ice`: the instance's STUN list and, with the built-in relay on, TURN credentials that last one hour. A person can add their own relays in Settings.

## Handshake

A session starts with a SIGMA-I handshake over the data channel (`handshake.ts`). The signaling server relays the SDP and could sit in the middle of DTLS. Confidentiality never relies on DTLS:

1. The initiator sends an ephemeral X-Wing key (X25519 and ML-KEM-768) and a nonce.
2. The responder encapsulates a shared secret to that key and answers with the ciphertext and, encrypted, its device certificate and a signature by its device key over a transcript bound to both peer ids.
3. The initiator sends its certificate and signature, encrypted.

The responder proves its device key first, and the initiator's identity travels encrypted after that: an active prober that answers a dial learns nothing about who dialed. Traffic keys come from HKDF-SHA512 over the shared secret and the transcript, so traffic recorded today stays private against a future quantum computer. In this hybrid version, each side's encrypted part also carries its identity's upgrade statement and its hybrid device certificate ([Identities](/docs/p2p/identities/#hybrid-keys)), and its signature is by its hybrid device key.

Devices running release 0.3.0 speak only the classical version of the handshake (X25519, SHA-256, Ed25519 signatures). A device that closes on the hybrid version is dialed again with the classical one, unless its identity has shown its hybrid key before. A device that has spoken the hybrid version, or any device of an identity that has, is refused on the classical one afterwards.

After the handshake, frames are `type (1 byte) | length (4 bytes) | payload`. Data frames use AES-256-GCM with a 96-bit counter nonce per direction, and a frame whose counter is not exactly the next one is refused: frames can't be replayed, dropped or reordered unnoticed (`frames.ts`). Both sides then exchange `hello` and typed messages. A device that sends malformed frames or abuses the session collects strikes and is dropped. Fields, operations and kinds a device does not know are ignored without a strike.

## DMs

A P2P DM is a room of two identities. Its events form a DAG: each event names the room heads it saw as `prev`, and both devices sync the events the other lacks when they meet. Calls in a DM are signaled over the same encrypted session (`signal.ts`), which binds the media keys to the device keys.

## P2P servers

A P2P server is a room many members share, identified by the id of its genesis event. It keeps two DAGs: the ACL (roles, members, invites, bans and settings) and the content (messages, edits, reactions, pins). Each event states the ACL heads its author knew, and every device computes from that position whether the author was entitled to it. Nothing an author asserts about their own authority counts.

Every event is signed by its device. In a server of rules 6, ACL events after the genesis also carry a hybrid signature by the author's identity ([Identities](/docs/p2p/identities/#hybrid-keys)), and the event id covers the digest of that identity key (`ikd`). A server pins each identity at the first key it sees for it: a genesis owner entry names its key's digest, which the owner's device certificate covers, and an identity's join or device addition pins the key it was signed under. An ACL event under another key is refused. In rules 6 every record a room acts on is under such a key: a device revocation or rotation its identity posts is signed by the event itself, a revocation another member relays carries the identity's hybrid signature and key, an upgrade's countersignatures are each other genesis owner's hybrid signature and key, and each side of an equivocation proof is an event its identity signed (an ACL event or a seal). Servers of earlier rules keep Ed25519 alone.

Messages, edits and reactions stay signed by the device alone, and each device's content events chain through `cprev`. In a server of rules 6 a device seals its chat: a `seal` content event, signed by the device and by its identity's hybrid key, vouches for every event its `cprev` chain reaches. A device seals within 5 seconds of its first unsealed event, at once after 32, and before it leaves. A message shows as not verified yet until a seal of its device covers it, and as not verified once 2 minutes pass without one (`server/seals.ts`). A seal also fixes the places of its device's chain it reaches: another message of that device in one of them, or built on one, is hidden, and nobody is blamed for it. Only what an identity signed, its seals, the messages they cover and its control events, can show that its device forked; messages that disagree without a seal decide nothing. A device seals single and bulk deletions immediately. Other devices apply a deletion once its seal arrives and covers it.

Nobody connects to everyone. A member links a room with a bounded number of sessions, picks part of them itself and draws candidates at random, weighted towards members it shares more rooms with, moderators and members it already has a session with. Events spread hop by hop over these links (`gossip.ts`). Presence and typing travel one hop and only between joined members of that room.

People join with invite codes. A joiner can take a server's state from a checkpoint a genesis owner's device signed, shown while every event is checked again in the background. In rules 6 the checkpoint also carries the owner's hybrid signature and key, whose digest must be the owner's genesis entry, so the id in the invite code anchors it. A member serves another member only what belongs to their history: everything, only events since they joined, only the ACL (an invited person, or one redeeming a code), or nothing (`server/serve.ts`).

Voice channels connect each pair of participants directly (`voice.ts`). Past the call threshold, participants signed in on the same instance with its media server on send their audio to it once instead. Each draws its own 32-byte frame secret, sends it to the others over their sessions in `gvkey` frames, and draws a new one when one of them joins or leaves. Every frame is sealed before it leaves the device, so the media server forwards frames it can't open (`sfu/p2p_keys.ts`). Participants on other instances or older apps stay on direct connections. Direct connections in P2P calls and voice channels seal their frames too, each participant's key going over its P2P session in the call's signals (`fk` in `rtc.ts`); an older app that sends no key gets a plain connection.

## Link previews

A P2P message carries the previews of its links. The sender's app asks the sender's own instance for them (`POST /api/v1/link_previews`, up to 3 links) and puts the title, description and a JPEG thumbnail of at most 6 KiB into the message. Readers show what the message carries and send no request.

The instance learns the links it builds previews for. **Settings > Privacy** has the choice per account: Off, Ask (the default, a preview is built when you press **Add preview**) or Always. `FEATURE_LINK_PREVIEWS` turns the requests off for the whole instance.

A preview shows only for a link the message text has outside a spoiler. In a P2P server it also takes the Embed links permission, and text-only channels show none.

## Webhooks

A P2P server takes posts from scripts and services through incoming webhooks. Members with Manage webhooks or Manage server make them under Server settings, Webhooks.

The server's records name each webhook, its channel and its keeper: the member whose devices sign its posts. The URL lives on the keeper's own instance (`POST /api/v1/p2p/hooks/{id}/{token}`) and never enters the server.

A post waits on that instance until a device of the keeper is online, signs it as a message and acknowledges it. At most `P2P_HOOK_QUEUE_MAX` posts (100 by default) wait per webhook, for at most `P2P_HOOK_POST_HOURS` hours (72 by default). A post carries text and embeds, no files, and is refused above `P2P_HOOK_POST_BYTES` bytes (16384 by default). The instance does not filter the text.

A message shows the webhook's name and badge only when its author was the keeper and managed webhooks when it was signed. Another manager takes a webhook over from Server settings: it gets a new URL on their instance and the previous URL stops working.

Outgoing webhooks send what happens in a P2P server to a URL, when the instance has `OUTGOING_WEBHOOKS` on. The server's records name each one, its events and its keeper. The URL and the signing secret live on the keeper's own instance and never enter the server. A device of the keeper hands events to that instance (`POST /api/v1/p2p/out_hooks/{id}/events`, at most 50 a call), and the instance signs, sends and retries them like a hosted server's, with the server id as `server`. Nothing is sent while no device of the keeper is online. A server has at most 10, and an account keeps at most `P2P_OUT_HOOKS_PER_ACCOUNT` (50 by default).
