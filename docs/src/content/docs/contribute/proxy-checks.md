---
title: Proxy release checks
description: Verify that RChat honors the device's routes across the shell, calls, transfers and hosted instances.
sidebar:
  order: 5
---

Use a fresh test profile, disposable accounts on two test instances and a proxy you control. Record the app commit, OS and webview versions, proxy type and a pass or failure for each check. Retain only address and port counts. Keep credentials, tickets, message content and account identifiers out of reports.

## Automated Linux check

On Ubuntu 24.04 with the desktop build dependencies, Rust and Docker installed, run these commands at the repository root.

```sh
cargo build --locked --bin server
cargo build --locked -p rchat-desktop --features smoke --bin rchat
docker build -t rchat-proxy-smoke:local - < scripts/rig/proxies/Linux.Dockerfile
RCHAT_DESKTOP_BUILD_IMAGE=rchat-proxy-smoke:local RCHAT_TEST_EMBEDDED=1 \
  scripts/rig/proxies/linux_relay.sh target/debug/rchat target/debug/server
```

The app and two temporary instances share an isolated network namespace with only loopback. A separate observer reads IP headers and port pairs. The test distinguishes fixture setup, the SOCKS5 hop and the app by their source addresses. It fails on direct instance traffic, DNS, direct STUN, unexpected UDP or a dropped capture packet.

Both instances must report the proxy address. The webview signs in, uploads a file, attaches it to a message and verifies the downloaded bytes. The direct account exception and the identity on the same instance must produce different call policies. Proxied peers must receive separate local TURN listeners, gather only relay candidates and exchange data. Holding traffic during the transfer must close both relays. Restart the app with the saved hold, then resume and exchange data again. The script checks the embedded instance on each page load.

## Forwarder load tests

Run these on Linux with Docker Compose. The first test offers 50 Mbit/s in each direction for five seconds per route. It reports throughput, echo latency, forwarder CPU and host load. The second test keeps 1,000 authenticated loopback tunnels open for ten minutes, compares every echoed block, reports memory every minute and checks that pausing closes every tunnel. Allow at least 4,096 open file descriptors for the second test.

```sh
cargo build --locked --release -p rchat-forwarder --example proxy_rig
scripts/rig/proxies/test.sh target/release/examples/proxy_rig --load
cargo bench --locked -p rchat-forwarder --bench loopback -- --soak
```

## Release builds on each platform

Use a firewall rule and a header capture scoped to the app, including its webview and media processes. Permit the test proxy and local app services. Count and reject any other external traffic. Verify direct exceptions separately, with the named destinations allowed.

1. Start without a proxy and confirm a normal connection. Add a SOCKS5 proxy with remote name resolution and run **Network → Check**. Confirm the address belongs to the proxy. Repeat with the proxy unavailable and with a refused password. Neither case may retry directly.
2. Sign in, send a message, upload and download a file, play a video, join a call and transfer a file over P2P. Confirm no destination DNS, direct STUN or other off-proxy traffic. Check an explicit direct account exception and a separate P2P identity on that instance.
3. On desktop, host a temporary instance. Post a link in it. With previews off, confirm there is no destination lookup. Enable previews through the proxy and check the request at the hop.
4. Hold traffic while the call, video and socket are active. Confirm they stop, including after relaunch. Resume and check that newly opened connections use the configured route. Remove the proxy and verify normal operation.
5. Test a newer settings file in a disposable profile. Confirm that traffic stays on hold and the file remains byte-for-byte unchanged. Verify that proxy passwords are stored only in the platform keychain.

| Platform      | Additional checks                                                                                                                                                                                                                                                                       |
| ------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Linux         | Verify WebKitGTK proxy authentication, localhost bypass and runtime changes.                                                                                                                                                                                                            |
| Windows       | Verify WebView2 owner checks, restart on enable or hold, and relay-only calls. With no proxy, verify direct UDP between two apps.                                                                                                                                                       |
| macOS and iOS | Verify runtime proxy changes on macOS 14+ and iOS 17+. Include video playback through AVFoundation in the capture. On macOS 11–13 and iOS 16.4, verify system-only mode and recovery from a saved unsupported configuration.                                                            |
| Android       | Verify the WebView override callback before the first remote request, loopback bypass and the warning about other apps reaching the local proxy. Check the app UID's firewall drop count stays at zero. Repeat on a WebView without proxy override support and verify system-only mode. |
