---
title: Voice and video
description: Voice channels, calls in DMs, video and screen share, and how calls connect.
sidebar:
  order: 5
---

## Voice channels and calls

Joining a voice channel connects you to everyone in the channel. A channel with a participant limit shows the connected count beside the limit. Once full, you can join when someone leaves or if you hold Move members in the channel. Lowering the limit keeps everyone already connected. The site can also cap hosted voice rooms with `VOICE_ROOM_MAX` (25 by default).

A call in a DM rings the other person, with or without video. Incoming calls appear as a card under the top of the window with Accept, Decline and Ignore (Ignore hides the card on this device while the call keeps ringing). While the card is visible and focus is outside text fields, Ctrl+Enter accepts and Ctrl+Shift+Backspace declines (Cmd on Apple devices). Drag the card's handle to move the card anywhere in the window, or focus the handle and press the arrow keys (Shift for larger steps); Home resets the position, and the device remembers the saved spot. On a narrow screen the card is a line across the top. Voice channels and calls support video and screen share, and each person mutes their mic or deafens their sound. Server staff can mute or disconnect guests in voice, and a timed-out member stays muted until the timeout ends.

Use the speaker button on someone's tile to adjust volume or choose **Mute for me**. Their screen share has a separate volume control. Your account remembers both settings on this device.

Choose **Watch camera** or **Watch stream** on a tile to receive the person's video. Watching a screen also plays shared audio. Choose **Stop watching** on the tile to keep talking with audio only. Each new share starts with a Watch button, which reads **Add stream** while you already watch another stream. Double-click a share's tile to watch the stream. A share that ends while you watch leaves a **Stream ended** tile until closed. Turn on **Start watching streams automatically** in voice settings to watch every new share automatically. A **LIVE** badge in the channel list marks everyone sharing a screen, and a camera icon marks everyone with camera on, even for members outside the voice channel. Inside the channel, select someone's **LIVE** badge to open their screen tile and choose **Watch stream**.

The share button first asks what to share: **Screen** or **Window** (opening the system picker to that kind where supported) or **Capture device** (a camera or capture card from a list). Next, choose quality: **Sharp text** (1080p at 30 FPS), **Smooth** (1440p at 60 FPS) or **Custom** (your resolution and frame rate). **Share audio** sends audio from the shared tab or screen where supported; the Windows desktop app (build 20348 or later) sends all system audio except RChat. The Linux desktop app lists each application that is playing sound when PipeWire and its `pw-dump` and `pw-record` tools are installed, and sends the audio of the one you pick. In the Android app, **Screen** shares the phone's screen once Android grants permission, showing a notification while active; the iOS app cannot share the screen. During a share, clicking the share button opens a menu with **Stop sharing**, **Change what you share** (re-opening the source picker) and live quality options. The device remembers these choices. The site caps every share with `SCREEN_SHARE_MAX_HEIGHT` (1440 by default), `SCREEN_SHARE_MAX_FPS` (60) and `SCREEN_SHARE_MAX_KBPS` (12000).

While **Share a preview image** is on, call participants who are not watching see a small still picture of the share on the share tile, refreshed about every 4 minutes without audio. Turn **Share a preview image** off in the share dialog to send no picture.

Your own share tile pauses preview updates while the app window is in the background. The share keeps running for everyone watching.

A voice room or call with one person left ends after `VOICE_IDLE_SECS` (60 by default). The site admin can turn calls through the instance off (`FEATURE_CALLS`), which also ends running calls. P2P calls follow the P2P switch (`FEATURE_P2P`).

The site, server or voice channel can turn cameras and screen sharing off separately. When either is disabled during a call, the app stops sharing and showing video or screen media. In direct calls, the site makes those choices.

## Choose devices

In **Settings → General → Voice and video devices**, choose your microphone, speakers and camera. **System default** follows the device your system uses. If the list shows numbers instead of names, allow microphone or camera access to see the names. Some browsers only let you change speakers in your system sound settings.

During a call, select the arrow beside the microphone. You can also right-click or press and hold the microphone, speaker or camera button to open the device list directly. Use the arrow keys to move between choices. Changing microphones keeps your mute and push-to-talk settings. Changing cameras while yours is on shows you a preview before anyone else sees the new picture.

Your account remembers your choices on this device. A guest’s choices last for the session. If a device disconnects, reconnect the device and choose **Retry**, or select another device. When the selected speakers disconnect, call audio pauses until they return or you choose another output.

## Call sounds

In **Settings → General → Voice and video**, choose the incoming ringtone, sounds for your own calls and sounds for other people joining or leaving. Preview each sound and adjust the volume separately from speech. Sound volume applies across accounts on this device.

## Transcription and live captions

Choose **CC** in a call or stage for captions of the people you can hear. Captions pause while you are deafened. Turn captions off to stop. Text stays in your view and is discarded when you close it. A transcript can miss words, especially when people talk over one another.

In **Settings → Display and accessibility → Transcription and live captions**, choose a spoken language and how to transcribe.

- **Whisper on this device** processes audio locally. The first time, confirm the download from Hugging Face. Tiny uses less storage and memory than Base. RChat keeps the selected model on the device for reuse. After it downloads, you can turn on **Start live captions automatically**. Choose **Remove model** to free its storage.
- **Compatible API** sends audio to a service you choose. Enter its full OpenAI-compatible audio transcription URL, model name and optional API key. Use HTTPS, or HTTP on localhost for a service running on the same device. The service must accept requests from the app’s origin. RChat keeps the key in memory and asks before sending each clip or starting captions for a call. Make sure the other people agree before sharing their audio. The service may keep its own copy.

## Your microphone

Settings → General → Input mode chooses between voice activity (microphone sends continuously during a call) and push to talk (microphone sends while holding a key).

**Noise suppression** chooses what cleans the microphone. **Browser** uses built-in browser suppression (default). **RNNoise**, **Speex** and **GTCRN** run locally before audio is sent; the instance serves them as audio worklets and WebAssembly, requiring browser support for both. When an engine cannot start, the setting shows "Not available on this device" and calls fall back to browser suppression. **Off** sends raw microphone audio. Changes made during a call take effect on the next call.

In voice activity, **Input sensitivity** decides how loud the microphone must be to send. **Off** sends all microphone audio. **Automatic** sends when you are louder than the room (threshold is three times the quiet level of the last 2 seconds). **Manual** sends above the **Sensitivity** slider (0 to 100). The gate stays open for 180 ms after you stop and requires browser audio worklets. Turning input sensitivity on during a call takes effect on the next call.

**Test microphone** captures the microphone with these settings, plays back what the microphone would send, and shows a meter: the bar is the level, the mark is the threshold, and the bar turns green while the microphone would send.

## How calls connect

Audio and video go between browsers over WebRTC. The instance relays signaling to set up each connection and, by default, nothing else. Each app also encrypts every audio and video frame with a per-participant key sent over signaling (or over the P2P session in P2P calls), so neither the network nor any relay or media server can open the frames. Apps without frame encryption receive unencrypted frames.

The signal icon beside **Voice Connected** compares the current round trip with the call's baseline: four bars within 70 ms, three within 160 ms, two within 300 ms, one beyond. Select the icon for ping, jitter, packet loss, media route (direct, relayed or media server), a chart of the last 30 readings and, in a group, each person's ping. The app reads these metrics from the call's WebRTC connections every 2 seconds and never sends them anywhere.

In **Settings → General → Voice and P2P**, choose how calls connect.

- **Use connection helpers** lets calls and P2P files connect across networks through the STUN servers and relay the instance offers. Helpers see your IP address, and what passes through them stays encrypted. Turning off helpers limits automatic connections to direct paths when available.
- **Use relay only for P2P** sends traffic through a TURN relay. Other participants see the relay’s address. Calls may have more delay. You need an instance relay or your own TURN server.
- **Your relays** lets you add your own STUN or TURN servers. Each side uses their own relays, and the app asks before connecting through an unknown peer relay.

Direct connections reveal your IP address to other participants. To keep it private, require a relay on your own device, even when the other person uses one.

## Using a proxy in a browser

Set up your proxy in your browser or operating system. In **Settings → Network**, turn on **I use a proxy**, then choose **Apply and reload**. This reloads all RChat tabs for this site and ends ongoing calls and transfers. The choice applies to every account in this browser on this site.

With this setting on, calls and P2P links require a TURN relay over TLS or TCP. They stay offline if there is no compatible relay. A UDP-only relay cannot carry these connections.

Your browser decides whether WebRTC uses the proxy. In Chrome or Edge, choose **Disable non-proxied UDP** for WebRTC. In Firefox, set `media.peerconnection.ice.proxy_only` to `true`.

Choose **Check** to show the IP address the instance sees for your web requests. WebRTC can use a different path. Choose **Hide address** to dismiss the result.

## Instance options

The instance operator configures optional networking services: public STUN servers (`PUBLIC_STUN`), the built-in STUN and TURN relay on dedicated UDP ports (`RELAY_ENABLED`), external STUN or TURN servers (`ICE_SERVERS`), and a media server for larger calls (`SFU_ENABLED`, then `FEATURE_SFU`). All are off by default.

With the media server on, calls exceeding **Use the server relay for calls above** (Settings → Peer-to-peer → Advanced, 5 by default) send each person's audio to the media server once. In P2P server voice channels, only participants signed in on one instance use the media server, with frames encrypted using keys the instance never sees; everyone else stays connected directly.

Cameras go to the media server in three qualities. The media server sends each viewer the cameras and screens they watch, picking the camera quality that fits the tile and connection.

A call with more people than **Show in a call at most** (Settings → Peer-to-peer → Advanced, 6 by default) shows the people who spoke last and counts the others.
