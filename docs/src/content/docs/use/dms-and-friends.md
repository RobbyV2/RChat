---
title: DMs and friends
description: Direct messages, the self DM, friends and friend requests, privacy choices and blocking.
sidebar:
  order: 4
---

## Direct messages

A DM is a conversation between two accounts on the same instance. Every account also has a DM with itself, for notes. Opening a DM with someone creates it the first time. DMs support the same messages as channels: replies, reactions, edits, pins, files, polls and calls. Closing a DM hides it from your list until a new message or your next DM to that person reopens it.

The instance can limit who starts DMs (everyone, friends or nobody). Existing conversations keep working.

## Encrypted messages

When the instance has end-to-end encryption on and the other person has set it up, the lock beside the message box encrypts the next messages. It starts on (Encrypt new messages by default in the palette changes that) and remembers your choice in each DM on this device. Encrypted messages carry a lock; once a DM has had one, plain messages there say Not encrypted. When a message should be encrypted and can't be (encryption turned off, their devices missing, a changed key, a new device of theirs you haven't checked), the app asks before sending it plain. Delete and send encrypted, in your own plain message's menu, sends it again encrypted. Edits, reactions and votes on an encrypted message are encrypted too, and a poll made while the lock is on is an encrypted poll: both people see who voted, nobody adds options, and its author can close it but not reopen it. A file sent with the lock on is encrypted on your device and only its encrypted bytes reach the server (files sent over P2P can't be encrypted yet). Encrypted messages have no link previews. Forwarding one into a DM where the lock is on encrypts it again and shows Forwarded from its author once the author's signature checks out; anywhere else the app asks first, since the server will be able to read the copy.

The server never searches encrypted messages. Search encrypted messages (Settings, under Encryption devices, or `/encryptedsearch`) adds the messages you open on this device to the palette's search, in memory only, and turns the palette index on when it is off. In a DM that has had encrypted messages, Search (in the header, or Search this DM in the DM's menu) looks through that DM on this device.

A notification of an encrypted message says Encrypted message. Show message text in notifications (Settings, under Encryption devices, or `/notifytext`) shows what it says instead.

## Encrypted calls

When encrypted messages work in a DM, calls there are encrypted too: the call button follows the DM's lock, and Encrypted call or Plain call in the DM's menu picks one. Each side's app signs what kind of call it is, and the incoming call shows Encrypted or Not encrypted only once that signature checks out. In an encrypted call every sound and video frame is encrypted on your device with keys the server never has. Refresh call keys, in the DM's menu during the call, changes them for both of you. A call can be open in one tab of a browser at a time.

Switch call mode, in the DM's menu during the call, turns an encrypted call plain or a plain one encrypted. A browser that can't encrypt calls joins an encrypted call plain. When the other side goes plain, you send nothing until you pick Continue, or you Leave; while it lasts the call shows who made it plain. When they switch back or their app stops answering for 30 seconds, the call is encrypted again with new keys. Require encrypted calls (Settings, under Encryption devices, or `/encryptedcalls`) leaves you only Leave when a DM call goes plain.

## Disappearing messages

The timer beside the message box in a DM, or Disappearing messages in the DM's menu, sets how long your next messages there stay: 5 minutes, 1 hour, 8 hours, 1 day, 1 week or 30 days. The choice is kept per DM on this device. A message with a timer shows a timer icon; when its time is up the server deletes it and every device deletes its copy. This works in plain, encrypted and P2P DMs. In an encrypted message the timer is signed, and the keys that open it are deleted on each device soon after.

## Friends

A friend request goes to an account by name. Accepting it makes you friends, and friends see each other's online state. The friends list shows friends, incoming requests and the ones you sent. The instance can turn new friend requests off and caps friends at `FRIENDS_MAX` (1000 by default) per account.

## Who can contact you

Settings → Privacy → Who can contact you holds three choices:

| Choice                                        | Options                                                                                       |
| --------------------------------------------- | --------------------------------------------------------------------------------------------- |
| Who can DM you                                | Everyone, or friends only.                                                                    |
| Who can send you friend requests              | Everyone, people who share a server with you, or nobody.                                      |
| Who can see your profile and find you by name | Friends only, people who share a server with you, or everyone, as far as the instance allows. |

With friends only for DMs, only friends can DM you or write in a DM you already have, and you can DM only your friends. Names next to messages and in member lists always show.

## Reporting

Report Message, in the menu of someone else's DM message, sends it to the instance's moderators with a reason, a note and, if you choose, up to 10 earlier messages. Reporting an encrypted message shows them its text and that of the encrypted messages you include, with a check that it is what the sender's device sent.

## Blocking

Blocking an account (Settings → Privacy → Blocked users, or right-click the person) stops them from opening a new DM with you, writing in your DM, calling you or pinging you. A ringing or running call between you ends, and your DM with them closes. Their messages in servers can be hidden on your side. Unblocking lets DMs and pings work again from then on.

[P2P DMs](/docs/use/p2p/) go between devices and follow the P2P contact list.
