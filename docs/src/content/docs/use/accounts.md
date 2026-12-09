---
title: Accounts
description: Signing up, passwords and word passwords, backup phrases, guests, several accounts and deleting an account.
sidebar:
  order: 1
---

An account lives on one instance. It has a username and a password, and no email address or phone number.

## Signing up

Open the instance and choose Create account. A username has 1 to 100 characters, matches in any case, and can't pass for another account's name in look-alike characters. Sign-up is open, closed, or only through single sign-on, as the instance chooses.

The password is any non-empty text. A word password is the other choice: every username has a fixed set of 20 words, anyone can see that set, and the password is your pick of 7 of them, in order.

## Signing in

Each account admits one sign-in attempt every 3 seconds and 1000 a day (UTC). Past that, it stays locked until the next day. A session lasts until you sign out, unless the instance limits session age or idle time. Changing your password signs out every other session.

An account created by the instance's admin starts with a temporary password, and the app asks you to choose your own at the first sign-in.

## Encryption devices

When the instance has end-to-end encryption on, each browser you sign in on becomes an encryption device of your account. The first one makes your account's encryption key at sign-in. Every later one starts unapproved and shows Approve this device with a code: on an approved device, open Approve a device (from the palette or the alarm banner) and scan the code with the camera, pick a picture of it, or paste it. Until then, your approved devices show an alarm naming the new device, with Approve and Revoke.

Settings → Sessions → Encryption devices lists them with a fingerprint of each key. Its menus rename a device or revoke it (lost or no longer used); revoking a lost one also offers Make a new encryption key. Only approved devices can read keeps new devices out of every conversation until you approve them. Sign out all other sessions, and changing your password, can also remove the other devices' encryption access.

With a backup phrase set, an approved device offers Back up encryption keys: enter the phrase once and your account's key and your encrypted history's keys are kept on the server, sealed to the phrase. A new device can then use Use backup phrase instead of a code, and restores your encrypted history. Setting a new phrase moves the backup to it. Without a backup phrase, your encrypted history is only on your devices.

Export keys, under Encryption devices, saves the keys an approved device keeps to read your encrypted history as a `.rchatkeys` file sealed with a passphrase; Include my account key adds your account's key. Import keys opens such a file on an approved device of the same account and adds what it lacks. Forget old keys (also `/forgetkeys`) removes keys older than a week, a month, three months or a year from this device.

Verify, in a member's or a DM's menu, checks another person's key: compare the safety number, scan each other's code, or, with both of you online, compare emoji. Verified people get a green shield by their name, and a red banner in your DMs with them if their key changes. The dialog lists their devices; Block device holds your messages while that device is in the conversation. Send only to verified devices, under Encryption devices, holds messages while anyone in the conversation isn't verified.

Signing in again in the same browser reuses its device. Tick Shared computer at sign-in on a computer others use: its keys open only while that session lasts, and the server revokes the device when the session ends. Without it, the keys stay in that browser after the session ends, until the device is used again, revoked, or unused for `E2EE_DEVICE_IDLE_DAYS` (default 90).

## Backup phrase

Settings → Profile → Sign-in sets a backup phrase, when the instance allows it. Signing in with the phrase sets a new password and signs out every other session. Without a backup phrase or a linked sign-in provider, a lost password can only be reset by the instance's admin.

## Profile

Settings → Profile → Your profile holds the display name, picture, avatar, banner and about me. Upload picture takes a PNG, JPEG, GIF or WebP image and a square crop of it. The identicon or color avatar stays and shows while the picture loads. Settings → General → Profile pictures chooses what this device draws for everyone: pictures, each person's own identicon or color, identicons for all, or colors for all. The command palette has the same choice under Profile pictures. An animated GIF, WebP or PNG keeps its animation. Settings → General → Animate pictures plays animations while the pointer is over a picture or its row and while that person speaks (the default), always, or never. Reduced motion shows the first frame. A P2P identity has its own picture (see [Files](/docs/p2p/files/)). Members can also set a name, picture, avatar, banner and description for one server, where the server and the instance allow it. Who sees your profile and can find you by name is under Settings → Privacy.

## Guests

On instances that allow it, Continue as a guest on the sign-in page opens servers that anyone can read, without an account. Guests read and get live updates. They send text and join voice only in servers whose managers turned that on, on sites that allow it. Guests stay out of the online member list.

## Several accounts and instances

The app holds several accounts, on one instance or many, side by side. The account switcher (Ctrl+Shift+L, or ⌘+Shift+L on Apple devices) moves between them. Add an instance from the server rail.

## Move to another device

Settings → Sync config → Move to another device brings your accounts, their settings and your P2P identities to a new device. The sign-in page and the P2P identity setup have Move from another device.

The new device shows a QR code and an 8-character code. The old device scans the QR code, or you type the code there. Both devices then show the same numbers: 6 digits after a scan, 8 after a typed code. Tap Matches on both. If the numbers differ, tap Doesn't match and start again with a new code.

On the old device, choose the accounts and P2P identities to move. Include downloaded attachments is off by default. The new device lists what it will receive and asks before it replaces a P2P identity it already holds.

Each account's site gives the new device its own session, listed as Moved from another device under Settings → Sessions. Passwords, session tokens, backup phrases and encryption keys are never sent. If the old device is approved for encrypted messages, it approves the new one during the move.

Both devices show each part with its size, speed and time left, and say which path the move uses: through this site (up to `DEVICE_MOVE_RELAY_MIB`, default 1 GiB, or `DEVICE_MOVE_RELAY_ANON_MIB`, default 64 MiB, when the old device has no account on that site) or direct between your devices (no limit). Pause and Resume work on either device. After a dropped connection or a reload the move goes on from the parts already applied.

P2P on the old device pauses after the move, as it does after exporting a `.rchat` file. An account whose site has moves turned off shows Sign in yourself, and the rest still move.

The site that relays a move sees both devices' addresses, the sizes and the timing. It cannot read what is sent.

## Deleting your account

Settings → Profile → Sign-in deletes the account after 14 days and signs it out everywhere. Signing in again within those days keeps it. After 14 days the account, its messages and its direct messages are deleted.
