---
title: Files
description: How P2P attachments move between devices, in P2P chats and in chats on an instance.
sidebar:
  order: 4
---

P2P files never touch the instance. They stay in the sender's browser and move straight to the people who open them.

## In P2P DMs and P2P servers

A file is split into 1 MiB blocks and named by a root hash over the block hashes (`crates/p2p-proto/src/hashing.rs`). The shared transfer code lives in `crates/p2p/src/files`. The message carrying the file signs the root hash. Blocks move over a separate encrypted pipe per session (`rcp1b`), opened when a file moves, so transfers never hold up chat. Every block is verified against the block hash before storing. Downloads can fetch blocks from several holders at once and resume after a disconnect or reload.

Before a file is hashed, the sending device strips photo details from JPEG, PNG, WebP, GIF, HEIF, AVIF and JPEG XL files (`photo_details.ts`). The device runs `crates/media-strip` (also used on instance uploads), built as a separate module fetched when the first file is attached. The root hash covers the cleaned bytes. A photo that the module cannot read is refused with a message on the file. With Settings → Privacy → Keep photo details on, files go out as they are.

A holder serves a file only to a contact who shares a conversation containing a live message with the file, rechecking on every block. Deleting a message stops serving the file. The sender creates thumbnails, and the receiver validates each thumbnail before display.

## File expiry in P2P servers

A P2P server keeps files until removed. A member with Manage server sets another time in Server settings → Files, from 1 hour to 365 days, stored in the server's `files` register as `keep` seconds.

The time counts from when a message was posted and covers files already in the server. Each device removes a file (including the sender's copy) once every message referencing the file has expired, checked at app startup and hourly. The message then shows "This file expired", and a request for the file is answered as missing.

P2P DMs keep their files. The instance's `UPLOAD_EXPIRY_MAX_DAYS` applies to uploads on the instance only.

## Profile pictures

A P2P identity sets a picture in Settings → P2P, and one per P2P server in the server profile. The device crops the image and makes 128 and 512 pixel files of at most 256 KiB each, as an instance does for an upload. The profile names both files by hash: `pic` beside the signed profile sent to contacts and in the `profile` write of each server, and `rpic` for a picture of one server. Only the device that created a picture serves the image files—to the owner's mutual contacts and to joined members of a server showing the picture. Naming someone else's hash as a picture fetches nothing from a device holding the file for another reason. A receiver renders a picture only if the bytes are a valid PNG or JPEG. An animated picture adds `a`, a 128 pixel animated GIF of at most 1 MiB, fetched when the animation first plays.

A P2P server's picture is the `pic` field of the `about` register, written by a member with Manage server. The device that set the picture serves the image files to joined members.

## In channels and DMs on an instance

With `P2P_ATTACHMENTS` on, people can attach P2P files to messages in channels and DMs of the instance. The message goes through the instance, and the file stays in the sender's tab:

1. The sender's tab announces hosted files with the `p2p_hosting` WebSocket frame.
2. A reader asks with `p2p_peer` for the message's file. The instance checks that the reader may see the message and answers with the hoster's peer id and a short-lived download token.
3. The reader's browser connects to the hoster's tab over WebRTC and downloads the file, which the hoster serves only with a valid token.

A file stays available while the sender is online and holds the file. The sender picks an expiry when sending, or keeps the file until removed. Uploads to the instance follow the instance's upload limits and file expiry.

The sender's tab strips photo details from a P2P attachment before hashing and announcing the file, just as in P2P chats. The instance strips photo details from uploaded files before storing, measuring or encrypting them. Passing `details=keep` to `POST /api/v1/media` keeps photo details intact. For an encrypted message, the instance receives only ciphertext; the sending device strips photo details before sealing the file.

## Connections and privacy

A direct WebRTC connection shows each side the other's IP address. With connection helpers off, automatic connections need a direct path. Enabling **I use a proxy** under **Settings → Network** blocks direct connections and requires a TCP or TLS relay. With a relay (the instance's built-in relay, or your own TURN servers), media and files may pass through the relay, still encrypted. You can choose a relay under **Settings → General → Voice and P2P**.
