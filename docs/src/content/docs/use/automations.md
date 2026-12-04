---
title: Automations
description: Automations, presets, role panels, tickets, logs, server commands and reminders.
sidebar:
  order: 10
---

An automation acts on its own when something happens in a server: a message, a join, a button press, a time of day. Server settings, Automations lists them for members with Manage automations. On a P2P server every member can read them, and members who manage automations change them.

## Building one

New opens the builder in three parts. When picks the trigger (a message is sent, a member joins, a button or menu is used, a command is run, a schedule). Only if adds conditions (keywords, roles, account age, a time window). Do adds actions (reply, send a message, delete, time out, give a role, log it, alert).

An automation runs as its owner and can do only what the owner can do. Try it shows what it would do on a sample message without doing anything. Show runs lists its last runs and why an action was skipped.

Presets set up common automations: welcome and leave messages, spam and link filters, raid protection, role panels, tickets, a starboard, a sticky message, logs and channel cleanup. Set up opens the preset in the builder with the channels and roles left to pick.

## Role panels

A role panel posts buttons, or one menu, that give and take roles. Its Kit card sets Show as (Buttons or A menu), How picks work as JSON (`{"kind": "toggle"}`, or `unique`, `verify`, `drop`, `reversed`, `binding`, or `{"kind": "limit", "n": 2}`) and Roles as a JSON list such as `[{"role": 4, "label": "Fans"}]`. Post panel posts it in the channel its action names and takes away the panel posted there before.

A press gives only roles with no permissions above Mention everyone, unless the role's entry has `"may_give": true`.

## Tickets

A Tickets automation opens a private channel in its category when a member presses its button. The opener and the staff roles see it. Inside, the line under the header has Claim, Add someone, Remove someone, Close and Reopen; on a phone these are under Ticket actions. A closed ticket is renamed `closed-...` and deleted after the days the kit sets. Server settings, Tickets lists the open and closed tickets you can see.

## Logs and alerts

Log it posts a card in a channel saying what happened, to whom and where. A log of a message trigger that names its channels one by one can include the message text. Alert posts its own text with the card.

## Server commands

An automation with the trigger A command is run adds a command to the command palette of its server, with its arguments asked in turn. A command with one argument also reads it inline (`thanks @bob`). The answer shows only to the person who ran it.

## Reminders

Remind me on a message sets a reminder in 20 minutes, an hour, three hours, tomorrow at 9:00 or next Monday at 9:00. In the palette, `remind me in 2h stretch` sets one with a note. The inbox's Reminders tab lists them with Snooze and Done.

Reminders of hosted messages are held by the instance and arrive as a notice. Reminders of P2P and encrypted messages are held on the device and fire while the app is open; one that came due while it was closed says Missed reminder.

## On P2P servers

Members who manage automations run them on their devices while they are online, after they agree to run automations by that author. Replies only you see are worked out on your own device. Log cards never include message text. Tickets have no Claim, and only members who manage channels close, reopen and change who is in a ticket.
