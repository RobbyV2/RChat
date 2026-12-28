---
title: Find a CLI action
description: List actions for feeds, posts, apps, Letters, forums and other RChat features, then check the arguments and permissions for a command.
sidebar:
  order: 13
---

Run `rchat-cli --help` to find a group. Run the group on its own to see the actions in it. Add `--help` after an action for the argument order, available flags and API route. These commands work offline.

```sh
rchat-cli post
rchat-cli post list --help
rchat-cli help post create
```

## Search the catalog

Use `rchat-cli catalog` to browse the API operations built into this client. Search by a group name, a command, an operation ID, a route or text from the description. Quote a query that has spaces.

```sh
rchat-cli catalog feed
rchat-cli catalog 'post list'
rchat-cli catalog profile_posts_list --json
rchat-cli catalog 'GET /users/{username}/posts'
rchat-cli catalog 'HTTP 101'
rchat-cli catalog --admin overview
```

A lowercase group name such as `post` lists that group's actions. An uppercase HTTP method such as `POST` lists operations that use that method. Each row gives the main group, documentation tag, command names, HTTP method, path and summary. A single match also shows its full description. Use `--admin` to search only site administration operations.

With `--json`, the result is an array with one item per matching operation. The `command` field gives its `api` or `admin` command. The `group` and `aliases` fields identify the main group and the short commands for the same operation. For example, `post list` and `profile posts` use `api profile-posts-list`. The `path` field is relative to `/api/v1`.

Unavailable entries have a reason in `skipped`, a null `command` and no aliases. For example, a route requiring an HTTP 101 upgrade needs a WebSocket client. Use `rchat-cli events` for live chat events. For provider sign-in, use [the browser sign-in flow](/use/command-line/#sign-in-through-a-provider).

## Read a feed or a profile

[Sign in and select an account](/use/command-line/#sign-in) before reading private data. Replace `alex` with the username you want to look up and `123` with a post ID from the list.

```sh
rchat-cli feed list --limit 10
rchat-cli feed following
rchat-cli profile get alex
rchat-cli post list alex --limit 5
rchat-cli post get alex 123
rchat-cli activitypub feed --limit 10
```

Use `post` to find actions for replies, tags, reactions, polls and follows. Use `activitypub` to find actions for accounts on the fediverse.

## Choose a group

The examples use a server named `garden`, channel ID `42` and a remote host named `chat.example`. The remote commands go through the instance you selected.

| Task                                             | Example                                                |
| ------------------------------------------------ | ------------------------------------------------------ |
| List workspace apps installed in a server        | `rchat-cli app list garden`                            |
| Review registered applications                   | `rchat-cli application list`                           |
| Check a connected application's encrypted access | `rchat-cli apps encrypted-access "Pixel Board"`        |
| Read a folder in Letters                         | `rchat-cli letter list --folder inbox`                 |
| Review rules for incoming Letters                | `rchat-cli letter rules`                               |
| Read posts in a forum channel                    | `rchat-cli forum posts 42`                             |
| Read messages on a remote server                 | `rchat-cli remote messages chat.example 42 --limit 10` |
| Check how to upload a file                       | `rchat-cli media upload --help`                        |
| Save an attachment by media ID in a new file     | `rchat-cli media download MEDIA_ID --out photo.png`    |
| Read instance settings                           | `rchat-cli settings get`                               |
| Review account preferences for social features   | `rchat-cli settings social-policy`                     |
| List server automations                          | `rchat-cli automation list garden`                     |
| Inspect the current encryption device state      | `rchat-cli e2ee status`                                |

Use `config` for [local preferences](/use/command-line/#local-preferences). The `settings` group works with the instance and account. Check what each action changes before confirming it.

For `media download`, replace `MEDIA_ID` with the file’s 32-character hexadecimal ID. Media and preview downloads require `--out` and an unused file name. Use the [attachment commands](/use/command-line/#files-and-offline-reading) for encrypted messages.

## Check what will run

The CLI derives these names from the API definitions bundled with your version. Run `rchat-cli api --tag Letters` to see the operation IDs for a feature. In this list, `letters-list` is the operation behind `letter list`. If two actions would have the same short name, the group lists them under `op-` followed by their full operation IDs. Use `rchat-cli api --skipped` for operations the client cannot run. Site administration stays under `rchat-cli admin`.

All names for an operation use the same account selection, permissions, confirmation and [output controls](/use/command-line/#api-commands). A listed action can still require a role or a feature enabled by the instance. For scripts, use a scoped personal token and an explicit instance. Keep secrets out of command arguments. Use the private input options shown in the action's help or read the whole request with `--body -`.

For encrypted direct messages, use `rchat-cli read dm:5` and `rchat-cli send dm:5 --edit` with an approved device. API actions can return encrypted envelopes. They refuse to send plaintext to an encrypted conversation or one whose encryption status is unknown.
