---
title: Files
description: How P2P attachments move between devices, in P2P chats and in chats on an instance.
sidebar:
  order: 4
---

P2P files never touch the instance. They stay in the sender's browser and move straight to the people who open them.

## In P2P DMs and P2P servers

A file is split into 1 MiB blocks and named by a root hash over the block hashes (`blobs.ts`). The message that carries it signs that hash. Blocks move over a separate encrypted pipe per session (`rcp1b`), opened when a file moves, and transfers never hold up chat. Every block is checked against its hash before it is stored. A download can take blocks from several holders at once, and it resumes after a disconnect or a reload.

Before a file is hashed, the sending device takes the photo details out of JPEG, PNG, WebP, GIF, HEIF, AVIF and JPEG XL files (`photo_details.ts`). It runs the code the instance runs on uploads (`crates/media-strip`), built as its own module and fetched when the first file is attached. The root hash covers the cleaned bytes. A photo that the module cannot read is refused with a message on the file. With Settings → Privacy → Keep photo details on, files go out as they are.

A holder serves a file only to a contact who shares a conversation with a live message that carries it, and checks that again for every block. A deleted message stops its file from being served. The sender makes thumbnails, and the receiver checks them again before it shows one.

## File expiry in P2P servers

A P2P server keeps its files until they are removed. A member with Manage server sets another time in Server settings → Files, from 1 hour to 365 days, stored in the server's `files` register as `keep` seconds.

The time counts from when a message was posted and covers the files already in the server. Each device removes a file once every message that carries it is past the time, the sender's copy included, when the app starts and every hour after that. The message then shows "This file expired", and a request for the file is answered as missing.

P2P DMs keep their files. The instance's `UPLOAD_EXPIRY_MAX_DAYS` applies to uploads on the instance only.

## Profile pictures

A P2P identity sets a picture in Settings → P2P, and one per P2P server in its server profile. The device crops the image and makes 128 and 512 pixel files of at most 256 KiB each, as an instance does for an upload. The profile names both files by hash: `pic` beside the signed profile sent to contacts and in the `profile` write of each server, and `rpic` for a picture of one server. Only the device that made a picture serves its files: to the mutual contacts of its owner, and to the joined members of a server that shows it. A hash that someone else names as their picture fetches nothing from a device that holds that file for another reason. A receiver shows a file only when its bytes are a PNG or JPEG image. An animated picture adds `a`, a 128 pixel animated GIF of at most 1 MiB, fetched when it first plays.

A P2P server's picture is the `pic` field of its `about` register, written by a member with Manage server. The device that set it serves its files to the joined members.

## In channels and DMs on an instance

With `P2P_ATTACHMENTS` on, people can attach P2P files to messages in channels and DMs of the instance. The message goes through the instance, and the file stays in the sender's tab:

1. The sender's tab announces the files it holds with the `p2p_hosting` WebSocket frame.
2. A reader asks with `p2p_peer` for the message's file. The instance checks that the reader may see the message and answers with the hoster's peer id and a short-lived download token.
3. The reader's browser connects to the hoster's tab over WebRTC and downloads the file, which the hoster serves only with a valid token.

A file is available while the sender is online and still holds it. The sender picks an expiry when sending, or keeps it until removed. Uploads to the instance itself follow its upload limits and file expiry.

The sender's tab takes the photo details out of a P2P attachment before it hashes and announces the file, as it does in P2P chats. The instance does the same to a file uploaded to it before it stores, measures or encrypts the file. The `details=keep` parameter of `POST /api/v1/media` stores a photo as sent. The instance receives only the ciphertext of a file for an encrypted message. The sending device cleans that file before it seals it.

## Connections and privacy

A direct WebRTC connection shows each side the other's IP address. With connection helpers off, devices connect only directly. With a relay (the instance's built-in relay, or your own TURN servers), media and files may pass through it, still encrypted. Settings → General → Connection helpers chooses between them.
