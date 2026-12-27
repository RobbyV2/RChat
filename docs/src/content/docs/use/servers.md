---
title: Servers
description: Creating and joining servers, invites and passwords, server settings and moderation.
sidebar:
  order: 2
---

A server is a group of channels with members and roles. Hosted servers live on an instance, and [P2P servers](/docs/use/p2p/) live on their members' devices. Every instance starts with a built-in server, `rchat`, that new accounts join unless the instance changed default servers.

Use [Browse servers](/docs/use/community/) to find joined servers across accounts, organize cards and check upcoming events.

## Joining and creating

Add a server in the server rail opens a dialog with Create and Join tabs. The server name doubles as an invite code: Join takes a server name or an invite link, plus a password if the server requires one. Site settings control who may create and join servers.

Server managers choose how people join under Server settings → Access:

| Mode       | Who can join                                                      |
| ---------- | ----------------------------------------------------------------- |
| `name`     | Anyone who knows the name.                                        |
| `invite`   | People with an invite link, or with a password the managers made. |
| `password` | People with the name and the server's password.                   |
| `closed`   | Nobody new. Members stay.                                         |

To anyone without access, a password-protected or invite-only server answers like a server that does not exist. Access also sets whether people who aren't members can read the server, and whether guests may chat or join voice there.

## Server settings

The gear next to the server name opens Server settings, and so does a right-click (long-press on a phone) on the server in the rail. Each person sees the sections their permissions reach:

| Section         | What it holds                                                                                                                 |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| Invites         | The invite link, for everyone who can open the settings.                                                                      |
| Overview        | Name, about text, icon, picture, banner and name colors.                                                                      |
| Widgets         | Chat and voice channels other sites can embed.                                                                                |
| System messages | Where join and leave messages go.                                                                                             |
| Uploads         | How long files posted in the server are kept, within the instance's limit.                                                    |
| Server profiles | What members may set in their own profile in this server.                                                                     |
| Access          | Join mode, passwords, public reading and guest participation.                                                                 |
| Onboarding      | Rules, questions and a waiting list for new members.                                                                          |
| Roles           | Roles, their permissions, looks and order.                                                                                    |
| Channels        | Channels and categories, with permissions per role and per member.                                                            |
| Members         | Members, their roles, and admins.                                                                                             |
| Bans            | Banned accounts.                                                                                                              |
| Integrations    | Webhooks: incoming ones post into a channel, outgoing ones send the server's events to a URL, where the instance allows them. |
| Automations     | Automations and presets, see [Automations](/docs/use/automations/).                                                           |
| Tickets         | The server's open and closed tickets.                                                                                         |
| Audit log       | Who changed what, kept for `AUDIT_KEEP_DAYS` (90 by default).                                                                 |
| Delete server   | For members who hold Delete server, in every server but the built-in one.                                                     |

[Channels and roles](/docs/use/channels-and-roles/) lists the permissions that open each part.

## Onboarding

Open **Server settings → Onboarding** to set up the steps people take before they can talk. Members with Manage automations or Kick can open this section. Editing it requires both Manage automations and Manage channels.

Turn on **Ask new members to join step by step**. You can show rules, ask people to choose answers that give them roles, and set minimum account or membership ages. Hosted servers can also require a backup phrase or single sign-on. Choose whether new members can read public channels or see only a waiting room. You can let them talk in that room while they wait.

### Applications to join

1. Turn on **A moderator lets each new member in**. On a P2P server, set up the Member role so the server can hold access until approval.
2. Choose **Add application question** for each written answer you want. You can ask up to five questions. Set an answer limit of 1 to 1,000 characters and choose which questions are required.
3. Choose **Save**. Turning off moderator approval and saving removes the questions.

To apply, open **Finish joining**, complete the required steps and choose **Submit application**. Moderators can read your answers. You can review and update them while you wait. On a P2P server your device sends the answers directly to moderators when they are online.

Moderators can review answers under **Waiting to be let in** and choose **Let in**. Hosted servers also offer **Hold** to keep someone waiting and **Let in anyway** to override unfinished steps. Check the person's answers before using an override.

Questions marked **After joining** appear once members are in. Use **Ask everyone to agree again** when you change the rules.

## Moderation

Members with the matching permissions kick, ban and time out members, and delete and pin messages. A timeout lasts from 1 second to 28 days. While timed out, the member can read the server but can't send, react, edit, start threads, vote, type or join voice; DMs stay unaffected. Moderation actions land in the server's audit log.
