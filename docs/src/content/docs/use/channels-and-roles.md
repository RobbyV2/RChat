---
title: Channels and roles
description: Text and voice channels, categories, threads, channel options, roles and permissions.
sidebar:
  order: 3
---

## Channels

A server holds text and voice channels, listed under categories. Channel names are unique within a server and hold up to 100 characters. Right-click a channel (long-press on a phone) for channel actions.

In a text channel, messages support replies, mentions, reactions, edits, pins, forwarding, polls, link previews, file uploads with alt text, and spoilers written as `||text||`. A message can start a thread, where replies collect apart from the channel. Mentions reach a person by `@username`. `@everyone`, `@here` and role mentions take the Mention everyone permission, unless a role is mentionable.

A reply pings the replied-to author while the `@` switch in the reply bar is on. Settings → General → When people reply to me sets the default `@` switch state for replies to your messages: on, off, or the replier's last choice. Toggling against your preference notifies the replier.

A message sent with a file shows an upload progress card. **Cancel upload** stops the upload and removes the message. A failed upload leaves the message with **Retry** and **Delete**.

Choose **Forward** from a message’s menu, then open the destination conversation. **Forward options** lets you include or exclude attachments and, for a channel message, choose whether to show the source channel name. Select **Forward** to send the copy.

Channel options, set by people who manage channels:

| Option             | Effect                                                                                                    |
| ------------------ | --------------------------------------------------------------------------------------------------------- |
| Topic              | Plain text under the channel name, up to 1024 characters.                                                 |
| Slow mode          | Seconds between two messages of one member, 0 to 21600. Members with Bypass slow mode are exempt.         |
| Participant limit  | Number of people who can join a voice channel; set to 0 for no limit.                                     |
| Text only          | New messages may contain text only. Links stay readable as text, and earlier messages keep what they had. |
| Restricted viewing | Only allowed roles and members, plus people who manage channels, can see the channel.                     |
| Restricted sending | Only allowed roles and members, plus people who manage channels, can post.                                |
| Sensitive          | The app prompts for confirmation before opening the channel.                                              |

Anyone can also mark a channel sensitive locally; sensitive-channel consent stays on this device and profile.

A channel keeps up to `CHANNEL_PINS_MAX` pins (100 by default). Members without Read history see only the messages sent after they joined.

## Roles

Roles carry permissions and looks. Every member holds @everyone, which starts with the permissions marked Everyone in the [permissions reference](/docs/reference/permissions/); a member's other roles add extra permissions.

- Order: a higher role ranks higher, and a member ranks by the highest role they hold. Kicks, bans and timeouts reach only members ranked below the moderator.
- Looks: a name color, an emoji icon after the name, and whether members show in a group of their own in the member list (for the first 10 such roles).
- Mentionable roles can be mentioned by anyone who can send in a channel.
- Channel permissions can also be set per role or per member on a channel, to allow or deny a bit there.

Separate permissions split an owner's work: Manage server for settings, Manage invites, Manage roles for editing roles, Assign roles for handing them out, Manage admins for making admins, and Delete server.
