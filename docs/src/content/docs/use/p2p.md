---
title: P2P contacts and servers
description: P2P identities, contacts, DMs, P2P servers, calls and files that live on your devices.
sidebar:
  order: 6
---

P2P chats live on the devices of the people in them. The instance helps devices find each other and never stores or reads the messages. P2P is on unless the site admin turned it off (`FEATURE_P2P`). The [P2P protocol](/docs/p2p/identities/) pages describe how it works.

## Your P2P identity

The Peer-to-peer tile in the server rail opens your P2P contacts. The first time, Add a P2P identity creates one on this device, with a recovery phrase or without one. The identity is stored in this browser: to move it to another device, export an encrypted copy from Settings → Sync config. Safari on iPhone and iPad may delete site data after 7 days without a visit, and an installed app keeps it longer.

An account can show an account badge on its P2P identity ("Confirmed as alice@host"), signed by its instance.

Settings → P2P → When people reply to me tells your contacts and the members of your P2P servers whether replies to your messages start with the ping on or off.

## Contacts and DMs

Add contact takes another person's code (Show my code shows yours, also as a QR code). The contact gets a request and sees it the next time you are both online. Accepting it makes you contacts, and you can start a P2P DM. Requests from people you haven't added land in Message requests, where you accept, ignore or block them.

Verify a contact by comparing safety numbers, scanning each other's QR code, or, with both of you online, comparing emoji. A contact who shows a new key is marked "New key: verify before you trust it".

## P2P servers

Create or join a P2P server from the server rail. A P2P server has channels, roles, permissions, threads, pins, reactions, voice and moderation like a hosted server. Invite people makes an invite code (shown as a QR code too), and Join with a code joins one. Members sync with each other directly: a server stays available while any member who holds it is online.

In a channel message, type `@` to choose a person or role. The channel’s **Mention everyone and roles** permission also lets you use `@everyone`, `@here` and any role. With **Allow anyone to mention this role** enabled, every member who can post there can mention that role. An encrypted `@here` reaches devices that receive the message within one minute of its timestamp. In a thread, personal mentions and replies can notify members.

## Calls and files

P2P DMs and P2P servers have voice and video calls and file attachments, all between devices. A file stays on the sender's device and moves straight to the people who open it, in 1 MiB blocks checked against their hash. Members you connect with can see your IP address unless you use relay only (Settings → General → Connection helpers).

While someone fetches a file you sent, its card reads **Sending to 1 person** (or the number of people) with the share they have. The line goes away when they have the file, stop the download or disconnect.

Hosted channels and DMs can carry P2P attachments too, when the instance allows them: the message goes through the instance, and the file stays in the sender's browser while it is open.

When forwarding a P2P message to a hosted conversation, open **Forward options** to choose **Include attachments**. Files start off. If you turn them on, **Upload and forward** decrypts a copy on your device and uploads it to the selected conversation. People there can download the files. Choosing **Copy text** sends only the text.

## Storage

Everything P2P is in this browser's storage, per instance and account. Settings → P2P shows your identity, devices, files and the storage they take on this device. The menu of the P2P contacts page removes P2P data from this browser.
