---
title: Automations
description: Automations, presets, role panels, tickets, logs, server commands and reminders.
sidebar:
  order: 10
---

An automation runs automatically when something happens in a server: a message, a join, a button press, a time of day. Server settings, Automations lists automations for members with Manage automations. On a P2P server every member can read automations, and members who manage automations change them.

## Building one

New opens the builder in three parts. When picks the trigger (a message is sent, a member joins, a button or menu is used, a command is run, a schedule). Only if adds conditions (keywords, roles, account age, a time window). Do adds actions (reply, send a message, delete, time out, give a role, log it, alert).

An automation runs with the owner's permissions. Try it previews what the automation would do on a sample message without making changes. Show runs lists recent runs and why any action was skipped.

Presets set up common automations: welcome and leave messages, spam and link filters, raid protection, role panels, tickets, a starboard, a sticky message, logs and channel cleanup. Set up opens the preset in the builder with the channels and roles left to pick.

## Role panels

A role panel posts buttons, or one menu, that give and take roles. The Kit card sets Show as (Buttons or A menu), How picks work as JSON (`{"kind": "toggle"}`, or `unique`, `verify`, `drop`, `reversed`, `binding`, or `{"kind": "limit", "n": 2}`) and Roles as a JSON list such as `[{"role": 4, "label": "Fans"}]`. Post panel posts the panel in the action's target channel and replaces any previous panel there.

A press gives only roles with no permissions above Mention everyone, unless the role's entry has `"may_give": true`.

## Tickets

A Tickets automation opens a private channel in the configured category when a member presses the ticket button, visible to the opener and staff roles. Inside the ticket, the bar under the header has Claim, Add someone, Remove someone, Close and Reopen (under Ticket actions on a phone). A closed ticket is renamed `closed-...` and deleted after the days configured in the kit. Server settings, Tickets lists the open and closed tickets you can see.

## Logs and alerts

Log it posts a card in a channel saying what happened, to whom and where. A log of a message trigger that lists channels individually can include message text. Alert posts custom text alongside the card.

## Server commands

An automation triggered by A command is run adds a server command to the command palette, prompting for each argument in turn. A single-argument command also accepts inline input (`thanks @bob`). Only the caller sees the reply.

## Reminders

Remind me on a message sets a reminder in 20 minutes, an hour, three hours, tomorrow at 9:00 or next Monday at 9:00. In the palette, `remind me in 2h stretch` sets one with a note. The inbox's Reminders tab lists them with Snooze and Done.

Reminders of hosted messages are held by the instance and arrive as a notice. Reminders of P2P and encrypted messages are held on the device and fire while the app is open; a reminder that came due while the app was closed shows Missed reminder.

## On P2P servers

Members who manage automations run them on their devices while online, after opting in to run automations by the automation's author. Replies only you see are computed locally. Log cards never include message text. Tickets have no Claim, and only members who manage channels close, reopen and change who is in a ticket.
