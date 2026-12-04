---
title: Search and the command palette
description: Message search, the command palette, its prefixes and its local index, and keyboard shortcuts.
sidebar:
  order: 7
---

## Message search

Search messages looks through the channels you can view in a server, newest first. A result opens its channel at that message. Server search finds servers by name, where the site allows it.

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

Each filter shows as a chip under the box; select one to remove it.

## The command palette

Ctrl+K (⌘K on Apple devices) opens the palette, also from the button on Home and in the phone headers. It finds servers, channels, people and commands as you type. A first character narrows it:

| Prefix | Finds                                                                             |
| ------ | --------------------------------------------------------------------------------- |
| `#`    | Channels                                                                          |
| `@`    | People                                                                            |
| `>`    | Commands                                                                          |
| `/`    | API endpoints, with a console that sends requests as your account (accounts only) |
| `?`    | Help                                                                              |

Enter runs the highlighted entry, and Escape closes the palette.

Settings → Command palette chooses what its search index keeps. Loaded only indexes the messages and members you load, in memory for the session. Full also keeps the index on this device, where it survives a reload. With indexing off, the palette still finds servers, channels, people and commands. Guests can index in memory only.

## Keyboard shortcuts

Settings → Information → Keyboard shortcuts lists every key. The navigation, account, app and voice keys can be changed there: **Add a key** takes the next key you press, the × on a key removes it, and **Reset** brings back the default. A key belongs to one action, and a key a fixed shortcut uses is refused. The keys are kept on this device. Menus and the command palette show each action's key.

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
| Ctrl+1, Ctrl+2 to Ctrl+9      | Go home, or to that entry of the rail (desktop app)                                        |
| Alt+Left, Alt+Right           | Go back or forward through the places you viewed (desktop app)                             |
| Ctrl+Shift+L                  | Switch account                                                                             |
| Ctrl+Shift+1 to Ctrl+Shift+9  | Switch to that account                                                                     |
| Ctrl+Shift+] or [             | Switch to the next or previous account                                                     |
| Ctrl+J, Ctrl+Shift+J          | Switch back to the last account, or go to the newest ping on another account (desktop app) |
| Escape                        | Mark the conversation as read, close a panel                                               |
| Shift+Escape                  | Mark everything as read                                                                    |
| Ctrl+Shift+S                  | Select messages                                                                            |
| Ctrl+Click                    | Select or unselect a message                                                               |
| Shift+Click on the trash icon | Delete without confirming                                                                  |
| Alt+Click on a message        | Mark unread from that message                                                              |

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

A key acts only where the message's menu offers the action. A dialog keeps Tab inside it while it is open and returns the focus to the message when it closes.
