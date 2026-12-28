---
title: Publish to Matrix
description: Send a public RChat post to an unencrypted Matrix room with a dedicated account.
sidebar:
  order: 13.1
---

The [command line client](/docs/use/command-line/) can copy the previewed text of your own hosted post to one Matrix room. Guests must be able to read the original post. The copy is a plain text message sent by your configured Matrix account. Attachments, replies, later edits and deletions stay in RChat.

**Choose a room where everyone expects unencrypted messages.** The room’s homeservers and members can read and retain the copy. Check the audience and the preview before publishing.

## Prepare the Matrix account

1. Sign in to a Matrix client with a dedicated, non-guest account. Join the destination room and check that this account can read room state and send `m.room.message` events. It needs no administrator privileges.
2. In the room settings, copy the room ID beginning with `!`. A room alias beginning with `#` can point to a different room later, so RChat refuses aliases.
3. Save the Matrix access token in a private file readable only by your account. A token can grant broad access to that Matrix account. Keep it out of shell arguments and the publishing configuration.

For the `matrix` destination, set `endpoint` to the HTTPS origin serving the Matrix Client-Server API, `sender` to the full user ID (such as `@alice:example.org`), `room` to the exact room ID and `secret_file` to the token file path. The API host may differ from the domain in the user ID. RChat contacts the configured origin directly and follows no redirects.

## Preview a message

Add a destination to your private `publish.toml` file. Replace the example identifiers, origin and absolute token path.

```toml
[destinations.garden]
protocol = "matrix"
endpoint = "https://matrix.example.org"
sender = "@alex:example.org"
room = "!garden:example.org"
secret_file = "/private/path/matrix.token"
```

Run `rchat-cli publish garden 42 --config publish.toml` with your post ID. If the room, account and text match your intent, add `--send` and type `garden` to confirm. See [publishing from the CLI](/docs/use/command-line/#publish-a-post-to-another-service) for file permissions and source checks.

## How to check a failed publication

Before sending, RChat checks the token with `whoami` and requests the room’s full state. It must find the room creation event and the sender’s joined membership. Any `m.room.encryption` event stops publication, even if redacted. Missing, ambiguous or oversized state also stops publication. Each response must fit within 1 MiB, which can exclude large rooms.

The state check and the send are separate requests. Avoid publishing while the room is switching to encryption. If delivery is unconfirmed, check the room before retrying. RChat uses the same Matrix transaction ID for a retry of the same publication so the homeserver can recognize a repeated send.
