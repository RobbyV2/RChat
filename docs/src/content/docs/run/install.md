---
title: Install and first run
description: Prerequisites, the first start from source, and where the app, the API and these docs open.
sidebar:
  order: 1
---

An instance is one server process that serves the web app, the API, realtime connections, P2P signaling and these docs from one address. The server runs on Linux, Windows and macOS, from source or via the Docker image.

## Prerequisites

- Rust (stable)
- Bun 1.4 or newer
- [just](https://github.com/casey/just) 1.54 or newer

## First run

```sh
cp .env.local.example .env.local
just src install
just src dev
```

`just src install` installs the JavaScript dependencies, including the Tauri CLI for desktop and mobile. `just src install` also installs `wasm-pack` 0.15.1 and `wasm-bindgen` 0.2.129. The installer verifies the published WebAssembly tools before installing them.

`just src dev` builds the WebAssembly module, starts the Next.js dev server on `PORT` (3001), and starts the Rust server on `SERVER_PORT` (3000), which answers the API and passes every other page to Next.js. Open http://localhost:3000. With open registration, the first account becomes the site admin. For other modes, [create the administrator account from the command line](/docs/run/accounts-cli/) before letting people sign up.

## Command-line package

Download the `rchat-cli` archive for your platform from [RChat releases](https://github.com/RobbyV2/RChat/releases) and compare its SHA-256 with the entry in that release's `SHA256SUMS`. Extract `rchat-cli` or `rchat-cli.exe` into a directory on your PATH. Check `rchat-cli version --verbose` for the server and embedded web client. Both should be on in the release build.

Use `rchat-cli web` for a local copy of the browser app. Open the address it prints and connect to an existing instance. The browser signs in separately from the [command-line client](/docs/use/command-line/).

Use `rchat-cli serve` to run an instance with the embedded app. Run it from the directory containing the instance's settings and data. To use a host command in this guide, replace `server` with `rchat-cli serve`. For example, `rchat-cli serve user create alex` creates an account.

To build the same features from a checkout, run these commands from the repository root after `just src install`. The directory passed to the compiler contains the portable web export and documentation.

```sh
just src build-client
RCHAT_CLI_WEB_DIR="$PWD/apps/web/out" cargo build --locked --release -p rchat-cli-core --bin rchat-cli --features serve
target/release/rchat-cli version --verbose
```

## Docs

When running from source, `bun run build:docs` writes this site to `docs/dist`. Open it at http://localhost:3000/docs/. To run the docs on their own, use `just src docs` and open http://localhost:4321/docs/.

The desktop server and `rchat-cli serve` use the docs bundled with their embedded web app. Set `DOCS_DIR` to serve a different build from disk. Set `FEATURE_DOCS=off` to turn off the instance's documentation in either case. See the [settings reference](/docs/reference/settings/).

## Settings

The server reads each setting from the process environment, falling back to the nearest `.env.local` (then `.env`) in or above the startup directory. `.env.local.example` documents every setting, and the [settings reference](/docs/reference/settings/) lists defaults and ranges. An invalid value stops the server at start and names the variable.

Settings marked "Also on the admin page" in the reference can also change while the server runs, under Site administration. At a start, a value changed in the file is applied, and an unchanged one leaves the admin page's choice. `SETTINGS_PINNED` makes listed settings follow the file at every start and read-only on the admin page.

## Browsers

The web app supports current Chrome, Edge and Firefox. Safari and iOS work from version 16.4.
