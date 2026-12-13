---
title: Heroku
description: Set the public address, create the first account and check the web dyno.
sidebar:
  order: 4
---

[Deploy to Heroku](https://www.heroku.com/deploy?template=https://github.com/RobbyV2/RChat) builds the Docker image and provisions one Basic web dyno and an Essential-0 Postgres database. Heroku charges for both.

## First sign-in

1. In the Heroku dashboard, open **Settings → Domains** and copy the app's HTTPS address (including the Heroku-assigned suffix), then set `PUBLIC_URL` in **Config Vars**. For a custom domain, set `PUBLIC_URL` to the custom domain's HTTPS address.
2. Leave sign-up closed. Open **More → Run console** and run `/app/server user create yourname` with your chosen username. The first account administers the site. Save the temporary password privately.
3. Open the address in `PUBLIC_URL`, sign in and change your password. To let people register, open sign-up in site administration.

## Health and storage

Open [the health endpoint](/api/health) on your instance to see whether the web process responds. [Readiness](/api/ready) includes the database and realtime connections. Heroku assigns the public port at every start.

Leave `DATABASE_URL` attached to Heroku Postgres. [Uploads](/docs/run/storage/) share the database by default. Files on the dyno disappear on restart. Configure [backups](/docs/run/backups-and-upgrades/) and keep a copy of `PASSWORD_PEPPER` with your other secrets.

Keep one web dyno unless you configure [shared state](/docs/run/scaling/). Heroku routes HTTPS and WebSockets. For calls that require a TURN relay, configure an external relay under [settings](/docs/reference/settings/).
