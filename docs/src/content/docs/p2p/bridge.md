---
title: Widget bridge
description: The member device an instance runs to publish P2P servers, and the pipe that connects members to it.
sidebar:
  order: 6
---

An instance can run a bridge: a P2P member device without a screen, started beside the server. A P2P server that lists the bridge is published on that instance. The bridge is the only part of an instance that holds P2P content.

## Publishing a server

A member with Manage server opens Server settings → Guests and frames and chooses Publish, or uses Publish on the server's menu. The app then does three things:

1. It lists the bridge's identity in the server's `visitors` register (`bridges`, at most 4).
2. It makes an invite code that lets in one device and lasts 10 minutes.
3. It sends the code to `POST /api/v1/bridge/join`.

The bridge joins with the code. It stays only when the code was made by a member who holds Manage server. A code from anyone else makes it leave and delete what it received. It also leaves a server that does not list it within a minute of joining.

The bridge keeps a copy of everything the server holds, like any member device. The people who run the instance can read that copy. A server whose `store` register turns on encrypted storage is sealed in the bridge's store too.

Stop publishing takes the bridge off the list. The bridge then leaves and deletes its copy. A ban or a kick has the same effect.

## The `visitors` register

`{bridges, read, chat, voice, members}`, written by a member with Manage server and read at display. `bridges` holds identity keys. `read`, `chat` and `voice` are off unless written as `true`. `members` is on unless written as `false`. A malformed field counts as unset. Writers keep fields they do not know, and an upgrade carries the register into the new copy.

## Reading from outside

"Anyone can read this server" in Guests and frames writes `read`. While it is on, people who are no members read the server at `/room/<publication id>` on the instance. Copy public link gives that address.

Reading requires three admin switches: `p2p`, `widget_bridge` and `public_reading`. A visitor without an account also requires `guests_enabled`. With one of them off, the address answers 404.

Visitors see the text channels that a member without roles views. A channel with View channels denied for @everyone, a restricted channel and a voice channel stay hidden. A channel marked sensitive opens after the viewer agrees on that device.

Earlier messages show where @everyone holds Read history. Other channels show only the messages that arrive while the visitor has the channel open.

`members: false` hides the member count from visitors. People who join with an invite still sync the member list.

The instance serves visitors through `GET /api/v1/rooms/{publication}` and `GET /api/v1/rooms/{publication}/channels/{channel}/messages`, 50 messages a page. The bridge answers both. The instance filters none of the text and stores none of it. Files, reactions, polls and system lines are left out.

New messages reach visitors as `room_content` events on the realtime connection, after a `room_follow` frame names the publication. One connection follows at most 20 publications.

## How members reach the bridge

The bridge has no WebRTC. A member device opens a WebSocket to `GET /api/v1/p2p/pipe` on its own instance, and the server passes the frames to the bridge. Both ends run the same handshake and encryption as any P2P connection. The server reads none of the frames.

The bridge reaches a device with a `PIPE` message on the device's PeerJS signaling connection. The device answers by opening a pipe. Apps that do not know `PIPE` ignore it.

A device connects to a bridge only after it checked the instance's signed statement from `GET /api/v1/bridge` against the keys of its own instance. The member list shows that member as "Widget bridge (host)". A member who only chose that name shows like everyone else.

Members on other instances do not connect to the bridge. They sync with the server's other members as before.

## Running it

| Setting                     | Default                             | Meaning                                                                                                           |
| --------------------------- | ----------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| `BRIDGE_ENABLED`            | `false`                             | The start script runs the bridge beside a single server process that has `PEERJS_BUILTIN` on.                     |
| `WIDGET_BRIDGE`             | off                                 | The admin switch. Off: publishing answers 404, and no pipe opens. Published servers and the bridge's copies stay. |
| `WIDGET_BRIDGE_SERVERS_MAX` | 50                                  | Servers the bridge joins.                                                                                         |
| `BRIDGE_SECRET`             | made per start                      | The bridge shows it to open its link at `/api/internal/bridge/link`.                                              |
| `BRIDGE_API_URL`            | `http://127.0.0.1` on `SERVER_PORT` | Where the bridge reaches the server.                                                                              |
| `BRIDGE_DATA_DIR`           | `/data/bridge`                      | The bridge's identity and its copies, in SQLite files.                                                            |

Reverse proxies block `/api/internal/` (the bundled `deploy/nginx.conf` answers 404). The bridge listens on no port.

The site admin sees the published servers under Admin → Servers → Published P2P servers: names and what visitors may do. Remove ends a publication. Both are written to the audit log.
