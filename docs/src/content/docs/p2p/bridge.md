---
title: Widget bridge
description: The member device an instance runs to publish P2P servers, and the pipe connecting members to the bridge.
sidebar:
  order: 6
---

An instance can run a bridge: a P2P member device without a screen, started beside the server. A P2P server that lists the bridge is published on the bridge's instance. The bridge is the only part of an instance that holds P2P content.

## Publishing a server

A member with Manage server opens Server settings → Guests and frames and chooses Publish, or uses Publish on the server's menu. The app then does three things:

1. Lists the bridge's identity in the server's `visitors` register (`bridges`, at most 4).
2. Makes a single-device invite code lasting 10 minutes.
3. Sends the code to `POST /api/v1/bridge/join`.

The bridge joins with the code and stays only if a member with Manage server created the code. A code from anyone else makes the bridge leave and delete received data. The bridge also leaves if the server does not list the bridge within a minute of joining.

The bridge keeps a full copy of the server, like any member device, and instance operators can read the copy. If the server's `store` register enables encrypted storage, the bridge's store is sealed too.

Stop publishing removes the bridge from `bridges`, causing the bridge to leave and delete the local copy. Banning or kicking the bridge also makes the bridge leave and delete the copy.

## The `visitors` register

`{bridges, read, chat, voice, members}`, written by a member with Manage server and read at display. `bridges` holds identity keys. `read`, `chat` and `voice` are off unless written as `true`. `members` is on unless written as `false`. A malformed field counts as unset. Writers keep fields they do not know, and an upgrade carries the register into the new copy.

## Reading from outside

"Anyone can read this server" in Guests and frames writes `read`. While `read` is on, non-members read the server at `/room/<publication id>` on the instance (copied by Copy public link).

Reading requires three admin switches: `p2p`, `widget_bridge` and `public_reading`. A visitor without an account also requires `guests_enabled`. With one of them off, the address answers 404.

Visitors see the text channels visible to a member without roles, plus voice channels while guest voice is on. Channels with View channels denied for @everyone and restricted channels stay hidden. Sensitive channels open after the viewer confirms on the current device.

Earlier messages show where @everyone holds Read history. Other channels show only the messages that arrive while the visitor has the channel open.

`members: false` hides the member count from visitors. People who join with an invite still sync the member list.

The instance serves visitors through `GET /api/v1/rooms/{publication}` and `GET /api/v1/rooms/{publication}/channels/{channel}/messages`, 50 messages a page. The bridge answers both. The instance neither filters nor stores message text. Files, reactions, polls and system lines are left out.

New messages reach visitors as `room_content` events on the realtime connection, after a `room_follow` frame names the publication. One connection follows at most 20 publications.

## Guest chat

"Guests can send messages" in Guests and frames writes `chat`. While both `chat` and `read` are on, a guest without an account can send text in channels where a member without roles may send, from the public link or a Public chat frame.

Guest chat requires the admin switches of reading plus `guests_enabled` and `guest_chat_enabled`. Signed-in accounts that are no members only read.

The guest posts through `POST /api/v1/rooms/{publication}/channels/{channel}/guest-messages`. The instance keeps a session per guest and asks the bridge to post. The bridge posts under the bridge's identity with the guest's 16-character id in the message's `g` field. Member devices display the sender as "Guest" followed by the first four characters of the id. A guest-attributed post shows only while authored by a listed bridge in a channel where guests may send; otherwise the post shows as the author's message.

The instance filters none of the text. Slow mode applies to each guest on their own. There are no files, reactions, edits or replies in threads for guests.

Pause guest posting on a guest's message (Timeout members) writes the `guest_mod` register: `{g, chat_until, voice_until, muted_until, reason}`, times in Unix milliseconds. A pause lasts 10 minutes. The bridge refuses the guest's text and reports the pause to the instance, which also refuses new guest sessions from the guest's address until the pause expires.

## Guest voice

"Guests can use voice" in Guests and frames writes `voice`. While both `voice` and `read` are on, a guest without an account can join the voice channels where a member without roles may view and connect, from the public link or a Voice room frame. Guests send audio only.

Guest voice requires the admin switches of reading plus `guests_enabled`, `guest_voice_enabled` and `calls`. Signed-in accounts that are no members only read.

The guest joins with a `room_voice_join` frame on the realtime connection. The instance asks the bridge, which seats the guest and tells the server's members in `gvguest` frames: `{room, ch, g, on, n, h}`. A member device takes a guest only from a bridge the server lists, while `visitors.voice` is on, the channel takes calls and a member without roles may connect there. The guest's audio plays where a member without roles may speak.

The media runs between the guest and each member. A member device that has a relay connects to a guest through the relay only. The negotiation passes through the instance and the bridge, in `gvrtc` frames that carry the guest's id.

On a guest's row or tile in the voice channel, Mute for everyone (Timeout members) and Disconnect (Kick) write the `guest_mod` register. A mute lasts 24 hours, a disconnect keeps the guest out of voice for 10 minutes. The bridge reports both actions to the instance, which applies them to the guest's address too.

## Frames

A published server can be embedded in other sites. A member with Manage server adds a frame under Server settings → Guests and frames → Frames, or through Widgets on the server's menu. Each frame names one channel, an access mode, an enabled flag, and up to 20 parent origins. A server has at most 50 frames.

| Mode              | Shows                                                                                                |
| ----------------- | ---------------------------------------------------------------------------------------------------- |
| Public read-only  | A text channel visitors read, while "Anyone can read this server" is on.                             |
| Public chat       | A public read-only text channel, plus a text box for guests when guest chat and the composer are on. |
| Private read link | Any text channel the bridge views, to whoever has the link. The link needs a parent origin.          |
| Voice room        | A voice channel visitors see; guests may join while guest voice is on.                               |

Every frame requires the admin switches `widgets`, `p2p` and `widget_bridge`. The public modes and the voice room also require `public_reading`, and a private read link requires `widget_read_links`. A viewer without an account requires `guests_enabled`. A server has no members-only frame.

The frames are kept in the server's `frame` register, one record per frame: `{id, ch, mode, on, composer, origins, rev}`. The bridge reports frames to the instance, which assigns each frame an id starting with `r` and a secret for frame sessions and the read key. A member with Manage server reads the embed addresses from the bridge with a `wbkey` request. New link raises `rev`, ending the frame's sessions and read key; removing a parent origin also ends them.

A frame page fetches the channel from the bridge on every read. The instance filters none of the text and shows no link previews.

## How members reach the bridge

The bridge has no WebRTC. A member device opens a WebSocket to `GET /api/v1/p2p/pipe` on the device's instance, and the server passes the frames to the bridge. Both ends run the standard P2P handshake and encryption. The server reads none of the frames.

The bridge reaches a device with a `PIPE` message on the device's PeerJS signaling connection. The device answers by opening a pipe. Apps that do not support `PIPE` ignore the message.

A device connects to a bridge only after verifying `GET /api/v1/bridge` against the device's instance keys. The member list labels the verified bridge "Widget bridge (host)". A regular member who picks that display name renders like any other member.

Members on other instances do not connect to the bridge. They sync with the server's other members as before.

## Running the bridge

Run `server bridge` as one process with a persistent, private data directory. The container accepts `/app/start.sh bridge` as its command. Use the same `BRIDGE_SECRET` on the server and bridge, or mount it as a file and set `BRIDGE_SECRET_FILE`. Keep the connection to the server on loopback or a private network. The bridge listens on no port.

On the private WebSocket upgrade, the bridge offers `X-RChat-Bridge: rchat.bridge.v1`. If the server echoes it, both ends send Protobuf controls defined in `proto/rchat/p2p/v1/bridge.proto` under the reserved pipe number `0xffffffff`. Older versions keep using JSON controls. The server forwards encrypted member frames unchanged in either case.

When upgrading from the Bun bridge, stop the old process, keep its entire `BRIDGE_DATA_DIR` volume, and start the new process with that volume. The first start imports the identity, contacts, rooms, codes and publication list into `member/` and leaves the old SQLite files in place. Keep a member online while the bridge retrieves room history. Once created, the new store stays authoritative. If the original identity cannot be read, startup stops so you can restore the data before retrying.

| Setting                     | Default                             | Meaning                                                                                                           |
| --------------------------- | ----------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| `BRIDGE_ENABLED`            | `false`                             | The start script runs the bridge beside a single server process that has `PEERJS_BUILTIN` on.                     |
| `WIDGET_BRIDGE`             | off                                 | The admin switch. Off: publishing answers 404, and no pipe opens. Published servers and the bridge's copies stay. |
| `WIDGET_BRIDGE_SERVERS_MAX` | 50                                  | Servers the bridge joins.                                                                                         |
| `BRIDGE_SECRET`             | made per start                      | Shared secret used by the bridge to open `/api/v1/internal/bridge/link`.                                          |
| `BRIDGE_API_URL`            | `http://127.0.0.1` on `SERVER_PORT` | Where the bridge reaches the server.                                                                              |
| `BRIDGE_DATA_DIR`           | `/data/bridge`                      | The bridge's identity and server copies, in the encrypted member store.                                           |

Block external access to `/api/internal/` and `/api/v1/internal/` at the reverse proxy. The bundled `deploy/nginx.conf` returns 404 on both paths.

The site admin sees the published servers under Admin → Servers → Published P2P servers: names and what visitors may do. Remove ends a publication. Both are written to the audit log.
