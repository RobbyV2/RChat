---
title: Publish to Mastodon and PeerTube
description: Preview a public RChat profile post and copy its text to Mastodon or its video to PeerTube.
sidebar:
  order: 13
---

Use the [command line client](/docs/use/command-line/) to publish one of your own hosted [profile posts](/docs/use/community/#publish-profile-posts). Guests must be able to read it. Each command targets one account on a Mastodon-compatible service or one PeerTube channel.

**Both destinations are public.** Your destination account publishes the copy, and its server may share it with other servers through ActivityPub. Editing, hiding or deleting the original in RChat leaves the copy in place.

## Prepare the accounts

- For Mastodon, create a **user access token** with the [`write:statuses` scope](https://docs.joinmastodon.org/methods/statuses/#create). Check which account issued the token. The CLI sends the previewed text as a single status with `visibility=public`, even if the account normally posts to followers only. Review mentions and hashtags, which the destination may interpret differently. The instance sets the length limit.
- For PeerTube 7 or later, obtain an [OAuth access token](https://docs.joinpeertube.org/api/rest-getting-started#authentication) for a regular user with upload permission. The `user` scope is sufficient. Use the numeric ID of a channel that account owns. Find it in the `videoChannels` list returned by `GET /api/v1/users/me`. The CLI checks that list before sending any video bytes.

Save each access token alone on one line in a separate private file readable only by your account. Omit the `Bearer` prefix. Keep passwords, refresh tokens and access tokens out of the command line and configuration. When an access token expires, replace it in its file.

## Configure destinations

Save the destinations you use in `publish.toml`. Replace the example origins, channel ID and absolute file paths. Use the HTTPS origin of each service without an API path. The CLI refuses redirects.

```toml
[destinations.social]
protocol = "mastodon"
endpoint = "https://social.example.org"
secret_file = "/private/path/mastodon-token"

[destinations.video]
protocol = "peertube"
endpoint = "https://video.example.org"
channel = 42
secret_file = "/private/path/peertube-token"
```

## Preview and send

Sign in as the RChat author. Replace `17` with the ID of a text post or `18` with the ID of a video post. Without `--send`, these commands only preview the publication.

```sh
rchat-cli publish social 17 --config publish.toml
rchat-cli publish video 18 --config publish.toml
```

Check the destination and content. For PeerTube, check the channel, title and description. The video must be MP4 or WebM, up to 64 MiB and within both servers’ limits. The CLI uses the first line of the post, up to 120 characters, as the title. A first line shorter than three characters gives the title “RChat video”. The description includes the public link. The CLI [uploads the video](https://docs.joinpeertube.org/api-rest-reference/api/video.html#operation-api-v1-videos-upload-post) with public privacy (`1`) and asks PeerTube to finish transcoding before publication. The copy can outlive the original attachment.

Add `--send` to the command you reviewed. For example, to publish the video, run

```sh
rchat-cli publish video 18 --config publish.toml --send
```

## If delivery is unconfirmed

Check the destination before retrying. The server may have accepted the post even if the CLI timed out or could not verify the reply. Replies over 1 MiB are refused.

Mastodon must return a status ID and public visibility. The CLI sends an idempotency key so Mastodon can recognize duplicate submissions for up to one hour. Other compatible services may handle retries differently.

PeerTube must return a video ID. The CLI looks up that ID on the configured instance and checks the title, channel and public visibility. Processing may still be underway. Repeating the upload can create a second video.
