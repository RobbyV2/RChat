---
title: Profile posts and feed controls
description: Configure guest reading, timelines, ActivityPub consent and profile restrictions on hosted accounts.
sidebar:
  order: 19
---

A hosted post's audience determines who can read it. The site, access profile, account and domain can each narrow that audience. Following an account, bookmarking a post or knowing its URL grants no additional access. These controls leave peer-to-peer rooms private.

## Set site policy

Search for the feature in site administration. For settings managed at startup, use the corresponding `FEATURE_` environment variable, such as `FEATURE_GUEST_POSTS=off`. A setting pinned by the operator or managed by the configuration file must be changed at its source. The same feature keys are available as access profile limits and account exceptions. An exception cannot enable a feature the site has disabled.

| Purpose                              | Site and access keys                                                          |
| ------------------------------------ | ----------------------------------------------------------------------------- |
| Hosted posts and public readers      | `profile_posts`, `public_posts`, `guest_posts`, `post_rss`                    |
| Attachments                          | `post_media`, `post_video`, `post_audio`                                      |
| Follows and interactions             | `post_follows`, `post_replies`, `post_boosts`, `post_favorites`, `post_polls` |
| Discovery, notices and private saves | `post_tags`, `post_search`, `post_notices`, `post_bookmarks`                  |
| Timelines and suggestions            | `social_feed`, `social_ranking`, `recommendations`                            |
| ActivityPub                          | `activitypub`                                                                 |

Keep `FEATURE_ACTIVITYPUB` off unless you intend to offer federation. The other social switches default to on within existing restrictions. Guest viewing also requires `GUESTS_ENABLED`, an address that allows guests, a publicly visible profile and a post the author explicitly made public. Guest viewing permits reading only.

For a members-only installation, turn off guest viewing and public posts. Keep RSS off as well if you don't offer public feeds. Disabling post media covers video and audio. Text search and hashtags can be managed separately. Topic searches require both.

## Give people control

In **Settings → Posts and feeds**, people can narrow guest access, control their feed order, and opt out of recommendations. Newest first is the default and remains available when ranking is off. Suggesting someone's post to other people requires the author's permission and a public post selected for recommendations.

ActivityPub has separate choices for using it, receiving remote content, and allowing publication. Publishing also requires selecting the individual public post. Switching ActivityPub off clears both account permissions. Review remote publication before enabling it because a receiving server can keep a copy.

First-party clients read `GET /api/v1/me/social` to compare saved `preferences`, policy limits in `allowed` and the effective values. Send only changed booleans in `PATCH /api/v1/me/social`. Omitting a key leaves it alone. A choice that removes a required permission can clear dependent consent.

## Verify the result

1. Create one profile-only post and one explicitly public post on a test account. Compare the signed-in profile with a signed-out browser, including direct post and attachment links.
2. Disable guest viewing for the author. Check that the public links and profile RSS stop working for visitors. A follower should still see only the posts available to their account.
3. Disable ranking for a test access profile. Confirm its users have a chronological feed, even if they previously chose personalized order.
4. Keep ActivityPub publishing off when checking a new configuration. Verify that a personal setting cannot enable it while site or account policy blocks it. Test external delivery only with an approved receiving server and a disposable post.
