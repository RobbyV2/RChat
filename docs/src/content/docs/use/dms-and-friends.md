---
title: DMs and friends
description: Direct messages, the self DM, friends and friend requests, privacy choices and blocking.
sidebar:
  order: 4
---

## Direct messages

A DM is a conversation between two accounts on one instance. Every account also has a self-DM for notes. Opening a DM with someone creates the conversation on first open. DMs support replies, reactions, edits, pins, files, polls and calls. Closing a DM hides the conversation from your list until a new message or your next DM to the person reopens the thread.

The instance can limit who starts DMs (everyone, friends or nobody). Existing conversations keep working.

## Voice messages

Choose **Record voice message** in the composer. On a narrow screen, look under **Add to message**. Allow microphone access, then choose **Stop recording**. Listen to the result, record again or choose **Attach recording**. You can add text or remove the recording before you send. Canceling discards the take.

Recording is available in chats that allow audio files, in Letters, and on profiles that accept audio posts. The recorder stops at ten minutes or the attachment limit, whichever comes first. If your browser cannot record, you can attach a supported audio file instead.

Select Play to listen. Use the progress bar to seek or change the playback speed. Right-click or press and hold an audio message and choose **View transcript** to [read it on this device](/docs/use/voice-and-video/#transcription-and-live-captions).

## Letters

Open **Inbox → Letters** and choose **New letter** to start a conversation with a subject. Enter local usernames or addresses such as `alex@example.org` for another instance. Check the To, Cc and Bcc fields before sending. Bcc recipients are hidden from the other recipients. An address on another instance can take time to reach, even after the letter has been queued.

**Reply** answers the sender of a received letter. **Reply all** includes the visible recipients. A blind copy offers only **Reply** so you can keep your address private. Replying to an earlier message starts a branch. Use **Timeline** to read all replies or **By branch** to follow one path.

Use **Sent** to find your outgoing letters and **Requests** to review new contacts. **Archive** files a conversation away. **Leave** stops further replies from reaching you until you rejoin from Archive. Search covers the letters currently loaded in the chosen folder. Select **Load older letters** to include another page.

For a plain draft, choose **Resume draft** in the same tab. Reselect any files before sending. A draft with a P2P contact or sealed text stays in memory and disappears when you close the composer.

### Delivery and privacy

Use **Add a P2P contact** to address a peer. Check **From** when you have several identities. Sending to both account addresses and P2P contacts requires a confirmed account badge. Your contacts see the link between the account and the identity. Peer delivery can wait up to 30 days for both of you to be online.

For an encrypted account letter, choose **Seal this letter**. Verify the recipients before sending sensitive information. The instance can still see recipients, times and padded sizes. Server search, previews and content rules cannot read the sealed text. **Share key and report** lets instance moderators read the reported message, its files and any earlier messages included with it.

Choose **Forward** on a message to share a copy. Check which files and earlier messages are included, and confirm the new recipients before sending.

### Send later

Choose **Send later** and check the delivery note before selecting **Schedule**. For ordinary account text, the instance sends the letter even while you are offline.

For attached files, forwarded copies, P2P contacts and sealed letters, keep the scheduling tab open and signed in until delivery. Closing it or signing out cancels delivery. If the tab is offline at the scheduled time, a sealed letter expires after four minutes and other locally scheduled letters expire after one day. Check **Scheduled** to review pending sends.

### Organize and save letters

Open **Letter rules** to match a sender, domain, subject or other condition. Choose what to do, such as adding a label or skipping Inbox. **Stop after a match** prevents later rules from running for the same message. Select **Save rules** when you finish.

On a personal device, **Save text offline** keeps readable text from an accepted letter until you remove the copy or sign out. It skips files and sealed messages. The offline P2P reader shows local history for the active identity.

Open a letter and choose **More letter actions → Snooze** to hide your copy from Inbox. Find it under **Snoozed** until the time you choose or until someone replies. **Unsnooze** brings it back immediately.

Choose **Follow up if no reply** to bring a letter back to Inbox as unread at a time you choose. A reply cancels the follow-up. Opening the letter after the deadline clears the reminder. Each letter can have one snooze or follow-up per account, and you can change or cancel it in the letter.

## Encrypted messages

When the instance has end-to-end encryption on and the other person has encryption set up, the lock beside the message box encrypts outgoing messages. The lock starts on (change the default via Encrypt new messages by default in the palette) and remembers your choice per DM on this device. Encrypted messages carry a lock; once a DM has encrypted messages, plain messages show Not encrypted. When a message cannot be encrypted (encryption turned off, missing recipient devices, a changed key, an unverified new device), the app asks before sending plain. Delete and send encrypted, in your plain message's menu, resends the message encrypted. Edits, reactions and votes on an encrypted message are encrypted too, and a poll created with the lock on is an encrypted poll: both people see who voted, nobody can add options, and the author can close but not reopen the poll. Files sent with the lock on are encrypted locally so only ciphertext reaches the server (P2P files cannot be encrypted yet). Encrypted messages have no link previews. Forwarding an encrypted message into a locked DM re-encrypts the copy and shows Forwarded from the author once the author's signature verifies; forwarding anywhere else prompts first because the server will be able to read the copy.

The server never searches encrypted messages. Search encrypted messages (Settings, under Encryption devices, or `/encryptedsearch`) indexes opened messages in memory for palette search and enables the palette index if off. In a DM with encrypted messages, Search (in the header, or Search this DM in the DM's menu) searches locally on this device.

A notification for an encrypted message says Encrypted message. Show message text in notifications (Settings, under Encryption devices, or `/notifytext`) shows the plaintext instead.

## Encrypted calls

When encrypted messages work in a DM, calls are encrypted too: the call button follows the DM's lock, and Encrypted call or Plain call in the DM's menu picks explicitly. Both apps sign the call mode, and incoming calls display Encrypted or Not encrypted only after verifying the signature. In an encrypted call, every audio and video frame is encrypted locally with keys the server never sees. Refresh call keys, in the DM's menu during the call, rotates keys for both sides. A call can be open in one browser tab at a time.

Switch call mode, in the DM's menu during the call, switches between encrypted and plain modes. A browser that cannot encrypt calls joins an encrypted call plain. When the other side switches to plain, your media pauses until you pick Continue or Leave, and the call shows who downgraded to plain. When the peer switches back or stops answering for 30 seconds, encryption resumes with new keys. Require encrypted calls (Settings, under Encryption devices, or `/encryptedcalls`) allows only Leave when a DM call downgrades to plain.

## Disappearing messages

The timer beside the message box in a DM, or Disappearing messages in the DM's menu, sets how long outgoing messages stay: 5 minutes, 1 hour, 8 hours, 1 day, 1 week or 30 days, remembered per DM on this device. Timed messages show a timer icon; at expiry, the server deletes the message and every device deletes the local copy. Disappearing messages work in plain, encrypted and P2P DMs. In an encrypted message, the timer is signed and decryption keys are deleted on each device shortly after expiry.

## Friends

A friend request goes to an account by name. Accepting the request makes you friends, and friends see each other's online state. The friends list shows friends, incoming requests and outgoing requests. The instance can turn new friend requests off and caps friends at `FRIENDS_MAX` (1000 by default) per account.

## Who can contact you

Settings → Privacy → Who can contact you holds three choices:

| Choice                                        | Options                                                                                       |
| --------------------------------------------- | --------------------------------------------------------------------------------------------- |
| Who can DM you                                | Everyone, or friends only.                                                                    |
| Who can send you friend requests              | Everyone, people who share a server with you, or nobody.                                      |
| Who can see your profile and find you by name | Friends only, people who share a server with you, or everyone, as far as the instance allows. |

With friends only for DMs, only friends can DM you or write in a DM you already have, and you can DM only your friends. Names next to messages and in member lists always show.

## Reporting

Report Message, in the menu of someone else's DM message, sends the message to the instance's moderators with a reason, a note and up to 10 earlier messages. Reporting an encrypted message includes the decrypted text of the reported and attached messages, with a signature check proving the sender's device authored the text.

## Blocking

Blocking an account (Settings → Privacy → Blocked users, or right-click the person) stops them from opening a new DM with you, writing in your DM, calling you or pinging you. A ringing or running call between you ends, and your DM with them closes. Their messages in servers can be hidden on your side. Unblocking lets DMs and pings work again from then on.

[P2P DMs](/docs/use/p2p/) go between devices and follow the P2P contact list.
