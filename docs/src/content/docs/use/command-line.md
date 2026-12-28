---
title: Command line client
description: Choose an account, read conversations, follow events and make API calls with rchat-cli.
sidebar:
  order: 12
---

Download the `rchat-cli` archive for your operating system from [RChat releases](https://github.com/RobbyV2/RChat/releases). Extract it, put the executable on your path and run `rchat-cli --version`. Use `rchat-cli version --verbose` to check whether your build includes the server, embedded web app and WebAssembly support.

To build the client from source, use `cargo build --locked --release -p rchat-cli-core --bin rchat-cli`. Add `--features serve` for the server commands. To embed the web app, set `RCHAT_CLI_WEB_DIR` to the static export directory containing `index.html` before building. In builds that include the server, `rchat-cli serve --help` lists the host options.

## Find a command

Run `rchat-cli catalog` without an account to browse the operations built into this version. Search for a feature with `rchat-cli catalog post` or `rchat-cli catalog letters`. Use `--admin` for the administrator catalog or `--json` to read the catalog in a script. [Find a CLI action](/docs/use/cli-actions/) covers shortcuts, arguments, output files and account requirements.

## Sign in

Replace `chat.example` with your instance and `alex` with your username. A bare host uses HTTPS. HTTP is available only on the local loopback interface.

```sh
rchat-cli --instance chat.example account login alex
rchat-cli account list
rchat-cli account use alex@chat.example
rchat-cli whoami
```

The password prompt hides what you type. If you use seven account words, add `--words`. To create a new account, use `rchat-cli --instance chat.example account register alex`. Add `--with-code` to enter a registration code at a private prompt. Supply your authenticator or recovery code if asked. Follow the approval instructions on another approved device to finish encryption setup. To sign in without enrolling an encryption device, add `--no-device` to the login command.

The client stores each session separately under your private data directory. It protects the local keys with the system keychain when available. Otherwise it asks you to choose a local passphrase of at least 12 characters. To select passphrase storage explicitly, set `RCHAT_CLI_KEYSTORE=passphrase` before you first use the directory. Keep this passphrase and your account password separate. To use a different directory, pass `--data-dir` before the command. Use `--account alex@chat.example` for one command without changing your selected account. Use `account logout` to sign out. An ambiguous write needs an explicit selection.

### Sign in through a provider

Use the provider ID configured on the instance. The CLI prints the start address and opens the system browser. Approve the sign-in on the instance’s own page and return to the terminal.

```sh
rchat-cli --instance chat.example account login alex --sso work
```

For a remote shell, forward a port from your computer to the same port on the remote host. In that session, select the forwarded port and open the printed address in your local browser.

```sh
ssh -L 8765:127.0.0.1:8765 remote-host
rchat-cli --instance chat.example account login alex --sso work --sso-port 8765 --no-browser
```

### Recover an account

Run `rchat-cli --instance chat.example account recover alex`. Confirm the username, enter your twelve-word backup phrase, and choose a new password. Supply an authenticator code if requested. The phrase stays on your device. A successful password reset ends the account’s other sessions.

### Manage encryption devices

Use `rchat-cli device status` to check this session and `rchat-cli device list` to see all devices on the account. To enroll a new device, run `rchat-cli device enroll --show-secret` there. Run `rchat-cli device approve` on an approved device and enter the private request at the hidden prompt. Check the device details before approving. Never send an approval request in chat.

Use the full device ID from the list for `device rename ID LABEL` or `device revoke ID --reason retired`. For a lost device use `--reason lost`.

To approve a private request from a screenshot, use `device approve --qr-image request.png` and review the device ID before confirming. Use `device rotate-dm dm:42` to rotate this device’s keys for one encrypted conversation, or `device resync-dm dm:42` to rejoin after a gap. A resync may leave older messages unreadable. `device backup-check` checks the hosted backup inventory without opening your keys. It cannot verify that your phrase will restore the backup.

Run `rchat-cli device backup` on an approved device to back up history keys and trust. Set your account backup phrase in RChat first. To restore, sign in and enroll the destination device, then run `rchat-cli device restore`. On a pending device this also asks you to approve that device. Check its full ID before confirming. Enter the twelve words only at the hidden prompt. Keep another approved device available until you have verified the restored history.

## Publish a post to another service

Use a saved RChat account on an HTTPS instance. You can copy one of your own public posts that a signed-out reader can see. Replies and posts with sensitive content or a content warning are excluded. The CLI checks the post as you and as a guest, then repeats those checks before sending.

Choose a [Matrix room](/docs/use/matrix/), [XMPP contact](/docs/use/xmpp/), [Mastodon account or PeerTube channel](/docs/use/fediverse-publishing/). Each guide describes the fields for one destination in the same TOML file. Give each destination a short name such as `garden`. Keep credentials in separate private files and use their absolute paths. On Unix, make both the configuration and credential files readable only by you, for example with `chmod 600 publish.toml matrix.token`.

Preview post 42 for the destination called `garden`, then confirm it if the text, account and audience are right.

```sh
rchat-cli publish garden 42 --config publish.toml
rchat-cli publish garden 42 --config publish.toml --send
```

The preview contacts your RChat instance only. With `--send`, type the destination name at the prompt. The CLI submits one copy. The other service controls retention, visibility and delivery. Replies stay there, and edits or deletions in RChat leave that copy unchanged. Check for a copy before retrying an unconfirmed submission.

## Local preferences

`rchat-cli config path` prints the path to the private `config.toml` in the selected data directory. `config list` shows the supported keys and their effective values. For example, to leave mouse handling to your terminal and choose a fixed SSO port, run

```sh
rchat-cli config set tui.mouse false
rchat-cli config set sso.port 8765
rchat-cli config get sso.port
rchat-cli config unset sso.port
```

Use `config edit` to change several preferences at once. Set `VISUAL` or `EDITOR` to a single editor executable. The client checks the edited settings before saving.

Command flags take precedence over environment variables, then saved preferences. Replace dots with underscores in environment names, as in `RCHAT_CLI_TUI_THEME=light`. Use `config export` to print stored preferences as TOML. `config import` reads TOML from standard input and checks all the settings before applying them. These commands omit account credentials and sessions. Changing `secrets` does not re-encrypt an existing data directory.

To move display settings between the terminal and the web app, use `config export --string`, `config export --file settings.rchat` or `config export --qr`. These carry the explicit light or dark theme and streamer mode. You can also use `config export --link` to share them for one hour after confirming the destination. Anyone with the link can read these settings.

Use `config import --file settings.rchat` or `config import --qr-image settings.png` to review the changes before applying them. For a share link, select the matching instance with `--instance HOST`. Other app settings, account data, relays and P2P records are excluded.

### Command history

For a signed-in account, `rchat-cli history` lists recently dispatched API operations, their times, durations and outcomes. The local log excludes arguments, replies, guest requests and script tokens. Add `--admin` to include site administration. Your shell may still record complete commands.

Use `history --export json` or `history --export csv` to export the log. `history clear` asks for confirmation and leaves admin entries in place unless you include `--admin`. The client keeps up to 4,096 entries for 90 days by default. Set `history.days` to `0` to disable history. Use `config set confirm always` to require confirmation for every write through the API commands.

### QR codes

`rchat-cli qr 'https://chat.example/'` displays a QR code in your terminal. Use `--out code.png` to create a private PNG instead. For private text, use `rchat-cli qr - --out code.png` to avoid putting the value in the command line. `rchat-cli qr --read photo.jpg` reads one code from a PNG or JPEG and prompts before revealing its contents. It never opens links. A script must explicitly request `--show-secret` or `--out FILE` to receive the decoded JSON string.

## Read and follow

```sh
rchat-cli servers --all
rchat-cli members garden --limit 25
rchat-cli friends
rchat-cli dms
rchat-cli channels garden
rchat-cli read garden#general --follow
rchat-cli read channel:42 --limit 10
rchat-cli read thread:123
rchat-cli pins garden#general
rchat-cli read https://chat.example/s/garden/42/123/
rchat-cli events --server garden --channel 42 --type message --after 123
rchat-cli inbox --unread --include follows
rchat-cli watch messages garden#general
rchat-cli watch members garden
```

Use a shared channel, DM, thread or message link in `read`, `pins`, `send`, `chat` or `tui`. A message link selects the conversation that contains it. A thread reply opens its thread. By default, `read` centers the history on the linked message. You can do the same with `read channel:42 --around 123`. Pins belong to the whole channel or DM. The account must belong to the link’s instance. Guests and scripts must specify the matching host with `--instance`. An `rchat://` link uses HTTPS.

Use `watch` when you want the current state and its changes. The first JSON record contains a snapshot. Apply each subsequent JSON Patch to the previous value. A fresh snapshot replaces your local value after reconnecting. Run `rchat-cli watch --help` to see the available topics and filters.

Events and `read --follow` print one JSON record per line. Both need a signed-in account. Stop with Ctrl+C. With `events --after`, give the last message ID, server and channel to catch up on top-level messages before receiving new events. Use `read thread:123 --follow` to follow replies. The raw API returns the server's view of a conversation, including encrypted envelopes. Use `rchat-cli read dm:5` on an approved device to open encrypted direct messages.

Send to a named channel with `rchat-cli send garden#general "Hello"` or start line-oriented chat with `rchat-cli chat @alex`. Enter `/quit` to leave. Use chat for private text to keep it out of shell history. When the site enables end-to-end encryption, sending a direct message needs an approved local encryption device. If that device cannot encrypt the message, the CLI stops.

For a multiline message, use `rchat-cli send garden#general --edit`. The client opens a blank private draft in the executable selected by `VISUAL` or `EDITOR`. Leave it empty to cancel. The client removes the draft afterward, but your editor may keep its own copy.

### Files and offline reading

Use `rchat-cli send 'garden#general' --file notes.txt` in an unencrypted conversation or `rchat-cli send dm:5 --file notes.txt` in a direct conversation. Repeat `--file` to send separate messages. In an encrypted DM, your approved device removes photo details and encrypts the file, name and caption before upload. The padded file must fit the instance’s upload limit. Use `rchat-cli read dm:5` to see available filenames. On Unix and Windows, `rchat-cli download message 123 --out ./downloads` saves a verified, decrypted copy in an existing directory you own. Anyone with access to that copy can read it. On Linux, `--peer-interface IP` allows a direct peer transfer and exposes that IP address to peers.

To save multiple attachments, use `rchat-cli download files channel:42 --limit 10 --out ./downloads`. The limit counts attachment attempts, including unavailable files. To continue through older messages, use the ID from the last receipt with `--before`. Both `--before` and `--after` exclude the given ID.

If your instance offers bulk downloads, save a conversation for offline reading from a terminal with a saved account.

```sh
rchat-cli download channel 'garden#general' --wait
rchat-cli downloads
rchat-cli offline read channel:42 --limit 20
rchat-cli offline refresh channel:42
rchat-cli offline release channel:42
```

Replace `channel:42` with an ID from `downloads` or `offline list`. Reading a saved copy works without a connection. Refresh replaces the copy from server history. Release deletes the local copy. Signing out clears this account's offline copies and local plugins.

`download dm @alex` keeps one direct conversation. Use `download server garden` for the server’s text and forum channels, or `download dms` for open, unblocked DMs. An approved local device can save permanent encrypted DM text and captions. Encrypted attachment bytes and disappearing messages are excluded. Manual hosted copies keep eligible unencrypted attachments up to 4 MiB each by default. Set `--file-limit-mib 0` for text only. Extract a saved file with `rchat-cli offline file channel:42 123 --out ./downloads`. On Windows, choose an existing private folder on a local drive.

On Unix and Windows, use `rchat-cli download channel 'garden#general' --automatic` to keep a rolling copy of recent messages and small images. Keep the notification daemon running to receive updates.

### Move saved text between devices

`rchat-cli offline export --out ./backup.zip` creates a new ZIP containing eligible permanent text from saved hosted channels and DMs. **The ZIP is unencrypted.** Anyone with the file can read its contents. It excludes attachments, end-to-end encrypted messages and peer history.

On the other device, sign in to the same account and run `rchat-cli offline import ./backup.zip`. The client verifies current access and messages online before saving the copies. Import stops if a conversation already has a local copy.

## Terminal chat

Run `rchat-cli tui` to browse your joined servers and direct messages. You can open a place directly with `rchat-cli tui 'garden#general'`, `rchat-cli tui channel:42`, `rchat-cli tui @alex` or `rchat-cli tui thread:123`. On a terminal with a saved account and no script token, `rchat-cli` alone also opens full-screen chat.

| Task                                                 | Keys                                            |
| ---------------------------------------------------- | ----------------------------------------------- |
| Move through a list and open a selection             | Up, Down and Enter                              |
| Switch panes or return to the server list            | Tab, Shift+Tab or F4                            |
| Find a server or channel in the loaded lists         | Ctrl+K or F1                                    |
| Send a message or insert a line break                | Enter to send, Ctrl+J for a line break          |
| Clear a draft                                        | Ctrl+D in the composer                          |
| Open the selected message's thread                   | Esc to leave the composer, then Ctrl+T          |
| Reply to the selected message or read the full text  | R or V outside the composer                     |
| Edit your last message                               | Up in an empty composer                         |
| Switch accounts or jump to unread messages           | F2 or Ctrl+U                                    |
| Open the context menu                                | F10 or right-click                              |
| Show the first 50 server members or refresh the view | F3 for members, F5 to refresh                   |
| Show shortcuts or quit                               | ? outside the composer, Ctrl+C to quit anywhere |

Full-screen chat needs at least 40 columns and 20 rows. On narrow terminals it shows one pane at a time. Choose `--theme light` or `--theme dark`, use `--no-mouse` to keep the terminal's mouse behavior, or use `--streamer` to hide name labels. Message text stays visible. Set `NO_COLOR` to turn off colors.

For a line at a time, run `rchat-cli chat 'garden#general'` and type `/quit` to leave. Both chat modes use the selected account's approved device for encrypted direct messages. When the client cannot send safely, it leaves the message unsent.

## Direct peer chat

`rchat-cli p2p identity list` shows local identities for the selected account. Use `--identity SLOT` to select one. Replace `IP` with the local IP address to bind. Direct connections can expose this address to peers. Add `--relay-only` to require the instance’s UDP TURN relay. The client still needs `--interface IP` and stops if the relay is unavailable.

```sh
rchat-cli p2p --interface IP identity create
rchat-cli p2p --interface IP identity card --out my-card
rchat-cli p2p --interface IP add-contact
rchat-cli p2p --interface IP rooms
rchat-cli p2p --interface IP listen
```

Exchange contact cards privately. Both people need to add the other's card. Add `--qr-image card.png` to scan a card. Compare the pair’s safety number using `p2p --interface IP contact-verify ROOM`. You can also check a verification image with `--qr-image verify.png`. This comparison is local and does not save a badge. Use `p2p --interface IP join --preview` to inspect an invite before admission. Back up a local identity with `p2p --interface IP identity export --out backup.json` before removing it. The export excludes attachment data.

Use `p2p rooms` with the same interface to find your room ID. For a server room, add `--via DM_ROOM` with a member’s saved DM room ID. Use `--channel ID` to select a channel when there are several.

```sh
rchat-cli p2p --interface IP send ROOM -
rchat-cli p2p --interface IP send ROOM - --file notes.txt
rchat-cli p2p --interface IP pending
rchat-cli p2p --interface IP read ROOM
```

The hyphen prompts privately for text. A receipt means a peer acknowledged storing the signed message. It tells you nothing about whether they read it or fetched an attachment. If no receipt arrives within `--wait` seconds (30 by default), exit code 13 means the message is still queued. Leave `p2p --interface IP listen` running to retry delivery when your contact connects and to serve files.

When a peer is connected, use `reply`, `edit`, `delete`, `react` or `unreact` after `p2p --interface IP`. Supply the room ID and signed message ID. Add `--in-thread` to start a threaded reply. Use `read ROOM --thread ROOT` to see that thread. These live operations require a connection.

To call a saved contact, both people need each other’s cards. The recipient runs `rchat-cli p2p --interface IP call ROOM --answer-only` and the caller runs `rchat-cli p2p --interface IP call ROOM`. Replace `ROOM` with the direct conversation ID from `p2p contacts`. The recipient presses Y to answer or Q to decline. Both sides can add `--listen-only` to keep the microphone off. These calls use the authenticated contact session to negotiate WebRTC audio. Use `--relay-only` when you need TURN.

You can offer one regular file up to 32 MiB. On Unix and Windows, use `rchat-cli p2p --interface IP download ROOM MESSAGE --attachment 1 --out ./downloads` while the sender is available. Use the signed message ID from `p2p read`.

To keep a peer conversation for offline reading, use `rchat-cli download p2p --interface IP dm ROOM` or `rchat-cli download p2p --interface IP channel ROOM CHANNEL`. These commands save the verified history available to your selected identity. They skip disappearing messages and attachment contents. Use the `p2p:` ID from `downloads` with `offline read`.

## Background notifications

On Unix and Windows, `rchat-cli daemon start` keeps a saved account connected. Use `--all` for up to eight accounts. Check `daemon status` for connected accounts, identities and any active voice call. Use `daemon status --json` for scripts and stop with `daemon stop`. Use `--no-desktop` to suppress notification popups. `daemon run` keeps the process in the foreground.

Use `daemon accounts` to list connections and `daemon discover` to check supported controls. Use `rchat-cli --account alex@chat.example daemon session park` to pause that connection and its automatic updates. Replace `park` with `start` to resume or `reconnect` for a fresh connection. Parking leaves the local vault unlocked until you stop the daemon.

For a passphrase-protected data folder, enter the passphrase at the terminal when prompted. For unattended startup, set `RCHAT_CLI_PASSPHRASE_FILE` to a private file outside the data folder containing the local passphrase on one line. On Unix, your user must own the file with permissions `0400` or `0600`. Without an explicit path, the daemon also checks `$CREDENTIALS_DIRECTORY/rchat-cli-passphrase` and `/run/secrets/rchat-cli-passphrase` on Unix.

## Voice and calls

Use a terminal with a saved account. You can have one foreground audio call per data folder. List devices before joining to choose a microphone with `--input NAME` and speakers with `--output-device NAME`. Linux needs PulseAudio tools (`pacat` and `pactl`) or ALSA tools (`arecord` and `aplay`).

```sh
rchat-cli voice devices
rchat-cli voice list garden
rchat-cli voice join 'garden#lounge' --muted
rchat-cli dm call @alex --ptt
```

Use `--listen-only` to join without opening the microphone, or `dm call @alex --answer-only` to answer an incoming call without placing a new one. Set `voice.input` and `voice.output` with `config set` to save preferred device names.

Direct connections can reveal your network address to participants. Add `--relay-only` to require TURN. Use `--open` to continue in the browser for encrypted calls, video or a server that requires an SFU. Use `voice watch` to monitor activity, or add `--watch` to a join or call command to print a link and monitor that conversation. Stopping the monitor leaves a browser call running.

Press M to mute, D to deafen or P to toggle push to talk. Hold Space to talk on terminals that report key releases. Elsewhere tap Space to toggle. Press Q or Ctrl+C to leave. Calls end after 60 minutes without a key press by default. Set `voice.idle_leave` in minutes or pass `--idle-leave 0` to disable the timer for one call.

From another terminal using the same data folder, run `rchat-cli voice status` to check the call. Control the audio with `voice mute-mic`, `voice deafen` or `voice ptt`. Use `voice leave` to leave a channel or `voice hangup` to end a DM call.

## Local plugins

`rchat-cli plugin inspect FILE` shows package metadata. `plugin verify FILE --signer PUBLIC_KEY` checks the files and signature against the supplied key. Verify that key with the author first. Inspection and verification never run plugin code.

Install dependencies on the same account first. Use the package ID from `plugin list` in place of `ID`.

```sh
rchat-cli plugin install FILE
rchat-cli plugin list
rchat-cli plugin grants ID
rchat-cli plugin enable ID
rchat-cli plugin run ID
rchat-cli plugin disable ID
```

Review the permissions and dependencies before enabling a package. For packages with an `rchat-1` WebAssembly module, the CLI runs that module. JavaScript-only packages use a separate QuickJS interpreter inside WebAssembly. Both paths limit execution and memory and have no direct file, network or account access. A run accepts one visible line of text. Never enter credentials. Review and enable a plugin again after changing its grants or dependencies.

To browse a signed repository, use `plugin list --repo INDEX_URL --repo-key REPOSITORY_KEY`. For a first installation, use `plugin install ID` with those flags and `--signer AUTHOR_KEY`. Obtain both keys over trusted channels before downloading. An update checks the author against the installed package.

## Browser and shell tools

If your build includes the web app, run `rchat-cli web` and open the printed local address while the command is running. Sign in separately in the browser. Press Ctrl+C to stop the local listener. The default address stays on this computer.

For command help, run `rchat-cli help places`, `rchat-cli help plugins` or `rchat-cli help api channel-messages`. Generate completion scripts with `rchat-cli completion bash` or choose `zsh`, `fish`, `powershell` or `elvish`. Use `rchat-cli man --out DIR` to write manual pages to a new directory. Run `rchat-cli help exit-codes` for script exit statuses.

## API commands

The catalog and per-operation help work offline. List all operations with `rchat-cli api`, filter by tag or use `rchat-cli admin` for the site administrator's routes. Use `--skipped` to find reserved operations.

```sh
rchat-cli api --tag Letters
rchat-cli api channel-messages --help
rchat-cli --instance chat.example api health
rchat-cli --guest --instance chat.example api channel-messages 42 --limit 10
```

API and view results default to JSON. Use `rchat-cli -o table channels garden` to show column headings, `-o plain` for tab-separated records, or `-o ndjson` for one JSON value per line. Private responses keep their original format.

You can put `--guest`, `--instance`, `--account`, `--data-dir` and `--output` before the API command or after the operation name. Use each setting once. Pass path values in the order shown in help. Named flags set request fields. You can also supply an entire JSON body using `--body -` for standard input or `--body @path` for a file. A field whose name conflicts with a CLI option uses a `field-` prefix. For example, `--field-body` sets the written text of a letter. The server validates the final request. File uploads send unencrypted contents.

Add `--verbose` after an API operation to see its method, path template, outcome and elapsed time on standard error. Parameter values, headers and bodies are omitted.

Personal tokens let scripts work without an interactive session. Create a token with only the permissions the script needs. Set `RCHAT_TOKEN_FILE` to the path of a private file containing the token and select the destination with `--instance`. On Unix the file must belong to your user and allow access only to that user. A script cannot start an encryption device or administer the site with a personal token.

Keep passwords, tokens and private message text out of command arguments and shell history. Use a field's `-stdin` or `-env` option for a secret. A one-time result requires `--out FILE` or `--show-secret` before the request can run. The client will only create a new file. A pipe receiving a revealed value must also be private. Use `--out` for binary downloads and inspect downloaded files before opening them.

Ordinary confirmations accept `--yes`. Irreversible changes require the operation's own confirmation flag and exact target. Check the operation’s help for the flag name. For example, clearing all apps in a DM requires both the server’s `--field-confirm true` and the CLI’s `--confirm-clear=DM_ID` with that DM’s numeric ID. Raw message writes stop if the client cannot establish that a conversation is unencrypted. Use RChat's encrypted composer in that case.

For commands that manage accounts on the server host, see [Accounts from the command line](/docs/run/accounts-cli/).
