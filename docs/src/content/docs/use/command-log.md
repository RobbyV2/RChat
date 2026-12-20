---
title: Command log
description: Find previous commands and replies, manage local history and export a copy.
sidebar:
  order: 11
---

Open **Settings** and select **Command log** under **App settings**, or search for **Command log** in the command palette. If several accounts are signed in, use **Account** to choose whose history to view.

## Find a command or reply

History groups entries by day. Search for a command name, target, saved argument, reply or outcome. Choose **Errors** to find failed actions, **Replies** for server commands and button presses, or **Notices** for notices. Choose **All** to remove the filter. **Load older** shows more matching entries.

Select a row to see when and how the command ran, its result and the arguments that were kept. You can **Copy** or **Delete** the entry. On a phone, long-press a row for these actions.

- **Run again** opens the palette. Review the target and supply any missing arguments.
- **Undo** appears while an action can still be reversed.

## What the log keeps

Each account has its own log on this device. The log includes commands from the palette, menus and shortcuts, automation button presses, notices and API console requests. Text arguments are hidden by default. Commands marked secret omit their arguments. API console entries include the method, path and query keys, without request headers or query values.

**Pause logging** stops new entries and leaves existing history in place. **Keep entries for** offers 7, 30, 90 or 365 days. **Maximum entries** accepts 100 to 5,000. The defaults are 30 days and 1,000 entries. Lowering either limit removes older entries.

Signing out clears the log unless you enable **Keep after signing out**. If the browser cannot store history, the page explains that entries last only until you close it.

## Save or remove history

Choose **Export JSON** or **Export CSV** to save a copy of the selected account's log. The file can include names and private replies. Review it before sharing. **Clear all** asks for confirmation before deleting that account's entries on this device.
