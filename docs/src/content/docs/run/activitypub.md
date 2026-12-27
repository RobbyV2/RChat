---
title: ActivityPub
description: Let local accounts follow people on compatible sites and choose public posts to share.
sidebar:
  order: 15
---

ActivityPub is off by default. An operator can enable it separately from [connections between RChat instances](/docs/run/other-instances/). Each person can then choose whether to receive posts from other sites and whether to publish. The author must also select **ActivityPub** on each new public post.

**Other sites can keep copies.** A deletion or withdrawal requests removal from recipients. It cannot recall screenshots, backups or copies shared elsewhere.

## Set up the instance

1. Set `PUBLIC_URL` to the permanent public HTTPS origin, such as `https://chat.example.org`. Account addresses and post identifiers use that origin. Keep the original host available when moving the service.
2. Configure and back up the site's encryption keys, for example with `ENCRYPTION_KEYS_FILE`. RChat stores a separate signing key for each participating local account. Every API and delivery worker needs access to the same database and keys.
3. Route `/.well-known/webfinger` and `/ap/` and its descendants to the API on the public host. Preserve the host, request path, query string, body, `Date`, `Digest` and `Signature` headers. Keep browser challenges, sign-in redirects and shared response caches off those paths. On a split installation, run the `jobs` role for queued delivery.
4. Under **Other instances**, enable **ActivityPub** or set `FEATURE_ACTIVITYPUB=on`. Review the instance's guest viewing rules, public posts, profile visibility, access profiles and any host restrictions. Listed-only mode still requires approval for the remote host. Blocks can cover incoming calls, outgoing calls or both.
5. Start with a test account that has a publicly readable profile. Under **Posts and feeds**, enable ActivityPub and choose publishing. Check the signed-out view of the profile. Private posts and past posts do not become public when this setting changes.

## Check discovery and delivery

For an account called `alex` on `chat.example.org`, request discovery without a session.

```sh
curl --get --data-urlencode 'resource=acct:alex@chat.example.org' \
  'https://chat.example.org/.well-known/webfinger'
```

The result should have a `self` link to `https://chat.example.org/ap/users/alex`. Request that link with `Accept: application/activity+json` to see the public actor, its inbox, outbox and public key. Check that a private or opted-out account has no discoverable actor.

From a compatible account on another site, follow `@alex@chat.example.org`. Create a public post on the test account and select ActivityPub before publishing it. Verify that the remote account receives the post. Edit it and then remove it. If discovery works but delivery fails, check the job workers, clock synchronization, proxy header handling, host blocks and allowed outbound ports. Failed delivery can be retried for up to seven days.

## Read and manage remote posts

Enable receiving in **Posts and feeds**. Open **Federated** and choose **Accounts**. Enter an address such as `@casey@social.example` and check the returned account and host before following it. A follow can remain pending while the remote operator or account decides. Sending a follow or an interaction requires a public local actor and permission to publish.

The **Posts** tab shows eligible public posts. Opening an original link takes you to the remote site. Replies and boosts can be public. You can mute or block accounts, report a post to your local moderators and request withdrawals under **Your activity**. **Manage ActivityPub connections** in settings remains available after you turn receiving off.

## Compatibility

RChat uses [ActivityPub](https://www.w3.org/TR/activitypub/) for server-to-server delivery. Discovery, the actor and the inbox must use the same HTTPS authority. Incoming deliveries require an HTTP signature tied to the actor's RSA key. The feed accepts public text notes and eligible boosts. It leaves out private messages and incoming posts with sensitivity or warning fields that the remote feed cannot display safely.
