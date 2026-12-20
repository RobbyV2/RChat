import { describe, expect, test } from 'bun:test'
import type Peer from 'peerjs'
import type { DataConnection } from 'peerjs'
import { endpointsFrom, InstanceConnection } from '../instances'
import { RelayBook } from '../relays'
import { TransportError } from '../p2p/node'
import { PeerTransport, pipeOf } from '../p2p/transport'
import { joinToken, keyId, newKeyPair, verify } from '../p2p/keys'
import { fromB64u, utf8 } from '../p2p/canonical'

// A PeerJS server that takes the WebSocket but never says OPEN (a proxy that doesn't pass the
// upgrade on, a blocked or stalled socket) must not leave P2P on "Connecting" for good.

class SilentPeer {
  destroyed = false
  options: Record<string, unknown> = {}
  _handleMessage() {}
  on() {
    return this
  }
  off() {
    return this
  }
  destroy() {
    this.destroyed = true
  }
}

function transportOwner(host: string) {
  const watchers = new Set<() => void>()
  const relays = new RelayBook(() => ({
    instance: [{ urls: `stun:${host}` }],
    helpers: true,
    relayOnly: false,
    instanceTurn: false,
    forced: null,
  }))
  return {
    conn: new InstanceConnection(endpointsFrom(`https://${host}`, null)),
    relays,
    ice: {
      onChange(fn: () => void) {
        watchers.add(fn)
        return () => void watchers.delete(fn)
      },
    },
    watchers,
  }
}

describe('PeerJS transport', () => {
  test('a peer id goes in with the proof of the challenge the server hands out, else a random token', async () => {
    const peers: Record<string, unknown>[] = []
    class OpenPeer extends SilentPeer {
      constructor(_id: string, options: Record<string, unknown>) {
        super()
        peers.push(options)
      }
      on(event?: string, fn?: () => void) {
        if (event === 'open') queueMicrotask(() => fn?.())
        return this
      }
    }
    const asked: string[] = []
    const real = globalThis.fetch
    const answer = (status: number, text: string) =>
      (async (url: string | URL | Request) => {
        asked.push(String(url))
        return new Response(text, { status })
      }) as typeof fetch
    const challenge = `12.${'ab'.repeat(16)}`
    try {
      const transport = new PeerTransport(
        {},
        OpenPeer as unknown as typeof Peer,
        1000,
        transportOwner('one.example')
      )
      const listen = () =>
        transport.listen(
          'rcp-test',
          () => {},
          () => {},
          c => `proof of ${c}`
        )
      globalThis.fetch = answer(200, challenge)
      ;(await listen()).close()
      expect(asked).toEqual(['https://one.example:443/peerjs/peerjs/challenge'])
      expect(peers[0].token).toBe(`proof of ${challenge}`)
      globalThis.fetch = answer(404, 'Not found')
      ;(await listen()).close()
      expect(/^[0-9a-f]{16}$/.test(String(peers[1].token))).toBe(true)
    } finally {
      globalThis.fetch = real
    }
  })

  test('each listener uses its owner’s signaling endpoint, ICE and subscriptions', async () => {
    const peers: OpenPeer[] = []
    class OpenPeer extends SilentPeer {
      constructor(
        _id: string,
        public options: Record<string, unknown>
      ) {
        super()
        peers.push(this)
      }
      on(event?: string, fn?: () => void) {
        if (event === 'open') queueMicrotask(() => fn?.())
        return this
      }
    }
    const a = transportOwner('one.example')
    const b = transportOwner('two.example')
    const listen = (account: typeof a) =>
      new PeerTransport({}, OpenPeer as unknown as typeof Peer, 1000, account).listen(
        'rcp-test',
        () => {},
        () => {}
      )
    const left = await listen(a)
    const right = await listen(b)
    try {
      expect(peers.map(p => p.options.host)).toEqual(['one.example', 'two.example'])
      expect(peers.map(p => p.options.config)).toEqual([
        a.relays.autoConfig(),
        b.relays.autoConfig(),
      ])
      expect(a.relays.autoConfig()).not.toEqual(b.relays.autoConfig())
      left.close()
      expect(a.watchers.size).toBe(0)
      expect(b.watchers.size).toBe(1)
      expect(peers[1].destroyed).toBe(false)
    } finally {
      left.close()
      right.close()
    }
    expect(b.watchers.size).toBe(0)
  })

  test('listening gives up when the signaling server never opens', async () => {
    const made: SilentPeer[] = []
    class Made extends SilentPeer {
      constructor() {
        super()
        made.push(this)
      }
    }
    const t = new PeerTransport(
      {},
      Made as unknown as typeof Peer,
      50,
      transportOwner('chat.example')
    )
    const err = await t
      .listen(
        'rcp-x',
        () => {},
        () => {}
      )
      .catch((e: unknown) => e)
    expect(err instanceof TransportError).toBe(true)
    expect((err as TransportError).kind).toBe('timeout')
    expect(made.length).toBe(1)
    expect(made[0].destroyed).toBe(true)
  })

  // PeerJS says so when there is no RTCPeerConnection (Firefox with media.peerconnection.enabled
  // off, Tor Browser): no server can help that.
  test('a browser without WebRTC is told apart from an unreachable server', async () => {
    class NoWebRtc {
      destroyed = false
      options: Record<string, unknown> = {}
      _handleMessage() {}
      on(event: string, fn: (e: unknown) => void) {
        if (event === 'error')
          setTimeout(() => fn({ type: 'browser-incompatible', message: 'no WebRTC' }), 0)
        return this
      }
      destroy() {
        this.destroyed = true
      }
    }
    const t = new PeerTransport(
      {},
      NoWebRtc as unknown as typeof Peer,
      5000,
      transportOwner('chat.example')
    )
    const err = await t
      .listen(
        'rcp-x',
        () => {},
        () => {}
      )
      .catch((e: unknown) => e)
    expect(err instanceof TransportError).toBe(true)
    expect((err as TransportError).kind).toBe('unsupported')
  })
})

test('the join token signs the id and the challenge with the device key', () => {
  const dk = newKeyPair()
  const challenge = `12.${'cd'.repeat(16)}`
  const [p, t, mac, key, sig] = joinToken(dk, 'rcp-x-2', challenge).split('.')
  expect([p, `${t}.${mac}`, key]).toEqual(['p1', challenge, keyId(dk.pk)])
  const signed = utf8(`rchat-peerjs-join1\0rcp-x-2\0${challenge}`)
  expect(verify(dk.pk, signed, fromB64u(sig))).toBe(true)
  expect(verify(newKeyPair().pk, signed, fromB64u(sig))).toBe(false)
})

describe('a PeerJS pipe during shutdown', () => {
  const fixture = (state: RTCDataChannelState, send: () => void | Promise<void>) => {
    let closes = 0
    const conn = {
      peer: 'alice',
      open: true,
      dataChannel: Object.assign(new EventTarget(), { readyState: state }),
      on: () => {},
      send,
      close: () => {
        closes++
      },
    }
    const pipe = pipeOf(conn as unknown as DataConnection, 4096)
    let notifications = 0
    pipe.onClose(() => notifications++)
    return { pipe, channel: conn.dataChannel, counts: () => [closes, notifications] }
  }

  test('a channel already closing cannot accept another encrypted frame', () => {
    let attempts = 0
    const { pipe, counts } = fixture('closing', () => {
      attempts++
    })
    expect(() => pipe.send(new Uint8Array(1))).toThrow('closed')
    expect(attempts).toBe(0)
    pipe.close()
    expect(counts()).toEqual([1, 1])
  })

  test('an RTC error before the PeerJS close event retires the encrypted stream', () => {
    let attempts = 0
    const { pipe, channel, counts } = fixture('open', () => {
      attempts++
    })
    pipe.send(new Uint8Array(1))
    // A send accepted by the browser can fail later without a rejected promise.
    channel.dispatchEvent(new Event('error'))
    expect(counts()).toEqual([1, 1])
    expect(() => pipe.send(new Uint8Array(1))).toThrow('closed')
    channel.dispatchEvent(new Event('error'))
    expect(attempts).toBe(1)
    expect(counts()).toEqual([1, 1])
  })

  test('an asynchronous send failure ends the pipe exactly once', async () => {
    const { pipe, counts } = fixture('open', () => Promise.reject(new Error('connection lost')))
    pipe.send(new Uint8Array(1))
    await Promise.resolve()
    expect(() => pipe.send(new Uint8Array(1))).toThrow('closed')
    expect(counts()).toEqual([1, 1])
  })

  test('a synchronous send failure reaches the caller and ends the pipe', () => {
    const { pipe, counts } = fixture('open', () => {
      throw new Error('connection lost')
    })
    expect(() => pipe.send(new Uint8Array(1))).toThrow('connection lost')
    expect(counts()).toEqual([1, 1])
  })
})
