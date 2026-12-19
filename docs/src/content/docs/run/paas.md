---
title: Container platforms
description: Deploy the container on a platform that runs Docker images.
sidebar:
  order: 4
---

The repository's [`app.json`](https://github.com/RobbyV2/RChat/blob/main/app.json) describes the image, health checks and common settings for platforms that read that format. Other platforms can run the same image from `ghcr.io/robbyv2/rchat:latest`.

Platforms that expose one dynamic web port should set `RCHAT_SINGLE_PORT=true`. The image then uses the platform's `PORT` for the server and keeps the web process on the other internal port. Set `DATABASE_URL` to a persistent PostgreSQL database and `PUBLIC_URL` to the HTTPS address people open.

Run `/app/server db migrate` in the platform's release or pre-deploy step when it supports one. Keep `PASSWORD_PEPPER`, `DATABASE_URL` and any storage credentials in the platform's secret store. Use a persistent database and object storage for data that must survive replacement of a container.

The readiness endpoint is `/api/ready` and the liveness endpoint is `/api/health`. Forward HTTPS and WebSocket upgrades to the server port. Keep one process unless shared state and the scaling settings are configured.
