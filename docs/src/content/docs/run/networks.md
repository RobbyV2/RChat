---
title: Signed addresses and mesh
description: Check a signed instance address, connect an optional radio gateway and verify private relay choices.
sidebar:
  order: 18
---

## Check an instance address

Keep `PUBLIC_URL` on the primary HTTPS origin. With `NET_CARD=on`, set `NET_CARD_CLIENT_CID` to the CID of the client you serve. Check the address card in site administration. Your reverse proxy must pass `/.well-known/rchat-card` to the API role. Renewing a live card changes its sequence and CID. Renewing an anchor also requires updating the external name record to refer to the new anchor.

- For ArNS, enable `ARNS` and give `ARNS_GATEWAYS` at least two distinct HTTPS gateway origins. Confirm that both report the same transaction. Disagreement stops the lookup.
- For operator ENS checks, point `ENS_HELIOS_RPC` at a loopback mainnet Helios instance that you operate and synchronize against a trusted checkpoint. An example is `http://127.0.0.1:8545`. The administrator can inspect the `io.github.robbyv2.rchat.card` record. RChat cannot attest the process listening on the configured port.
- For first contact by an `.eth` name, independently obtain the exact `ipfs://` anchor record and the canonical HTTPS address. Check the signed anchor and compare the identity before continuing. An operator lookup alone cannot establish device trust.

Each alias on a multi-domain site needs its own HTTPS address. Forward `/.well-known/rchat-domain/{nonce}` as well. Follow the [domain verification steps](/docs/run/scaling/#sign-in-on-another-domain) to test sign-in between addresses.

## Offer a read-only Tor or I2P mirror

Use a single server with a public HTTPS primary and signed cards enabled. Leave Redis and separate public API, WebSocket and PeerJS addresses unset. RChat checks an existing service operated by you. Configure your tunnel to send its port 80 to RChat over loopback while preserving the original host name. Keep tunnel keys with the tunnel service.

| Mirror | Own origin                                                            | Dedicated local client                                                    |
| ------ | --------------------------------------------------------------------- | ------------------------------------------------------------------------- |
| Tor    | `TOR_MIRROR` with the complete HTTP origin of your v3 onion service   | `TOR_CLIENT_SOCKS` with the SOCKS listener, for example `127.0.0.1:9050`  |
| I2P    | `I2P_MIRROR` with the complete HTTP origin of your `.b32.i2p` service | `I2P_HTTP_PROXY` with the I2P HTTP listener, for example `127.0.0.1:4444` |

Use a bare HTTP origin without a path, port, user name or trailing slash. If you use both services, give them different loopback listeners. From the primary site, open **Tor and I2P mirrors**, select **Show configured mirrors**, review the origin, and explicitly approve its verification and publication. Each check asks the configured address for the signed card through its own transport. A failed check never falls back to the ordinary network.

After verification, open the mirror's root in a compatible browser. Check a public channel that allows guest RSS and a private channel that should remain unavailable. The mirror offers text and discovery information only. Sign-in, attachments, calls, WebFinger and ActivityPub stay on the primary. Verification expires after 24 hours or a restart. Publishing a mirror links it to the public site, and other people can keep issued cards.

## Pair a Meshtastic node

Prepare an encrypted secondary channel named `RChat` in Meshtastic. On a personal device, open **Manage mesh** and select USB or Bluetooth in a browser that supports it. Approve only the intended node. Check its identifier, channel and existing MQTT choice. The browser leaves the radio configuration in place.

Select the spaces to pair. Hosted pairing supports readable text channels and direct conversations without end-to-end encryption. Read-only spaces remain read-only. Check the message preview and the wait time before sending. Disconnecting a paired node revokes its access.

For the site gateway, run the jobs role and set `MESH_NODE=tcp:127.0.0.1:4403` for a local node. Check the site controls for `MESH` and `MESH_UPLINK`. With `MESH_DOWNLINK=on` on the API and jobs copies, users can separately choose direct conversations and up to three hosted text channels for delivery. A gateway first has to hear the paired node. Leave downlink off when testing receive-only operation.

### MQTT gateway

`MESH_MQTT_BROKERS_FILE` holds a private JSON array with up to eight entries. Each entry contains a broker `url`, a topic such as `msh/US/2/e/RChat/#` and the channel's base64 `psk` of 16 or 32 decoded bytes. Use `mqtts://` for remote brokers. Plain MQTT is limited to a loopback IP. Supply both `user` and `password` if the broker requires a login.

Omit `downlink` for receive-only operation. An outbound gateway also needs a verified gateway ID, a distinct dedicated sender number, the radio preset and the operator's licensing setting. Keep broker credentials and channel keys out of support messages. Verify locally with a test broker and an isolated node. Confirm that the paired space receives a single test message, an unpaired space receives none and disconnecting prevents further delivery.

### Private Waku relay

For a peer mesh session the operator can assign a dedicated private Waku light client to one account. Configure static private peers, disable public discovery and expose its REST API only on loopback. The light client must support Filter and Lightpush. A server process can have up to 16 entries in `WAKU_NODES_FILE`.

```json
[{ "name": "studio", "uid": 42, "port": 8645, "cluster": 66, "shard": 0 }]
```

Match the numeric user ID, port, private cluster and shard to your deployment. Cluster 1 is excluded. A node serves a single active filter. Keep requests for that session on the same API copy. The account selects an assigned node and enables relay for the current peer conversation. Closing the session ends that selection. A successful radio write or relay submission does not confirm delivery to the peer.

To verify the setup, use two test accounts on a private network. Check that only the assigned account sees its node and that an unopened conversation makes no subscription. Verify an encrypted test message, then turn relay off and confirm the filter closes. The site needs no relay configuration to pair a local radio.
