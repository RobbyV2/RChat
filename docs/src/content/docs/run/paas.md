---
title: Container platforms
description: Deploy the container on a platform that runs Docker images.
sidebar:
  order: 4
---

The repository's [`app.json`](https://github.com/RobbyV2/RChat/blob/main/app.json) describes the image, health checks and common settings for platforms that read that format. Other platforms can run the same image from `ghcr.io/robbyv2/rchat:latest`.

Platforms that expose one dynamic web port should set `RCHAT_SINGLE_PORT=true`. The server and the image's health check use the platform's `PORT`. The web process listens on a separate loopback port.

Set `PUBLIC_URL` to the HTTPS address people open. If the platform assigns a host name, set `RCHAT_PLATFORM_DOMAIN` to that name and leave `PUBLIC_URL` empty. Supply a persistent PostgreSQL address in `DATABASE_URL` or mount it as a [secret file](/docs/run/docker/) and set `DATABASE_URL_FILE` to its path.

If the platform supports a release or pre-deploy step, run `/app/start.sh migrate` from the image's working directory. This runs `/app/server db migrate` once with the same database settings as the web process. It needs no web port. Start the new containers only if the command succeeds. When old containers keep serving requests during that step, [prepare their PostgreSQL connection pools](/docs/run/backups-and-upgrades/#upgrades) before deploying the new image.

Keep `PASSWORD_PEPPER`, `DATABASE_URL` and any storage credentials in the platform's secret store. Use a persistent database and object storage for data that must survive replacement of a container.

The readiness endpoint is `/api/ready` and the liveness endpoint is `/api/health`. Inside the container, run `/app/start.sh healthcheck` to test the web process with the platform port. With the server binary, use `server health` for liveness and `server health --ready` before sending traffic. Both commands exit with a nonzero status on failure. Forward HTTPS and WebSocket upgrades to the server port. Keep one process unless shared state and the scaling settings are configured.
