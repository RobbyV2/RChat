---
title: Automations
description: Set up role panels, levels, giveaways, staff safety, tickets and server commands.
sidebar:
  order: 10
---

An automation runs automatically when something happens in a server: a message, a join, a button press, a time of day. Server settings, Automations lists automations for members with Manage automations. On a P2P server every member can read automations, and members who manage automations change them.

## Building one

New opens the builder in three parts. When picks the trigger (a message is sent, a member joins, a button or menu is used, a command is run, a schedule). Only if adds conditions (keywords, roles, account age, a time window). Do adds actions (reply, send a message, delete, time out, give a role, log it, alert).

An automation runs with the owner's permissions. Try it previews what the automation would do on a sample message without making changes. Show runs lists recent runs and why any action was skipped.

Presets set up common automations: welcome and leave messages, spam and link filters, raid protection, role panels, tickets, a starboard, a sticky message, logs and channel cleanup. Set up opens the preset in the builder with the channels and roles left to pick.

## Role panels

Choose **Buttons** or **A menu** under **Show as**. Under **How picks work**, choose **Toggle**, **Pick one**, **Add only**, **Remove only**, **Opt out**, **Pick once** or **Up to a limit**. Add the roles in the order you want them to appear. You can give each one a label and an emoji.

The builder warns when a role grants permissions beyond **Mention everyone**. Members can give themselves that role only if you select **May give permissions** for it. Review those permissions before posting. Save and enable the automation, then open it and choose **Post panel**.

## Levels and counters

The **Levels** preset creates two automations. The first awards 15 to 25 XP for a message, at most once a minute per member. The second announces when a member reaches a new level. Check the channels and enable both automations to use those defaults.

Open **Leaderboard** from the server menu. Choose a counter to see its rankings. **Hide me** removes your entry from the public list while keeping your own rank visible to you. Managers can expand **Member counters** to look up one member's scores. On P2P servers, the rankings reflect the messages this device has received.

## Giveaways

1. Open **Presets** and choose **Set up** on **Giveaway**.
2. Enter the prize, channel, number of winners (1 to 20) and a future end time. Add any entry requirements.
3. Save and enable the automation, then reopen it and choose **Post giveaway**.

Members can **Enter** once and **Leave** before the draw closes. Managers can choose **End now** to draw early. The card lists the winners and the draw seed. **Reroll** draws again without previous winners.

Hosted servers record the seed in the automation run and audit log. On P2P servers, devices use signed entries to compute the draw locally. Devices with different entry histories can show different results until they catch up.

## Staff safety, warnings and notes

The server creator or a P2P owner can set up **Staff safety**. The locked preset watches for repeated bans or kicks. Set the threshold, time window and alert channel before enabling it. If a moderator is placed on hold, check the waiting list under **Onboarding**. **Restore** ends the hold and returns the saved roles and permissions.

Choose **Warn** on a member to send them a reason. A hosted server sends a notice and records the warning in its audit log. On P2P, the reason is delivered directly when both people are online, for up to seven days.

**Staff notes** hold up to 100 notes per member, each up to 1,000 characters. On a hosted server, only moderators with **Kick** can read them. On a P2P server, choose a restricted staff channel. Anyone with access to its history can read the signed notes, and copies can remain on other devices after deletion.

## Tickets

A Tickets automation opens a private channel in the configured category when a member presses the ticket button, visible to the opener and staff roles. Inside the ticket, the bar under the header has Claim, Add someone, Remove someone, Close and Reopen (under Ticket actions on a phone). A closed ticket is renamed `closed-...` and deleted after the days configured in the kit. Server settings, Tickets lists the open and closed tickets you can see.

## Logs and alerts

Log it posts a card in a channel saying what happened, to whom and where. A log of a message trigger that lists channels individually can include message text. Alert posts custom text alongside the card.

## Server commands

An automation triggered by A command is run adds a server command to the command palette, prompting for each argument in turn. A single-argument command also accepts inline input (`thanks @bob`). Only the caller sees the reply. You can review it later in the [command log](../command-log/).

## Reminders

Remind me on a message sets a reminder in 20 minutes, an hour, three hours, tomorrow at 9:00 or next Monday at 9:00. In the palette, `remind me in 2h stretch` sets one with a note. The inbox's Reminders tab lists them with Snooze and Done.

Reminders of hosted messages are held by the instance and arrive as a notice. Reminders of P2P and encrypted messages are held on the device and fire while the app is open; a reminder that came due while the app was closed shows Missed reminder.

## On P2P servers

Members who manage automations run them on their devices while online, after opting in to run automations by the automation's author. Replies only you see are computed locally. Log cards never include message text. Tickets have no Claim, and only members who manage channels close, reopen and change who is in a ticket.
