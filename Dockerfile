# Stage 1: Prepare dependency recipe
FROM rust:1.99.1-slim-trixie@sha256:1a939748a7cbab172de91a014e3804a97af1394a8c844faa67fce9401c4e40fb AS chef
RUN cargo install cargo-chef --version 0.1.78 --locked
COPY scripts/install-wasm-tools.sh /tmp/install-wasm-tools.sh
RUN apt-get update && apt-get install -y --no-install-recommends curl lld && rm -rf /var/lib/apt/lists/* \
    && sh /tmp/install-wasm-tools.sh
WORKDIR /app

# Stage 2: Generate recipe from workspace
FROM chef AS planner
COPY . .
RUN cargo chef prepare --bin server --recipe-path recipe.json

# Stage 3: Build dependencies and WASM
FROM chef AS rust-builder
COPY --from=planner /app/recipe.json recipe.json
RUN CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld" CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld" cargo chef cook --release --recipe-path recipe.json --bin server

# The Rust and Wasm layers depend on workspace sources, protocol definitions and embedded assets.
COPY Cargo.toml Cargo.lock ./
COPY apps/server/ apps/server/
COPY apps/desktop/ apps/desktop/
COPY crates/ crates/
COPY proto/ proto/
COPY assets/ assets/
# no-install: the wasm-bindgen above, and no unchecked wasm-opt download (the module is ~6% larger).
RUN wasm-pack build crates/wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release
RUN wasm-pack build crates/picture-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release
RUN wasm-pack build crates/network-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release
RUN wasm-pack build crates/media-strip-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release
RUN wasm-pack build crates/automation-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release
RUN wasm-pack build crates/crypto-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release
RUN wasm-pack build crates/p2p-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --profile p2p-fat --no-opt
RUN wasm-pack build crates/e2ee-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release

# Stage 4: Build Next.js
FROM oven/bun:1.4.4@sha256:1d22548f177f4ff38e0c15baa3c2c46c6c2060ba2d1bc573bb4720b407548f1d AS js-builder
WORKDIR /app

COPY package.json bun.lock bunfig.toml ./
COPY apps/web/package.json ./apps/web/
COPY docs/package.json ./docs/
COPY packages/plugin/package.json ./packages/plugin/
RUN bun install --frozen-lockfile

COPY . ./
COPY --from=rust-builder /app/apps/web/public/wasm ./apps/web/public/wasm
# The same modules as JavaScript, for pages without WebAssembly (binaryen comes from bun.lock).
COPY --from=rust-builder /usr/local/cargo/bin/wasm-bindgen /usr/local/bin/wasm-bindgen
COPY --from=rust-builder /app/target/wasm32-unknown-unknown/release/rchat_wasm.wasm /app/target/wasm32-unknown-unknown/release/rchat_picture_wasm.wasm /app/target/wasm32-unknown-unknown/release/rchat_media_strip_wasm.wasm /app/target/wasm32-unknown-unknown/release/rchat_automation_wasm.wasm /app/target/wasm32-unknown-unknown/release/rchat_crypto_wasm.wasm /tmp/
RUN bun scripts/wasm_js.ts /tmp/rchat_wasm.wasm /tmp/rchat_picture_wasm.wasm /tmp/rchat_media_strip_wasm.wasm /tmp/rchat_automation_wasm.wasm /tmp/rchat_crypto_wasm.wasm
# The encryption module is optimized for speed with the same binaryen.
RUN bun scripts/wasm_opt.ts
# The crypto module for the push worker, as classic scripts.
RUN bun scripts/wasm_sw.ts

ARG NEXT_PUBLIC_API_URL
ARG NEXT_PUBLIC_WS_URL
ARG NEXT_PUBLIC_PEERJS_HOST
ARG NEXT_PUBLIC_PEERJS_PORT
RUN bun run build
# The documentation site the server serves at /docs; --build-arg DOCS_BUILD=off leaves it out.
ARG DOCS_BUILD=on
RUN mkdir -p docs/dist && if [ "$DOCS_BUILD" != off ]; then bun run build:docs; fi
COPY deploy/peer/package.json deploy/peer/bun.lock deploy/peer/server.mjs /peer/
RUN cd /peer && bun install --frozen-lockfile --production

# Keep the hosted Next.js output in js-builder and reuse its optimized WASM for
# the CLI's portable frontend. Host-specific public addresses do not belong in it.
FROM js-builder AS cli-web
RUN unset NEXT_PUBLIC_API_URL NEXT_PUBLIC_WS_URL NEXT_PUBLIC_PEERJS_HOST NEXT_PUBLIC_PEERJS_PORT \
    && bun run build:desktop && bun scripts/bundle_docs.ts --built \
    && cp apps/web/out/index.html apps/web/out/404.html

FROM rust-builder AS server-builder
COPY --from=cli-web /app/apps/web/out /cli-web
ARG RCHAT_BUILD_COMMIT
RUN RCHAT_CLI_WEB_DIR=/cli-web CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld" CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld" cargo build --locked --release -p rchat-server --bin server -p rchat-cli-core --bin rchat-cli --features rchat-cli-core/serve

# Stage 5: Runtime
FROM debian:trixie-slim@sha256:62bd423aeee912639ca8ee681c2b762cb3e25137e0a92b20be455898a9f034ad
WORKDIR /app

RUN apt-get update && apt-get install -y ca-certificates curl && rm -rf /var/lib/apt/lists/*

COPY --from=oven/bun:1.4.4@sha256:1d22548f177f4ff38e0c15baa3c2c46c6c2060ba2d1bc573bb4720b407548f1d /usr/local/bin/bun /usr/local/bin/bun
RUN ln -s /usr/local/bin/bun /usr/local/bin/bunx

# A web build that was given its own PeerJS address keeps the separate PeerJS server (start.sh).
ARG NEXT_PUBLIC_PEERJS_HOST
ARG NEXT_PUBLIC_PEERJS_PORT
ENV NEXT_PUBLIC_PEERJS_HOST=${NEXT_PUBLIC_PEERJS_HOST}
ENV NEXT_PUBLIC_PEERJS_PORT=${NEXT_PUBLIC_PEERJS_PORT}

ENV NODE_ENV=production
ENV NEXT_TELEMETRY_DISABLED=1
ENV HOST=0.0.0.0
ENV SERVER_PORT=3000
ENV PORT=3001
ENV APP_MODE=full
# A direct DATABASE_URL wins over a mounted file. Keep the image default in
# a replaceable file so both the server and docker exec use the same source.
ENV DATABASE_URL_FILE=/etc/rchat-database

RUN printf '%s\n' /data/rchat.db > /etc/rchat-database \
    && groupadd --system rchat \
    && useradd --uid 10001 --gid rchat --home-dir /app --no-create-home --no-log-init rchat \
    && mkdir -p /data /app/.next/cache \
    && install -d -m 0700 -o rchat -g rchat /app/.rchat-cli \
    && chown rchat:rchat /data /app/.next/cache
VOLUME /data

COPY --from=js-builder /app/apps/web/.next/standalone/node_modules ./node_modules
COPY --from=js-builder /app/apps/web/.next/standalone/apps/web ./
COPY --from=js-builder /app/apps/web/.next/static ./.next/static
COPY --from=js-builder /app/apps/web/public ./public
COPY --from=js-builder /app/docs/dist ./docs/dist
COPY --from=js-builder /peer /app/peer
COPY --from=server-builder /app/target/release/server /app/server
COPY --from=server-builder /app/target/release/rchat-cli /usr/local/bin/rchat-cli
COPY --chmod=755 deploy/start.sh /app/start.sh

USER rchat
RUN rchat-cli --help > /dev/null && rchat-cli serve --help > /dev/null \
    && rchat-cli version --verbose | grep -Fx 'Embedded web client: on' \
    && rchat-cli web --help > /dev/null \
    && test -w /app/.rchat-cli

EXPOSE 3000 3478/udp 49160-49415/udp

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/app/start.sh", "healthcheck"]

CMD ["/app/start.sh"]
