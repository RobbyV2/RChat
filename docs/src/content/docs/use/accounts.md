---
title: Accounts
description: Signing up, passwords and word passwords, backup phrases, guests, several accounts and deleting an account.
sidebar:
  order: 1
---

An account lives on one instance, with a username and password and no email address or phone number.

## Signing up

Open the instance and choose **Create account**. A username has 1 to 100 characters, matches in any case, and can't pass for another account's name in look-alike characters. The instance can open registration, require a code, offer only single sign-on or close registration.

If you received a private sign-up link, open it on the intended instance. If you received just the code, enter it when prompted or choose **Have a registration code?**. Review the account label and any servers you will join before choosing a password. Ask the people who run the site for a new code if yours has expired or run out of uses.

The password is any non-empty text. A word password is the other choice: every username has a fixed set of 20 public words, and the password is your pick of 7 words in order.

## Signing in

Each account admits one sign-in attempt every 3 seconds and 1000 a day (UTC); past 1000 attempts, the account stays locked until the next UTC day. A session lasts until you sign out, unless the instance limits session age or idle time. Changing your password signs out every other session.

An account created by the instance's admin starts with a temporary password, and the app asks you to choose your own at the first sign-in.

## Encryption devices

When the instance has end-to-end encryption on, each browser you sign in on becomes an encryption device of your account. The first browser creates your account's encryption key at sign-in. Every later browser starts unapproved and shows Approve this device with a code: on an approved device, open Approve a device (from the palette or the alarm banner) and scan the code with the camera, pick an image of the code, or paste the code. Until approved, your approved devices show an alarm naming the new device, with Approve and Revoke.

Settings → Security → Encryption devices lists your devices with a key fingerprint. Each device's menu lets you rename or revoke the device (lost or no longer used); revoking a lost device also offers Make a new encryption key. Only approved devices can read keeps new devices out of every conversation until you approve them. Sign out all other sessions, and changing your password, can also remove the other devices' encryption access.

With a backup phrase set, an approved device offers Back up encryption keys: enter the phrase once and your account's key and encrypted history keys are kept on the server, sealed to the phrase. A new device can then choose Use backup phrase instead of a code and restore your encrypted history. Setting a new phrase re-seals the backup to the new phrase. Without a backup phrase, your encrypted history is only on your devices.

Export keys, under Encryption devices, saves an approved device's history keys to a passphrase-sealed `.rchatkeys` file; Include my account key adds your account's key. Import keys opens a `.rchatkeys` file on an approved device for the account and adds any missing keys. Forget old keys (also `/forgetkeys`) removes keys older than a week, a month, three months or a year from this device.

Verify, in a member's or a DM's menu, checks another person's key: compare the safety number, scan each other's code, or, with both of you online, compare emoji. Verified people get a green shield by their name, and a red banner in your DMs with them if their key changes. The dialog lists their devices; Block device holds your messages while the blocked device is in the conversation. Send only to verified devices, under Encryption devices, holds messages while anyone in the conversation isn't verified.

Signing in again in a browser reuses the browser's existing device. Tick Shared computer at sign-in on a shared computer so keys stay unlocked only during the session and the server revokes the device on sign-out. Without Shared computer, keys stay in the browser after sign-out until reused, revoked, or unused for `E2EE_DEVICE_IDLE_DAYS` (default 90).

## Backup phrase

Save a backup phrase in **Settings → Security** if your site allows it. **Recover with a backup phrase** resets your password and signs out your other sessions. With [two-factor authentication](/docs/use/security/) on, resetting a password with the phrase also takes an authenticator code. Without a backup phrase or a linked sign-in provider, a lost password can only be reset by the instance's admin.

## Profile

Settings → Profile → Your profile holds the display name, picture, avatar, banner and about me. Upload picture takes a square crop of a PNG, JPEG, GIF or WebP image. The identicon or color avatar stays and shows while the picture loads. Settings → General → Profile pictures (and Profile pictures in the command palette) chooses what this device draws for everyone: pictures, each person's own identicon or color, identicons for all, or colors for all. Animated GIF, WebP and PNG uploads keep animation. By default, up to eight visible animated pictures play at a time. In **Settings → General → Animate pictures**, choose **When pointed at** to play pictures on hover, focus, or while someone speaks, or choose **Never**. Reduced motion shows the first frame. A P2P identity has a separate picture (see [Files](/docs/p2p/files/)). Members can also set a per-server name, picture, avatar, banner and description when allowed by the server and instance. Who sees your profile and can find you by name is under Settings → Privacy.

## Guests

On instances that allow guests, Continue as a guest on the sign-in page opens public servers without an account. Guests read and get live updates, and can send text or join voice only in servers whose managers enabled guest access on sites that allow guest chat or voice. Guests stay out of the online member list.

## Several accounts and instances

The app holds several accounts, on one instance or many, side by side. The account switcher (Ctrl+Shift+L, or ⌘+Shift+L on Apple devices) moves between them. Add an instance from the server rail.

## Move to another device

Settings → Sync config → Move to another device brings your accounts, their settings and your P2P identities to a new device. The sign-in page and the P2P identity setup have Move from another device.

The new device shows a QR code and an 8-character code. The old device scans the QR code, or you type the code on the old device. Both devices then show matching numbers: 6 digits after a scan, 8 after a typed code. Tap Matches on both. If the numbers differ, tap Doesn't match and start again with a new code.

On the old device, choose the accounts and P2P identities to move. Include downloaded attachments is off by default. The new device previews incoming items and confirms before overwriting an existing P2P identity.

Each account's site gives the new device a session listed as Moved from another device under Settings → Security. Passwords, session tokens, backup phrases and encryption keys are never sent. An approved old device approves the new device for encrypted messages during the move.

Both devices show each part's size, speed and time left, plus the transfer path: through the site (up to `DEVICE_MOVE_RELAY_MIB`, default 1 GiB, or `DEVICE_MOVE_RELAY_ANON_MIB`, default 64 MiB, when the old device has no account on the site) or direct between your devices (no limit). Pause and Resume work on either device. After a dropped connection or a reload the move resumes from the parts already applied.

P2P on the old device pauses after the move, just as after exporting a `.rchat` file. An account whose site has moves turned off shows Sign in yourself, and the rest still move.

The site relaying a move sees both devices' addresses, sizes and timing, but cannot read transferred data.

## Deleting your account

Settings → Profile → Sign-in schedules account deletion in 14 days and signs out all sessions. Signing in again within 14 days cancels deletion. After 14 days the account, messages and direct messages are deleted.
