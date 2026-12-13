---
title: Deploy from source
description: Production builds from the repository, an API-only server and a standalone web app.
sidebar:
  order: 2
---

## Full instance

```sh
just src prod
```

The recipe builds the WebAssembly module, the Next.js app (standalone), these docs and the release server binary, then starts:

- The Next.js server on `PORT` (3001), bound to `FRONTEND_HOST` (127.0.0.1).
- The separate PeerJS server from `deploy/peer`, only when the settings ask for one: `PEERJS_BUILTIN=false`, or `PEERJS_PORT`, `PUBLIC_PEERJS_URL`, `NEXT_PUBLIC_PEERJS_HOST` or `NEXT_PUBLIC_PEERJS_PORT` set.
- The Rust server on `SERVER_PORT` (3000) at `HOST`.

Open `http://<HOST>:<SERVER_PORT>`, by default http://localhost:3000. Each build step is skipped when none of the step's inputs changed since the last build. `just src prod rebuild`, or `RCHAT_REBUILD=1` before any build recipe, builds everything again. `DOCS_BUILD=off` skips the docs, and the server then answers `/docs` with a page saying they are not built.

`just src build-all` builds these artifacts without starting them, and `just src start-prod` starts the last build. The server binary is at `target/release/server`.

When `PUBLIC_URL` is set during the docs build, the site includes a sitemap for `PUBLIC_URL`. Builds with no fixed public address can be served on any instance.

## API only

`APP_MODE=api-only` serves the API, realtime connections, P2P signaling and `/docs`, without the web app. `just src api` runs API-only mode from source. The release archives `rchat-server_<version>_<platform>` package this binary as `rchat-server` for Linux, macOS and Windows, accepting all `server` commands.

## The web app alone

```sh
just src build-client
```

The client-only build lands in `apps/web/out/`. Serve `apps/web/out/` on any static host that falls back to `index.html` for unknown paths; users pick instances on first open. `just src client` builds and serves the client at http://localhost:3000 (`PORT` changes the port).

`just src build-static https://api.example.com` builds the web app pinned to `https://api.example.com`.
