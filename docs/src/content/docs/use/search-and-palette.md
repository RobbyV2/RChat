---
title: Search and the command palette
description: Message search, the command palette, prefixes, the local index and keyboard shortcuts.
sidebar:
  order: 7
---

## Message search

Search messages looks through the channels you can view in a server, newest first. Selecting a result opens the channel at the matching message. Server search finds servers by name when allowed by the site.

The search box takes these filters, in any order and combined:

| Filter                                       | Finds                                                                 |
| -------------------------------------------- | --------------------------------------------------------------------- |
| `"exact words"`                              | Messages with those words in that order                               |
| `-word`, `-"exact words"`                    | Leaves out messages with them                                         |
| `from:pat`, `-from:pat`                      | Messages by someone, or not by them                                   |
| `in:general`                                 | One channel of the server                                             |
| `has:file`, `image`, `video`, `link`, `poll` | Messages with one. `-has:` leaves them out                            |
| `mentions:pat`                               | Messages that mention someone                                         |
| `pinned:true`, `pinned:false`                | Pinned messages, or the others                                        |
| `before:2026-11-01`, `after:`, `during:`     | Messages sent before, after or on a day. Also `today` and `yesterday` |

Each filter shows as a chip under the box; select a chip to remove the filter.

## The command palette

Ctrl+K (⌘K on Apple devices) opens the palette, also available from Home and phone headers. Typing finds servers, channels, people and commands; a leading character narrows results:

| Prefix | Finds                                                                             |
| ------ | --------------------------------------------------------------------------------- |
| `#`    | Channels                                                                          |
| `@`    | People                                                                            |
| `>`    | Commands                                                                          |
| `/`    | API endpoints, with a console that sends requests as your account (accounts only) |
| `?`    | Help                                                                              |

Enter runs the highlighted entry, and Escape closes the palette.

Settings → Command palette chooses what the palette's search index keeps. Loaded only indexes the messages and members you load, in memory for the session. Full also persists the index on this device across reloads. With indexing off, the palette still finds servers, channels, people and commands. Guests can index in memory only.

## Keyboard shortcuts

Settings → Information → Keyboard shortcuts lists every key. Navigation, account, app and voice bindings can be changed there: **Add a key** captures the next key pressed, × removes a binding, and **Reset** restores defaults. Each key binds to one action, and keys used by fixed shortcuts are refused. Bindings are stored on this device. Menus and the command palette show each action's key.

| Keys                          | Action                                                                                     |
| ----------------------------- | ------------------------------------------------------------------------------------------ |
| Enter                         | Send the message                                                                           |
| Shift+Enter                   | New line                                                                                   |
| Up                            | Edit your last message (empty message box)                                                 |
| Ctrl+K                        | Open the command palette                                                                   |
| Ctrl+/                        | Show the keyboard shortcuts                                                                |
| Alt+Up, Alt+Down              | Go to the channel above or below                                                           |
| Alt+Shift+Up, Alt+Shift+Down  | Go to the unread channel above or below                                                    |
| Ctrl+Alt+Shift+Up or Down     | Go to the channel that mentions you                                                        |
| Ctrl+Alt+Up, Ctrl+Alt+Down    | Go to the server above or below                                                            |
| Ctrl+1, Ctrl+2 to Ctrl+9      | Go home, or to the matching rail entry (desktop app)                                       |
| Alt+Left, Alt+Right           | Go back or forward through the places you viewed (desktop app)                             |
| Ctrl+Shift+L                  | Switch account                                                                             |
| Ctrl+Shift+1 to Ctrl+Shift+9  | Switch to the numbered account                                                             |
| Ctrl+Shift+] or [             | Switch to the next or previous account                                                     |
| Ctrl+J, Ctrl+Shift+J          | Switch back to the last account, or go to the newest ping on another account (desktop app) |
| Escape                        | Mark the conversation as read, close a panel                                               |
| Shift+Escape                  | Mark everything as read                                                                    |
| Ctrl+Shift+S                  | Select messages                                                                            |
| Ctrl+Click                    | Select or unselect a message                                                               |
| Shift+Click on the trash icon | Delete without confirming                                                                  |
| Alt+Click on a message        | Mark unread from the clicked message                                                       |

On Apple devices, ⌘ takes the place of Ctrl. Settings → About and help → Keyboard shortcuts lists them all, with the formatting keys of the message box.

### Messages by keyboard

The first Tab stop of the app is **Skip to messages**, which puts the focus on the newest message of the open conversation. A conversation's messages are one Tab stop: Tab enters at the message focused last and leaves again.

| Keys on a focused message | Action                                 |
| ------------------------- | -------------------------------------- |
| Up, Down                  | The message above or below             |
| Home, End                 | The first or last message shown        |
| PageUp, PageDown          | A page of messages                     |
| R                         | Reply                                  |
| E                         | Edit your message                      |
| F                         | Forward                                |
| T                         | Open or start the thread               |
| P                         | Pin or unpin                           |
| +                         | Add a reaction                         |
| Backspace                 | Delete; with Shift, without confirming |
| Ctrl+C                    | Copy the text                          |
| Alt+Enter                 | Mark unread from the message           |
| Enter                     | Open the message's menu                |
| Escape                    | Go back to the message box             |

A key acts only where the message's menu offers the action. Open dialogs trap Tab focus and return focus to the message on close.
