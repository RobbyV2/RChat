---
title: Settings and privacy
description: What each settings section holds, streamer mode, links, notifications and moving settings between devices.
sidebar:
  order: 8
---

Select your profile at the top of the server rail, then choose **Settings**. On a phone, you can also use **You → Settings**. Search by name to find a control. App settings live in this browser, per account. Your site stores your account privacy choices and hosted notification rules.

Most rows save as soon as you change them. The server name and the About, Appearance and Who can join forms of server settings hold their edits until you save them: a bar at the bottom of the page offers **Reset** and **Save changes**, and the page does not close or change section until you choose one.

| Section                   | What it holds                                                                                                                                                         |
| ------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Profile                   | Account switcher, profile, password, sign-in methods, account deletion and instance details.                                                                          |
| Security                  | [Two-factor authentication](/docs/use/security/), recovery codes, backup phrase, remembered devices, sessions and encryption devices.                                 |
| Privacy                   | Who can DM you and send you friend requests, who can see your profile, link warnings, photo details and blocked users.                                                |
| General                   | Status, typing indicators, profanity filter, spoilers, calls, keyboard shortcuts, relays, announcements, theme, app style, animations, streamer mode and fun effects. |
| Display and accessibility | Zoom, text size, message spacing, link underlines, screen reader announcements, message controls, transcription and live captions.                                    |
| Notifications             | Alerts, quiet hours, device previews and notifications for servers, channels and DMs.                                                                                 |
| Desktop app               | Window behavior, startup, notifications, streamer mode programs and updates.                                                                                          |
| Command palette           | What the palette's search index keeps.                                                                                                                                |
| Command log               | Search your activity on this device, pause recording, choose how long to keep entries, export them or clear the log.                                                  |
| Sync config               | Export, import or share your settings.                                                                                                                                |
| P2P                       | Your P2P identity, files, devices and storage on this device.                                                                                                         |
| About and help            | These docs, how accounts, files, calls and servers work on the instance, and moderation.                                                                              |

## Read messages offline

On a personal device, open **Settings → General → Offline storage**. Choose the conversations to download and review what will be saved. Set a size limit for individual files if you want attachments too. A saved copy can include private messages that anyone with access to the same browser profile can read.

You can pause, resume or retry downloads. **Open copy** reads saved messages from the device. Check the saved date before relying on a copy. **Remove files** leaves the text available. **Remove download** clears the saved copy and leaves the original conversation intact. Signing out removes saved copies.

## What some rows do

- Appear offline (General): others see you offline. Status per server, directly below, sets one server to Default, Online or Appear offline (also available in each server's menu as Your status in this server). A server whose managers turned off Members can appear offline shows every connected member online.
- Typing indicators (General): off hides when others type and stops sending yours.
- Filter profanity (General): masks profanity in the messages and names you see, P2P chats included. Changes only local display, never stored or sent text.
- Links (Privacy): a warning before outside links open, removal of tracking parameters, and domains you trust.
- Keep photo details (Privacy): off by default. Outgoing photos lose location, camera, timestamps, comments and embedded thumbnails, keeping image data, color profile, animation and orientation. Covers JPEG, PNG, WebP, GIF, HEIF, AVIF and JPEG XL files in channels, DMs, P2P chats and encrypted messages. Turn on to send photos unmodified.
- RChat starts in **Black** on a new device. Choose **Light**, **Dark** or **Black** under **Settings → General → Theme**. Your choice applies to all accounts on this device.
- App style (General, Appearance): Standard or Vintage, saved on this device. Vintage changes colors, edges and title fonts and keeps every size. **April Fools' vintage day** shows Vintage on 1 April while fun effects are on.
- The **Animations** switch starts on with the Lively style and **Follow my device**. Choose Subtle for gentler transitions, Custom to change individual animations, or turn the switch off. Dialogs blur the background when motion and performance allow it. Reduced transparency or forced colors turn off decorative blur.
- **Fun effects** are on by default where the site allows them. Effects include seasonal rain in empty channels and conversations, confetti on party reactions and round reaction counts, celebrations for phrases such as "congrats" or "happy birthday" in live messages, hidden commands, and milestones. Each kind has its own switch, and **Celebrations** turns single occasions off. Effects run on this device from what the app already shows, and send nothing. They stay off while your device asks for reduced motion, unless **Effects motion** is set to Reduced (still pictures) or Play motion anyway. They stop while you share your screen. A message's menu has **Replay effect**. **My birthday** (month and day) stays on this device.
- Streamer mode (General): blurs server names, usernames and DM names until you hover over them. A banner shows while active, with **Turn off**. In the desktop app, **Turn on streamer mode while OBS or XSplit runs** (Desktop app, off by default) checks every 10 seconds, enabling streamer mode while OBS or XSplit runs and disabling streamer mode when both stop unless you toggled streamer mode manually.

The instance may also filter profanity in server content before posting when enabled by the admin. DMs, passwords and P2P content are never filtered by the instance.

## Notifications

In the desktop app, turn on **Settings → Notifications → Desktop notifications** and choose **Send test notification**. Select the system alert to return to RChat. If it does not appear, check the desktop app's **Mute notifications** setting, your operating system's notification permissions and Do Not Disturb. These alerts work while the app is running, including when another window has focus.

To receive alerts when RChat is closed, turn on **Background notifications** in **Settings → Notifications** and allow the permission request. You can also start setup with **Enable notifications** in the Inbox card on Home. Set this up separately for each account and device. If permission was denied, allow notifications for RChat in your device or browser settings.

Notifications start with a short description of where the activity happened. Turn on **Message previews** to include eligible message text, sealed to a key only this browser holds. Older sites and browsers without a usable preview key show the generic description. Turn off **Notification sound** to receive alerts quietly. Your site can disable background delivery or previews. Streamer mode hides previews. Encrypted messages and spoilers always use a generic description.

Right-click or long-press a server, channel or DM to change its alerts or mute it. Under **Settings → Notifications**, expand **Alert types** to choose which events alert you, or set daily **Quiet hours**. These choices follow your account between devices. Permission, previews and sound belong to the device. Turning off **Background notifications** or signing out stops background alerts for the session.

Incoming P2P messages can wake this device after you enable background notifications. Turn **Wake this account for peer messages** off in the account's notification settings to stop peer wakes. An accepted contact or current room member sends a signed request to your own site. The alert says **New messages**. Open RChat to sync the conversation. Both the site setting and the device opt-in apply, and quiet hours silence these alerts.

A signed iOS or Android build can receive notifications through the operator's configured push service. In **Notifications**, enable background notifications for this account and allow the system prompt. A site can use a configured Apple bundle or Firebase project only with the matching installed app. Sound applies separately to each signed-in account. The apps show notifications without message text. Signing out removes the account's registration.

## Sync config

Sync config exports your settings as an encrypted file, a QR code or a share link that expires, and imports them on another device. You choose which sections go along. A P2P identity can travel in an export too. Importing an identity into an app stores the identity key there, so whoever controls the app can read your P2P messages and act as you; the app prompts for confirmation first.
