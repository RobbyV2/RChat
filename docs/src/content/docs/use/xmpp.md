---
title: Publish to XMPP
description: Preview a guest-visible post and send it as a direct message from your XMPP account.
sidebar:
  order: 13.4
---

Use [rchat-cli](/docs/use/command-line/) to send one of your own hosted profile posts to a single XMPP address. The post must be visible to guests. The recipient gets a plain-text chat message with the post text and public link. Replies stay in XMPP, and later edits or deletions in RChat leave that copy unchanged.

## Configure a destination

Ask your XMPP provider for its HTTPS BOSH endpoint and confirm that it supports SASL PLAIN. Use the exact endpoint, including its path. The client refuses redirects. Only use an endpoint you trust with your XMPP password. HTTPS protects the connection to that endpoint, but the message has no end-to-end encryption.

Save the XMPP password in a private file readable only by your account. Use an app password if your provider offers one. Keep the password out of the configuration and command line.

Save this example as `publish.toml` and replace the example values.

```toml
[destinations.sam]
protocol = "xmpp"
endpoint = "https://example.org/http-bind"
sender = "alex@example.org"
recipient = "sam@example.net"
secret_file = "/private/path/xmpp-password"
```

Use an absolute path for `secret_file`. On Unix, set both files to mode `600` or `400`. Use the sender's bare Jabber ID (JID), with no resource after the domain. For the recipient, a bare JID lets the XMPP service route the message. A full JID such as `sam@example.net/phone` targets one resource. Use ASCII domain names or their Punycode spelling.

## Preview and send

Sign in to the RChat account that wrote the post. Replace `42` with its post ID. The first command previews the message.

```sh
rchat-cli publish sam 42 --config publish.toml
```

Check the destination, sender, recipient and message. To send that post once, add `--send` and type the destination name (`sam` here) at the prompt.

```sh
rchat-cli publish sam 42 --config publish.toml --send
```

Success means the BOSH service accepted the submission. It provides no receipt from the recipient's device. If delivery is unconfirmed, check with the recipient before trying again. A second send may create a duplicate.
