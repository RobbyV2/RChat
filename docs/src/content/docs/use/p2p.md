---
title: P2P contacts and servers
description: P2P identities, contacts, DMs, P2P servers, calls and files that live on your devices.
sidebar:
  order: 6
---

P2P chats live on the participants' devices. The instance helps devices find each other and never stores or reads messages. P2P is on unless the site admin disables `FEATURE_P2P`. The [P2P protocol](/docs/p2p/identities/) pages describe the protocol details.

## Your P2P identity

The Peer-to-peer tile in the server rail opens your P2P contacts. The first time, Add a P2P identity creates an identity on this device, with or without a recovery phrase. The identity is stored in this browser; to move an identity to another device, export an encrypted copy from Settings → Sync config. Safari on iPhone and iPad may delete site data after 7 days without a visit, while an installed app retains data longer.

An account can show an instance-signed account badge ("Confirmed as alice@host") on a P2P identity.

Settings → P2P → When people reply to me tells your contacts and the members of your P2P servers whether replies to your messages start with the ping on or off.

## Contacts and DMs

Add contact takes another person's code (Show my code shows yours, also as a QR code). The contact receives the request next time you are both online. Accepting the request makes you contacts and enables P2P DMs. Requests from people you haven't added land in Message requests, where you accept, ignore or block them.

Verify a contact by comparing safety numbers, scanning each other's QR code, or, with both of you online, comparing emoji. A contact who shows a new key is marked "New key: verify before you trust it".

## P2P servers

Create or join a P2P server from the server rail. A P2P server has channels, roles, permissions, threads, pins, reactions, voice and moderation like a hosted server. Invite people makes an invite code (shown as a QR code too), and Join with a code joins a server. Members sync directly: a server stays available while any member holding the server is online.

In a channel message, type `@` to choose a person or role. The channel’s **Mention everyone and roles** permission also lets you use `@everyone`, `@here` and any role. With **Allow anyone to mention this role** enabled, every member who can post in the channel can mention the role. An encrypted `@here` reaches devices that receive the message within one minute of the message timestamp. In a thread, personal mentions and replies can notify members.

## Calls and files

P2P DMs and P2P servers have voice and video calls and file attachments, all between devices. A file stays on the sender's device and moves straight to recipients who open the file, in 1 MiB blocks verified by hash. Members you connect with can see your IP address unless you require a relay in **Settings → General → Voice and P2P**. If you use a browser proxy, enable **I use a proxy** in **Settings → Network** to require TCP or TLS relays across accounts.

While someone fetches a file you sent, the file card reads **Sending to 1 person** (or the number of people) with progress. The status clears when recipients finish downloading, cancel or disconnect.

Hosted channels and DMs can carry P2P attachments too, when the instance allows them: the message goes through the instance, and the file stays in the sender's browser while the tab stays open.

When forwarding a P2P message to a hosted conversation, open **Forward options** to choose **Include attachments** (off by default). With attachments on, **Upload and forward** decrypts a copy on your device and uploads the files to the selected conversation so members can download them. Choosing **Copy text** sends only the text.

## Storage

Everything P2P is in this browser's storage, per instance and account. Settings → P2P shows your identity, devices, files and the storage they take on this device. The menu of the P2P contacts page removes P2P data from this browser.
