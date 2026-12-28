<p align="center">
  <img src="assets/rchat_logo.png" alt="RChat" width="440">
</p>

<p align="center">
  <a href="https://github.com/RobbyV2/RChat/actions/workflows/ci.yml"><img src="https://github.com/RobbyV2/RChat/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/RobbyV2/RChat/pkgs/container/rchat"><img src="https://img.shields.io/badge/ghcr-weekly-4f46e5" alt="Weekly image"></a>
  <img src="https://img.shields.io/badge/license-MIT-green" alt="MIT license">
  <img src="https://img.shields.io/badge/Rust-axum-b7410e" alt="Rust">
  <img src="https://img.shields.io/badge/Next.js-16-black" alt="Next.js">
  <img src="https://img.shields.io/badge/storage-sqlite%20%7C%20postgres-336791" alt="Storage">
</p>

# RChat

RChat is a semi-anonymous chat app with a layout like Discord. It runs on your own machine. It uses no external services, no email and no tracking.

<p align="center">
  <img src="docs/screenshots/chat-dark.png" alt="A server channel in the dark theme with a join notice, mentions, replies, reactions, a forwarded message, a pin notice and online members" width="900">
</p>

Runs on Linux, Windows, macOS, iOS, Android and in your browser.

## Features

- Servers with text channels, voice channels, threads, categories and roles
- [Automations](docs/src/content/docs/use/automations.md) with counters, levels, a leaderboard, giveaways and staff safety
- A searchable [command log](docs/src/content/docs/use/command-log.md) with local history and JSON or CSV export
- Direct messages, friends, blocking and an inbox for Letters with forwarding, scheduled delivery, rules and optional encryption
- Profile posts, a Following feed and RSS for public posts
- A searchable server browser with previews, forum answers and scheduled stages
- [Workspace apps](docs/src/content/docs/run/workspace-apps.md) for forms, boards, documents and spreadsheets in supported hosted conversations
- A [command line client](docs/src/content/docs/use/command-line.md) for terminal chat, file transfers, voice calls, offline reading and scripting
- Voice, video and screen share, in channels and in DMs, with live microphone, camera and output switching
- P2P contacts, DMs, servers, calls and files, kept on the members' devices
- Replies, mentions, reactions (including system messages), pins, forwarding, polls, link previews, scheduled messages and a combined GIF/emoji picker with a local GIF library
- Disappearing messages per channel and per role (shortest timer wins)
- File uploads and text-only channels
- Restricted channels, slow mode, server passwords and invite links
- Two-factor sign-in with an authenticator app, recovery codes and optional backup phrases
- Moderation, a profanity filter and a site admin panel with registration codes, access profiles and multiple site administrators
- Onboarding with server rules, questions and a waiting list
- Server and client-side automations for filters, welcomes, role panels, tickets, starboards, sticky messages, logs and server commands
- Reminders of messages and notes
- Guests who read public servers, and post or talk where allowed
- Chat and voice channels that other sites can embed
- Sensitive channels that ask before opening
- Spoilers and hidden previews
- Fun effects with a switch for each kind: seasonal rain, confetti on reactions and phrases, and a vintage style
- Accounts with no email or phone number, plus encrypted device transfer
- Search, a command palette, notification settings and settings sync
- Dark and light themes, responsive phone, foldable and desktop layouts, a PWA, and desktop (with auto-updates and custom streamer-mode program lists) and mobile apps
- [Federation](docs/src/content/docs/run/other-instances.md) for joining remote servers, sharing rooms and exchanging Letters between instances
- Optional [server plugins](docs/src/content/docs/run/server-plugins.md) compiled into the operator's server

## Setup

Install Rust, Bun 1.4 or newer and [just](https://github.com/casey/just) 1.54 or newer (on Windows, use the installers on [rustup.rs](https://rustup.rs) and [bun.sh](https://bun.sh)):

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
curl -fsSL https://bun.sh/install | bash
cargo install just
```

Then install the rest and start it:

```bash
cp .env.local.example .env.local
just src install
just src dev
```

`just src install` installs the JavaScript packages, the WebAssembly Rust target, wasm-pack, wasm-bindgen and the Tauri CLI. Open http://localhost:3000. With open registration, the first account becomes the site admin. `just --list src` lists the other commands.

Every instance serves the docs at http://localhost:3000/docs/ (`/docs`), built by `just src prod` and the Docker image, or by `bun run build:docs` for `just src dev`.

Use `just py` to build the [Python client](docs/src/content/docs/api/client-library.md) in a local virtual environment. The same guide covers Rust.

### Command-line client

Download the `rchat-cli` archive for your platform from [GitHub Releases](https://github.com/RobbyV2/RChat/releases), compare its SHA-256 with the corresponding entry in `SHA256SUMS`, then extract `rchat-cli` or `rchat-cli.exe` into a directory on your PATH. The archive includes reference pages and shell completions.

Run `rchat-cli version --verbose` to check the installed build. Release packages include both the server and embedded web client. `rchat-cli web` opens a local listener for the web app. `rchat-cli serve` runs an instance. A local `cargo build --locked --release -p rchat-cli-core --bin rchat-cli` builds only the command-line client. See [building the full CLI](docs/src/content/docs/run/install.md#command-line-package) and the [CLI guide](docs/src/content/docs/use/command-line.md).

List API operations with `rchat-cli api`. Use `rchat-cli admin` for the site administrator commands. These lists are available offline. Replace `chat.example` and `alice` with your own instance and username.

```sh
rchat-cli catalog letters
rchat-cli api --tag Letters
rchat-cli --instance chat.example account login alice
rchat-cli whoami
rchat-cli account list
```

Enter passwords and authenticator codes only at the prompts. Use `rchat-cli account use <account-id>` to switch accounts and `rchat-cli account logout` to sign out. For automation, grant only the necessary permissions to a personal token and set `RCHAT_TOKEN_FILE` to the path of its private file.

Browse [CLI actions](docs/src/content/docs/use/cli-actions.md) offline. To share your own guest-visible profile posts, configure a [Matrix room](docs/src/content/docs/use/matrix.md), [XMPP contact](docs/src/content/docs/use/xmpp.md), [Mastodon account or PeerTube channel](docs/src/content/docs/use/fediverse-publishing.md). Each copy requires a preview and confirmation.

The Docker image includes the CLI at `/usr/local/bin/rchat-cli`. The [server commands](docs/src/content/docs/run/accounts-cli.md) manage the instance directly.

## Deployment

- Deployment platforms: run the published Docker image or server binary on any platform that supports your database, storage and WebSocket proxy. [app.json](app.json) is an optional example for platforms that consume that format. No platform-specific manifest is required.
- From source: `just src prod` builds and serves RChat on http://localhost:3000 (`SERVER_PORT`). For an opt-in PGO-optimized server binary, run `just src build-api-pgo` (`scripts/pgo-server.sh`).
- Docker: `docker run -p 3000:3000 -v rchat-data:/data ghcr.io/robbyv2/rchat:latest` serves RChat on http://localhost:3000 (`weekly` for the newest weekly build).
- Multi-replica with nginx, Postgres and Valkey: `docker compose -f deploy/compose.scale.yml up -d` serves RChat on http://localhost:8080; see the top of `deploy/compose.scale.yml` for required variables.
- Kubernetes: use the [Helm chart](deploy/helm/rchat/README.md), or with Kustomize fill in `deploy/k8s/secrets.env` (from `secrets.env.example`), the `REPLACE` values in `deploy/k8s/config.yaml` and the host in `deploy/k8s/ingress.yaml`, then run `kubectl apply -k deploy/k8s`.

Put a reverse proxy in front of `SERVER_PORT` on the HTTPS address set in `PUBLIC_URL`. Forward WebSocket upgrades and keep browser challenges off API and app traffic. See [Proxy and TLS](docs/src/content/docs/run/proxy.md).

Proof of work is on by default, including after an upgrade. The hosted web app updates itself. To keep older apps and scripts working, set `POW_WHO=none` and `POW_SIGNIN=off` before the first start. See [Proof of work](docs/src/content/docs/run/proof-of-work.md).

`server user create <name>` makes an account with a temporary password and `server user reset-password <name>` resets a password, also while the server runs (Docker: `docker exec <container> /app/server user create <name>`).

Never run an older release on a database that a newer release upgraded.

Upgrading from 0.3.x to 0.4.0 adds database tables and changes no existing server until an owner enables onboarding, disappearing messages or automations. With multiple replicas, finish restarting every replica before enabling onboarding.

Encrypted storage is off until a server or DM enables encrypted storage; set `ENCRYPTION_KEYS` (see `.env.local.example`) to keep keys off the server.

The compliance archive runs on the replica where `E2EE_COMPLIANCE_KEY_FILE` and `E2EE_COMPLIANCE_DIR` are set; keep `E2EE_COMPLIANCE_DIR` on encrypted storage.

Back up SQLite with `server db backup <path> --recipient age1...` (restored with `server db restore`); on Postgres use `pg_dump`.

Ended server passwords and invites keep their IDs and use counts for join history. Allow space for all the passwords a server issues. Managers can export older entries through `GET /api/v1/servers/{key}/passwords?ended=1`, following `next` as the next request's `cursor`.

### Sign-in (SSO)

OIDC sign-in and SCIM provisioning are configured in [.env.local.example](.env.local.example). Create the local site admin with `server user create <name>` first. [deploy/authentik](deploy/authentik/README.md) is a local example.

### Sign in with this instance

Use this instance as an OpenID Connect provider for another service. Set `PUBLIC_URL`, then open **Settings → Developer** to register the service and its callback addresses. People review the requested permissions before signing in. They can end sign-ins or remove access in **Settings → Connected applications**.

For a service behind a reverse proxy, site admins can use **Site administration → Applications → New proxy application**. See [sign-in and access rules](docs/src/content/docs/run/applications.md) and [nginx, Caddy and Traefik examples](deploy/forward-auth/README.md).

### Run only the app

`just src client` builds the web client alone and serves RChat on http://localhost:3000 (`PORT`), where you add instances manually. `just src build-client` outputs the static bundle into `apps/web/out/` for any static host that returns `index.html` for unknown paths.

## Configuration

Two-factor secrets and sign-in keys use `ACCOUNT_SECRETS_KEY` when set. Without a configured key or key service, the server keeps the encryption key in its database.

Every setting is documented in [.env.local.example](.env.local.example) with defaults and ranges. Copy `.env.local.example` to `.env.local`, or pass the environment variable names directly (`docker run -e NAME=value`). The Compose stack reads `RCHAT_*` variables from `deploy/.env`, and Kubernetes reads `deploy/k8s/config.yaml`.

Set `RCHAT_CONFIG` to an [access file](deploy/rchat.toml.example) or supply its contents in `RCHAT_CONFIG_TOML`. Run `server config check` to review warnings and account IDs before `server config apply`. Keep registration codes in separate files using `code_file`. Use `server config export --users` to include account assignments in an export.

File settings stay locked if the file disappears. Apply a file containing only `version = 1` to release all locks and revoke file-managed codes. A missing or invalid configured file stops startup. After a rolling update, apply the final file once more. `SITE_ADMINS_MIN` defaults to one usable administrator. The file can override this with `[site_admins]` and `min = 0` to allow removing the last administrator.

| Variable               | Default     | What it does                                                                           |
| ---------------------- | ----------- | -------------------------------------------------------------------------------------- |
| `APP_MODE`             | `full`      | `full` serves the API and the app. `api-only` serves only the API.                     |
| `HOST`                 | `127.0.0.1` | The address the server listens on. Use `0.0.0.0` for remote access.                    |
| `SERVER_PORT`          | `3000`      | The public port.                                                                       |
| `DATABASE_URL`         | `rchat.db`  | A sqlite file, or a `postgres://` URL.                                                 |
| `PUBLIC_URL`           | none        | The address people open, for example `https://chat.example.com`.                       |
| `INSTANCE_NAME`        | `RChat`     | The name people see for your instance.                                                 |
| `AUTH_REGISTRATION`    | `open`      | Sign-up mode. Choose `open`, `codes`, `sso` or `closed`.                               |
| `FEATURE_FILE_UPLOADS` | `on`        | File uploads to this instance, `on` or `off`.                                          |
| `UPLOAD_MAX_MIB`       | `25`        | The largest upload in MiB. Raise your proxy's body size limit to match.                |
| `S3_ENDPOINT`          | none        | Stores uploads in an S3 bucket, with `S3_BUCKET`, `S3_ACCESS_KEY` and `S3_SECRET_KEY`. |
| `TRUSTED_PROXIES`      | none        | Proxy addresses to trust for the real client address. Set it behind a proxy.           |

`SECURITY_LOG=on` records client IP addresses for sign-in failures, rate limits and proof of work refusals. It defaults to off.

## Desktop and mobile apps

The apps connect to an instance you enter on first launch. They need the [Tauri prerequisites](https://tauri.app/start/prerequisites/).

- Desktop: `just src desktop` opens the app. `just src desktop-build` writes installers for your system to `target/release/bundle/`.
- Android: `just src mobile-init android`, then `just src android-build` writes an APK to `apps/desktop/src-tauri/gen/android/app/build/outputs/apk/`. Install it with `adb install <apk>`.
- iOS (on a Mac): `just src mobile-init ios`, then `just src ios-sideload` writes `apps/desktop/src-tauri/gen/apple/build/RChat_sideload.ipa`. Install it with a sideloading app such as AltStore or Sideloadly.

## Releases

Stable releases and weekly pre-releases (every Monday) are on [GitHub Releases](https://github.com/RobbyV2/RChat/releases). Each includes the apps, the standalone web client, the command-line client, the server and `SHA256SUMS`.

## License

MIT. See [LICENSE](LICENSE).
