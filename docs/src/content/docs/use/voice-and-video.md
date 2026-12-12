---
title: Voice and video
description: Voice channels, calls in DMs, video and screen share, and how calls connect.
sidebar:
  order: 5
---

## Voice channels and calls

Joining a voice channel connects you to everyone in it. A channel with a participant limit shows the number connected beside the limit. Once it fills, you can join when someone leaves or if you have Move members in that channel. Lowering the limit keeps everyone already connected. The site can also cap hosted voice rooms with `VOICE_ROOM_MAX` (25 by default).

A call in a DM rings the other person, with or without video. The incoming call shows as a card under the top of the window with Accept, Decline and Ignore; Ignore hides it on this device while the call keeps ringing. While the card shows and you are not typing in a text field, Ctrl+Enter accepts and Ctrl+Shift+Backspace declines (Cmd on Apple devices). Drag the card's handle to move it anywhere in the window, or focus the handle and press the arrow keys (Shift for longer steps); Home puts it back, and the device remembers the place. On a narrow screen the card is a line across the top. Voice channels and calls support video and screen share, and each person mutes their mic or deafens their sound. Server staff can mute guests in voice or take them out of it, and a timed-out member stays muted until the timeout ends.

Use the speaker button on someone's tile to adjust how loud they sound or choose **Mute for me**. Their screen share has its own volume control. Your account remembers both settings on this device.

Choose **Watch camera** or **Watch stream** on a tile to receive that person's video. Watching a screen also plays its shared audio. Choose **Stop watching** on the same tile to keep talking with just the microphones. Each new share starts with its own Watch button, which reads **Add stream** while you already watch another one. Double-click a share's tile to watch it. A share that ends while you watch it leaves a **Stream ended** tile until you close it. Turn on **Start watching streams automatically** in the voice settings to watch every new share without the button. A **LIVE** badge in the channel list marks everyone who shares a screen, and a camera icon everyone whose camera is on, also for members outside the voice channel. Inside the channel, select someone's **LIVE** badge to open their screen tile. Choose **Watch stream** there to receive the share.

The share button first asks what to share: **Screen** or **Window** (your system's picker opens on that kind, where the browser supports it) or **Capture device**, a camera or capture card picked from a list. Then a quality: **Sharp text** (1080p at 30 FPS), **Smooth** (1440p at 60 FPS) or **Custom** with a resolution and frame rate of your choice. **Share audio** sends the sound of the shared tab or screen where the browser supports it; the desktop app on Windows (build 20348 or later) sends everything the computer plays except the app itself. In the Android app, **Screen** shares the phone's screen once Android allows it, with a notification while it runs; the iOS app can't share its screen. During a share, the same button opens a menu with **Stop sharing**, **Change what you share** (the same questions again) and the quality, which applies to the running share. The device remembers these choices. The site caps every share with `SCREEN_SHARE_MAX_HEIGHT` (1440 by default), `SCREEN_SHARE_MAX_FPS` (60) and `SCREEN_SHARE_MAX_KBPS` (12000).

While **Share a preview image** is on, people in the call who are not watching see a small still picture of the share on its tile, refreshed about every 4 minutes. The picture never carries the share's audio. Turn the switch off in the same dialog to send no picture.

Your own share tile pauses its preview while the app's window is in the background. The share keeps running for everyone watching.

A voice room or call with one person left ends after `VOICE_IDLE_SECS` (60 by default). The site admin can turn calls through the instance off (`FEATURE_CALLS`), which also ends running calls. P2P calls follow the P2P switch (`FEATURE_P2P`).

The site, server or voice channel can turn cameras and screen sharing off separately. When either is turned off during a call, the app stops sharing and showing that media. In direct calls, the site makes those choices.

## Choose devices

In **Settings → General → Voice and video devices**, choose your microphone, speakers and camera. **System default** follows the device your system uses. If the list shows numbers instead of names, allow microphone or camera access to see the names. Some browsers only let you change speakers in your system sound settings.

During a call, select the arrow beside the microphone. You can also right-click or press and hold the microphone, speaker or camera button to open that list first. Use the arrow keys to move between choices. Changing microphones keeps your mute and push-to-talk settings. Changing cameras while yours is on shows you a preview before anyone else sees the new picture.

Your account remembers your choices on this device. A guest’s choices last for the session. If a device disconnects, reconnect it and choose **Retry**, or select another device. When the speakers you chose disconnect, call audio pauses until they return or you choose another output.

## Your microphone

Settings → General → Input mode chooses between voice activity, where the microphone sends while you are in a call, and push to talk, where it sends while you hold a key.

**Noise suppression** chooses what cleans the microphone. **Browser** is the browser's own suppression and the default. **RNNoise**, **Speex** and **GTCRN** run on your device before the audio is sent; the instance serves them as audio worklets and WebAssembly, and they need a browser with both. Where one does not start, the setting says "Not available on this device" and calls use the browser's suppression. **Off** sends the microphone as it is. A change during a call starts with the next call.

In voice activity, **Input sensitivity** decides how loud the microphone must be to send. **Off** sends everything it picks up. **Automatic** sends when you are louder than the room: the threshold is three times the quiet level of the last 2 seconds. **Manual** sends above the level of the **Sensitivity** slider (0 to 100). The gate stays open for 180 ms after you stop. It needs a browser with audio worklets. Turned on during a call that started without it, it starts with the next call.

**Test microphone** captures the microphone with these settings, plays back what it would send, and shows a meter: the bar is the level, the mark is the threshold, and the bar turns green while the microphone would send.

## How calls connect

Audio and video go between browsers over WebRTC. The instance relays the signaling to set up each connection and, by default, nothing else. Each app also encrypts every sound and video frame of a call with a key of its own, which it sends to the others in the call over that signaling (over the P2P session in P2P calls), so neither the network nor a relay or media server on the way can open the frames. An app that can't encrypt frames, or an older one, gets unencrypted frames from the others.

The signal icon beside **Voice Connected** compares the call's current round trip with its usual one: four bars within 70 ms of it, three within 160 ms, two within 300 ms, one beyond. Select the icon for the ping, jitter and packet loss of the call, the route its media takes (direct, relayed or through the server), a chart of the last 30 readings and, in a group, each person's ping. The app reads these from the call's own connections every 2 seconds and sends them nowhere.

Settings → General → Connection helpers decides how far that goes:

- Use connection helpers: lets calls and P2P files connect across networks through the STUN servers and relay the instance offers. Helpers see your IP address, and what passes through them stays encrypted. Without helpers, devices connect only directly, which works on one network.
- Use relay only for P2P: sends everything through a TURN relay. Others then see only the relay's address, and calls may have more delay. It works when the instance runs a relay or you add your own.
- Your relays: your own STUN or TURN servers. Each side uses its own relays, and the app asks before it connects through someone else's relay that you don't know.

A direct connection shows both sides the other's IP address. A peer can always skip relays, and relay only is the one setting that hides your address.

## Instance options

The instance's operator decides what it offers: public STUN servers (`PUBLIC_STUN`), the built-in STUN and TURN relay on its own UDP ports (`RELAY_ENABLED`), other STUN or TURN servers (`ICE_SERVERS`), and a media server that forwards streams in larger calls (`SFU_ENABLED`, then the `FEATURE_SFU` switch). All of them are off by default.

With the media server on, calls with more people than **Use the server relay for calls above** (Settings → Peer-to-peer → Advanced, 5 by default) send each person's audio to it once. In voice channels of P2P servers, only people signed in on the same instance meet there, and the app encrypts every frame with keys the instance never gets. Everyone else stays connected directly.

Cameras go to the media server in three qualities. It sends each person the cameras and screens they watch, each camera in the quality that fits its tile and their connection.

A call with more people than **Show in a call at most** (Settings → Peer-to-peer → Advanced, 6 by default) shows the people who spoke last and counts the others.
