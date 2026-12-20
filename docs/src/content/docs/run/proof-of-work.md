---
title: Proof of work
description: Choose who solves a puzzle, tune its cost and keep older apps working during an upgrade.
sidebar:
  order: 7
---

RChat asks an app to do a short calculation before it uses the API. The answer buys a trust token that pays for many requests. This puts a cost on repeated requests while letting someone read a conversation without solving a puzzle for each message.

## Upgrading an instance

Proof of work starts enabled on new and upgraded instances. The hosted web app updates itself. Older apps can show “This instance needs a newer version of the app” when reopening a signed-in account. At sign-in, some show a wait message instead. Waiting alone won’t let those apps sign in. Update the app or use the compatibility settings below. Existing sessions stay signed in.

To give people time to update, set both values before the first start.

```dotenv
POW_WHO=none
POW_SIGNIN=off
```

On a running instance, choose **Nobody** under **Who solves** and turn off the sign-in check in Site administration. Leave the optional page check off. When everyone has updated, restore `POW_WHO=both` and `POW_SIGNIN=on`. During a rolling restart, only the updated copies enforce these checks. See [Backups and upgrades](/docs/run/backups-and-upgrades/) for the restart order.

## Choosing the checks

- `FEATURE_POW` controls the whole feature. Turning it off also disables the challenge and token endpoints.
- `POW_WHO` selects `both`, `guests`, `accounts` or `none` for ordinary API requests. The separate `POW_SIGNIN` check covers sign-in, sign-up and recovery.
- `FEATURE_POW_PAGES` asks browsers to solve before loading a page. It defaults to off. Keep it off if a reverse proxy already challenges visitors. A page pass lasts seven days by default.

Check the client address in **Network check** before configuring `POW_EXEMPT_RANGES` or `POW_SUSPECT_RANGES`. An exemption for the address shared by a whole proxy can accidentally cover all its visitors. See [Proxy and TLS](/docs/run/proxy/).

## Tuning the cost

Start with the defaults and check sign-in on a slower phone. The strength controls give an estimated time. A puzzle can finish sooner or later on any particular try.

| Setting           |    Default | Meaning                                      |
| ----------------- | ---------: | -------------------------------------------- |
| `POW_WORK`        |  1,048,576 | Expected tries for a standard account puzzle |
| `POW_WORK_SIGNIN` |  4,194,304 | Expected tries for a sign-in puzzle          |
| `POW_WORK_MAX`    | 33,554,432 | Above this the client is told to wait        |
| `POW_K`           |         16 | Parts the client can solve in parallel       |

Risk and load can increase the work. To change how often people solve, adjust the lifetime or budget of each token. By default a guest gets 3,000 units for one hour and an account gets 30,000 for twelve hours. Either limit ends the token. A sign-in token covers up to ten attempts in fifteen minutes. Registration spends all remaining attempts.

For a per-request adjustment, `POW_CLASSES={"search":{"cost":8}}` changes searches from five units to eight. For rules based on traffic, start with `deploy/pow-policy.example.yaml` and set `POW_POLICY_FILE` to a private copy. Check the scope of each rule before enabling it.

## Troubleshooting

If sign-in works but every request asks for a new check, verify that the proxy forwards `Authorization`, `X-Trust-Client` and `X-Trust-Token` unchanged. Check that the browser can fetch `/pow/rchat_pow.wasm` without a challenge or redirect. A script can [request and reuse its own token](/docs/api/self-bots/).

The optional `SECURITY_LOG=on` records client addresses, route templates and events such as rejected answers. Restrict access and rotate the logs. An ordinary wait or renewal is different from an invalid answer. The `deploy/crowdsec` example counts failed sign-ins and invalid proofs separately.
