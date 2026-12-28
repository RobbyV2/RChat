---
title: Other instances
description: Let people join a server from another RChat instance, control which sites can connect and check a shared copy.
sidebar:
  order: 14
---

A person with an account on `school.example.org` can join a server on `club.example.net` as `alex@school.example.org`. The school relays Alex's requests to the club. The club keeps the server and decides what Alex can see and do.

Use this arrangement for ordinary cross-instance chat. **Sharing a server** goes further. A partner keeps its own copy of the channels, member list and messages. Sharing is off by default and has [additional limits](#share-a-text-server). See [ActivityPub](/docs/run/activitypub/) to follow public accounts on compatible sites.

## Connect two instances

On **each** instance, set `PUBLIC_URL` to its own public HTTPS origin, such as `https://club.example.net`. Restart after changing the address. A non-default port is part of the instance name, including in member addresses and host rules. If you restrict `OTHER_INSTANCE_PORTS`, include the other site's port.

1. Configure the [reverse proxy](/docs/run/proxy/) to forward `/.well-known/rchat`, `/.well-known/jwks.json` and `/fed/` and its descendants to RChat. Preserve the authorization header and binary POST bodies. Browser challenges and sign-in redirects on these paths prevent instances from connecting.
2. On a [split deployment](/docs/run/scaling/), keep the `jobs` role running for queued deliveries, membership notices and partner sync.
3. Open `/.well-known/rchat` on each site. Check `public_url`, `jwks_uri` and the `fed` section. The federation endpoint ends in `/fed/`. Discovery describes capabilities. The instances also exchange signed Hello messages and check the current rules before using a service.
4. In **Site administration → Features → Other instances**, check **Instance protocol** on both sites. The default is `FEATURE_FED=on`. If **Allow list only** (`FEATURE_FED_ALLOWLIST`) is on, allow the other host in **Site administration → Other instances** as well.

Instances negotiate server access, remote apps and app links separately in the signed Hello exchange. Level 2 enables Protobuf for live server updates, remote apps and app links. When both sites support level 3 for servers, they can also use Protobuf for server details on joining and for relayed requests and replies, including message history, search and polls. Older peers keep using JSON for the parts they need. During an upgrade each live connection keeps its original format until it reconnects. No proxy or site setting needs to change.

The same page has separate controls for invite previews, public server search, profiles and incoming reports. A search can show only public results the other site offers. Turning off incoming reports still lets people here choose to forward a report. Letters follow the site's remote Letters setting and recipient preferences. The [settings reference](/docs/reference/settings/) lists the individual limits.

**Features → This site's app → Other instances in this site's app** controls whether people can add accounts in the web app this site serves. It operates separately from the instance protocol.

## Choose who can join

| Site setting               | Default | What it controls                                          |
| -------------------------- | ------- | --------------------------------------------------------- |
| `FEATURE_FED_SERVERS_IN`   | `any`   | Which instances can send members to a server here         |
| `FEATURE_FED_SERVERS_OUT`  | `any`   | Where local accounts can join servers                     |
| `FEATURE_FED_SERVERS_HOLD` | `off`   | Which instances can exchange server copies with this site |

Each setting accepts `off`, `listed` or `any`. With **Only listed instances**, save an **Allow** rule under the corresponding setting. A host rule matches one host and port. A domain rule covers the registrable domain, its subdomains and all their ports. A matching block takes precedence over an allow rule. Site-wide blocks also apply.

For the school and club example, use these steps to limit membership to that pair.

1. At the school, set **Let people join servers on other instances** to **Only listed instances** and allow `club.example.net`. Check that Alex's access profile permits `join_remote_servers`.
2. At the club, set **Accept members from other instances** to **Only listed instances** and allow `school.example.org`.
3. A manager of the club's server opens **Server settings → Other instances**. Under **Members from other instances**, choose **Only listed instances**, save, then add `school.example.org`. Every server starts with **No other instances**. Its usual join rules and invitations still apply.
4. Alex opens **Add a server → Join → Servers on other instances → Join a server** and enters the club host and server name or pastes an HTTPS invitation. A code-only link also needs the server name. Check the account and destination before selecting **Join server**. Use only the server's password or invite code here.

Both operators can read the relayed chat. The hosting instance receives the member's username, display name, avatar color and, when permitted, a fingerprint of their picture. The account's instance forwards the server credential. End-to-end encrypted servers cannot accept remote members.

Open the server tile with a globe to search the channel, post, attach files, reply in threads, react, vote or view pins. The hosting server checks permissions for each action. While you are reading the latest messages the app follows live updates. If updates stop, it checks once a minute. Use **Refresh** after browsing older messages.

The globe shows unread activity and mentions. Reading to the end of a channel clears its new posts. Open an unread thread separately to catch up on its replies. These positions follow your account across sessions. Leaving and joining again starts a new membership with separate read positions.

The account's instance can cache downloaded files. It checks access with the host before returning even a cached file. Set `FED_SERVER_FILES_MIB` to limit this cache across all hosts. The default is 2048 MiB. Set it to zero to disable caching.

For voice, open a voice channel and review the address notice before joining. Direct calls can expose your network address to other participants. Enable relay-only calls if you need to hide it. Camera and screen sharing require video permission. Leaving the remote view disconnects the call.

**Leave server** ends access locally even when the other instance is down. The account's instance retries the leave notice for up to seven days.

By default an account can join 100 remote servers (`FED_REMOTE_SERVERS_PER_ACCOUNT`), and a server can have 100,000 remote members (`FED_REMOTE_MEMBERS_PER_SERVER`). A manager can set a lower cap. Lowering it limits new joins. **Ban instance** requires permission to ban members. It blocks new joins and bans existing members from that host within the moderator's authority. Members who outrank the moderator keep their membership.

## Share a text server

Start with a separate server and test accounts. The partner's operator can read and retain everything copied, including earlier messages. Removing the partner stops new updates and leaves the earlier copy in place.

- Both sites need keys for stored signing secrets. Configure and back up each site's own keys, for example with `ENCRYPTION_KEYS_FILE`. The current implementation rejects servers with encrypted message storage, sites that require it and end-to-end encrypted servers. Keep those protections in place on servers that need them.
- By default, the original and **up to seven partners** can hold the server. Pending offers count toward that limit. `FED_SHARED_PARTNERS` sets the total including the original. `FED_SHARED_SERVERS_HELD` limits pending or active shares on each instance, with a default of 50.
- Use one owner and start with default permissions. The owner can edit up to 16 roles and 32 assignments to members of the original instance. Supported grants include basic permissions, managing messages, removing or banning members and issuing timeouts. Roles controlled by a sign-in provider, onboarding or an automation can prevent conversion.
- The owner can add, rename, reorder and remove text channels, category headers and separators on the original. A channel can have its own permission rules. Clear those rules before deleting it. Category permission templates, guest chat or voice, sensitive channels, announcements, slow mode, automations, webhooks, pending scheduled messages, bans, timeouts and pending admission steps can prevent sharing.
- Start with text channels and posts by current local members. History can include attachments, thread replies, reactions and pins. Forwards, disappearing messages and posts by departed members can prevent conversion. Join, leave and pin announcements stay on the original instance.

By default sharing includes all eligible history. Set `FED_ROOM_HISTORY_DAYS` before setup to limit how far back the copy goes. Set `FED_SHARED_STORE_GIB` to cap storage for shared content and files. A value of zero for this setting leaves the usual media limits in effect.

On an instance holding a partner's copy, a site administrator can hide a message, a file or members from one host. These rules affect readers on that instance only. Removing a local rule makes the content available again if it is still present and the reader has access. To remove a shared attachment everywhere, remove its post.

On both sites, set **Share servers with other instances** to **Only listed instances** and allow the other host under that setting. This permits the receiving site to accept eligible offers automatically. Have accounts on the partner site join through the relay first. Wait until sharing is live before those accounts post. Existing remote members must belong to that partner.

The owner opens **Server settings → Other instances → Partners**, enters the host, selects **Add partner** and confirms their identity. Refresh the partner list to check progress and each partner's last successful sync. Once **Live**, members with confirmed identities can post from their own site's copy. Posts, edits, deletions, reactions, pins and moderation changes travel through the original instance. Files may arrive after the message. Repeat the setup for each additional partner. Use **Remove partner** and confirm again to stop sharing with that partner. Allow the stop notice to reach the other site before disabling the connection.

## Check a connection

1. With two test accounts, post a short message from the club, read it at the school and reply. Check the qualified username at the club. Use the same server name on another host to check that its messages stay separate.
2. On a test pair, use **Site administration → Other instances** to block the other host. A full block stops calls both ways. **Block calls from instance** stops incoming calls. Check that new requests fail and that members can still leave. Unblock the host and use **Retry instance now**. Check the service status, then try the action again.
3. For a shared server, use a fresh test server that meets the limits above. Check that a local post made before sharing arrives. Post a file on one copy and reply from the other. Pin the post, then unpin it. Edit and delete the reply. Confirm each change at both sites.

If a connection fails, check the public addresses, port restrictions, proxy routes and system clocks on both instances. Review the host's status and last contact in **Other instances**. A reachable host can still refuse a particular service. Check the site, account and server rules separately. If the host reports an identity change, verify the new signing key with its operator before deciding whether to trust it.
