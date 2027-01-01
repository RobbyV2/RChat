import { describe, expect, test } from 'bun:test'
import {
  hybridPublicOf,
  keyId,
  newKeyPair,
  peerId,
  pinDigest,
  signCert,
  signHcert,
  upgradeStatement,
  verifyHybrid,
  withSuffix,
  type KeyPair,
} from '../p2p/keys'
import { b64u, canonicalBytes, parseCanonicalBytes } from '../p2p/canonical'
import { HandshakeError, Initiator, Responder, type Me } from '../p2p/handshake'
import {
  chunk,
  Cipher,
  CHUNK_DATA,
  dataPayload,
  decodeFrame,
  encodeFrame,
  knownFrame,
  FrameType,
  HANDSHAKE_WIRE_MAX,
  MESSAGE_MAX,
  parseData,
  Reassembler,
  WIRE_MAX,
} from '../p2p/frames'
import { realClock, Session, type SessionOpts } from '../p2p/session'
import { PortSession } from '../p2p/session_host'
import { linkWriter, serveSession, type Request } from '../p2p/session_port'
import { malformed } from '../p2p/strike'
import { LOCAL } from '../p2p/limits'
import { ManualClock, pipePair, rivalProof, settle, waitFor } from './p2p_net'

const device = (suffix = 0): Me & { ik: KeyPair; hybrid: NonNullable<Me['hybrid']> } => {
  const ik = newKeyPair()
  const dk = newKeyPair()
  return {
    ik,
    dk,
    cert: signCert(ik, dk.pk, 1, 'test'),
    peer: withSuffix(peerId(dk.pk), suffix),
    hybrid: { up: upgradeStatement(ik), hcert: signHcert(ik, dk) },
  }
}

const fails = async (p: Promise<unknown>) => {
  try {
    await p
    return false
  } catch (e) {
    return e instanceof HandshakeError
  }
}

const eq = (a: Uint8Array, b: Uint8Array) => a.length === b.length && a.every((x, i) => x === b[i])

describe('handshake', () => {
  test('in-memory success with matching keys', async () => {
    const i = device()
    const r = device(2)
    const init = new Initiator(i, r.peer)
    const resp = new Responder(r, i.peer)
    const h2 = await resp.h1(init.h1())
    const a = await init.h2(h2)
    const b = await resp.h3(a.h3)
    expect(a.remote.dk).toBe(keyId(r.dk.pk))
    expect(a.remote.ik).toBe(keyId(r.ik.pk))
    expect(b.remote.ik).toBe(keyId(i.ik.pk))
    expect(eq(a.keys.send, b.keys.recv)).toBe(true)
    expect(eq(a.keys.recv, b.keys.send)).toBe(true)
    expect(eq(a.keys.bulkSend, b.keys.bulkRecv)).toBe(true)
    expect(eq(a.keys.send, a.keys.recv)).toBe(false)
    expect(eq(a.keys.send, a.keys.bulkSend)).toBe(false)
  })

  test('the hybrid version is the default, and the classical one runs too', async () => {
    const i = device()
    const r = device(2)
    for (const version of [2, 1] as const) {
      const init = new Initiator(i, r.peer, 'peer', version)
      const resp = new Responder(r, i.peer)
      const h1 = init.h1()
      const h2 = await resp.h1(h1)
      const a = await init.h2(h2)
      const b = await resp.h3(a.h3)
      expect([a.version, b.version]).toEqual([version, version])
      expect(eq(a.keys.send, b.keys.recv) && eq(a.keys.bulkRecv, b.keys.bulkSend)).toBe(true)
      expect(h1.length + h2.length).toBeLessThan(version === 2 ? 30_000 : 1000)
    }
    expect(new Initiator(i, r.peer).version).toBe(2)
  })

  test('a hybrid proof holds only for its own identity, device and key', async () => {
    const i = device()
    const other = device()
    const [ik, dk] = [keyId(i.ik.pk), keyId(i.dk.pk)]
    const { up, hcert } = i.hybrid
    const proof = verifyHybrid(ik, dk, up, hcert)
    expect(proof?.dkh).toEqual(hybridPublicOf(i.dk.sk))
    expect(verifyHybrid(keyId(other.ik.pk), dk, up, hcert)).toBeNull()
    expect(verifyHybrid(ik, keyId(other.dk.pk), up, hcert)).toBeNull()
    expect(verifyHybrid(ik, dk, other.hybrid.up, hcert)).toBeNull()
    const swapped = { ...hcert, dkh: b64u(hybridPublicOf(other.dk.sk)) }
    expect(verifyHybrid(ik, dk, up, swapped)).toBeNull()
    expect(verifyHybrid(ik, dk, up.subarray(1), hcert)).toBeNull()
    // A second statement for the same Ed25519 key holds on its own, at another key.
    const rival = rivalProof(i.ik, newKeyPair(), i.dk)
    const second = verifyHybrid(ik, dk, rival.up, rival.hcert)
    expect(second && pinDigest(second.pin) !== pinDigest(proof!.pin)).toBe(true)
    expect(verifyHybrid(ik, dk, rival.up, hcert)).toBeNull()

    const r = device(2)
    const init = new Initiator(i, r.peer)
    const resp = new Responder(r, i.peer)
    const a = await init.h2(await resp.h1(init.h1()))
    const b = await resp.h3(a.h3)
    expect(a.remote.hk).toBe(
      pinDigest(verifyHybrid(keyId(r.ik.pk), keyId(r.dk.pk), r.hybrid.up, r.hybrid.hcert)!.pin)
    )
    expect(b.remote.hk).toBe(pinDigest(proof!.pin))
    const init1 = new Initiator(i, r.peer, 'peer', 1)
    const a1 = await init1.h2(await new Responder(r, i.peer).h1(init1.h1()))
    expect(a1.remote.hk).toBeNull()
  })

  test('a device without a hybrid proof runs only the classical version', async () => {
    const i = { ...device(), hybrid: null }
    const r = device(2)
    expect(new Initiator(i, r.peer).version).toBe(1)
    const bare = new Responder({ ...r, hybrid: null }, i.peer)
    expect(await fails(bare.h1(new Initiator(device(), r.peer).h1()))).toBe(true)
  })

  test('a responder that takes only the classical version refuses the hybrid one', async () => {
    const i = device()
    const r = device(2)
    const old = new Responder(r, i.peer, 'peer', [1])
    expect(await fails(old.h1(new Initiator(i, r.peer, 'peer', 2).h1()))).toBe(true)
    const rekey = new Responder(r, i.peer, 'rekey', [2])
    expect(await fails(rekey.h1(new Initiator(i, r.peer, 'rekey', 1).h1()))).toBe(true)
  })

  test('the initiator identity never travels in clear', async () => {
    const i = device()
    const r = device()
    const init = new Initiator(i, r.peer)
    const resp = new Responder(r, i.peer)
    const h1 = init.h1()
    const a = await init.h2(await resp.h1(h1))
    const clear = new TextDecoder().decode(new Uint8Array([...h1, ...a.h3]))
    expect(clear.includes(keyId(i.ik.pk))).toBe(false)
    expect(clear.includes(keyId(i.dk.pk))).toBe(false)
  })

  test('a MITM swapping ephemerals fails', async () => {
    const i = device()
    const r = device()
    const m = device()
    const init = new Initiator(i, r.peer)
    // The MITM relays to R with its own ephemeral, then to I with R's reply.
    const mInit = new Initiator(m, r.peer)
    const resp = new Responder(r, i.peer)
    const h1 = init.h1()
    void h1
    const h2 = await resp.h1(mInit.h1())
    expect(await fails(init.h2(h2))).toBe(true)
    // Replacing just the ephemeral key in H2 breaks decryption too.
    const init2 = new Initiator(i, r.peer)
    const resp2 = new Responder(r, i.peer)
    const real = JSON.parse(new TextDecoder().decode(await resp2.h1(init2.h1())))
    const mitmH2 = await new Responder(m, i.peer).h1(new Initiator(i, m.peer).h1())
    const mitmE = JSON.parse(new TextDecoder().decode(mitmH2)).e
    const swapped = new TextEncoder().encode(JSON.stringify({ box: real.box, e: mitmE, n: real.n }))
    expect(await fails(init2.h2(swapped))).toBe(true)
  })

  test('a responder that is not the dialed peer fails', async () => {
    const i = device()
    const r = device()
    const other = device()
    const init = new Initiator(i, other.peer)
    const resp = new Responder(r, i.peer)
    expect(await fails(init.h2(await resp.h1(init.h1())))).toBe(true)
  })

  test('an initiator not owning its peer id fails at the responder', async () => {
    const i = device()
    const r = device()
    const init = new Initiator(i, r.peer)
    const resp = new Responder(r, device().peer)
    // The responder signs a transcript naming the claimed id, so the initiator rejects it.
    expect(await fails(init.h2(await resp.h1(init.h1())))).toBe(true)
  })

  test('a replayed H1 cannot complete', async () => {
    const i = device()
    const r = device()
    const init = new Initiator(i, r.peer)
    const h1 = init.h1()
    const resp = new Responder(r, i.peer)
    const a = await init.h2(await resp.h1(h1))
    await resp.h3(a.h3)
    // An attacker replays H1 and the old H3 to a fresh responder.
    const replay = new Responder(r, i.peer)
    await replay.h1(h1)
    expect(await fails(replay.h3(a.h3))).toBe(true)
    // And messages out of order are refused.
    expect(await fails(new Responder(r, i.peer).h3(a.h3))).toBe(true)
    expect(await fails(init.h2(new Uint8Array([123, 125])))).toBe(true)
  })

  test('a handshake field a newer version adds is left unread, not refused', async () => {
    const i = device()
    const r = device()
    for (const purpose of ['peer', 'rekey'] as const) {
      const h1 = parseCanonicalBytes(new Initiator(i, r.peer, purpose).h1()) as Record<
        string,
        unknown
      >
      const newer = canonicalBytes({ ...h1, later: { x: 1 } })
      expect(await fails(new Responder(r, i.peer, purpose).h1(newer))).toBe(false)
    }
  })

  test('purpose must match', async () => {
    const i = device()
    const r = device()
    const init = new Initiator(i, r.peer, 'rekey')
    expect(await fails(new Responder(r, i.peer).h1(init.h1()))).toBe(true)
  })
})

describe('frames', () => {
  test('framing round trip and limits', () => {
    const f = encodeFrame(FrameType.H1, new Uint8Array([1, 2, 3]))
    expect([...f]).toEqual([1, 0, 0, 0, 3, 1, 2, 3])
    const d = decodeFrame(f)
    expect(d.type).toBe(FrameType.H1)
    expect([...d.payload]).toEqual([1, 2, 3])
    // A frame type of a newer version decodes; sessions skip it.
    expect(decodeFrame(new Uint8Array([9, 0, 0, 0, 0])).type).toBe(9)
    expect(knownFrame(9)).toBe(false)
    expect(knownFrame(FrameType.Data)).toBe(true)
    // A handshake frame may be larger than a data frame.
    expect(decodeFrame(encodeFrame(FrameType.H3, new Uint8Array(40 * 1024))).payload.length).toBe(
      40 * 1024
    )
    const bad = [
      new Uint8Array([1, 0, 0]),
      new Uint8Array([1, 0, 0, 0, 4, 1, 2, 3]),
      encodeFrame(FrameType.Data, new Uint8Array(17 * 1024)),
      encodeFrame(FrameType.H2, new Uint8Array(HANDSHAKE_WIRE_MAX - 4)),
    ]
    for (const b of bad) {
      let threw = false
      try {
        decodeFrame(b)
      } catch {
        threw = true
      }
      expect(threw).toBe(true)
    }
  })

  test('counters: reuse and skips are rejected', async () => {
    const key = crypto.getRandomValues(new Uint8Array(32))
    const tx = new Cipher(key.slice())
    const rx = new Cipher(key.slice())
    const a = await tx.seal(new Uint8Array([1]))
    const b = await tx.seal(new Uint8Array([2]))
    const c = await tx.seal(new Uint8Array([3]))
    expect([...(await rx.open(a.counter, a.ct))]).toEqual([1])
    const reason = async (n: number, ct: Uint8Array) => {
      try {
        await rx.open(n, ct)
        return 'ok'
      } catch (e) {
        return (e as Error).message
      }
    }
    expect(await reason(a.counter, a.ct)).toBe('counter reused')
    expect(await reason(c.counter, c.ct)).toBe('counter skipped')
    // A ciphertext presented under another counter doesn't authenticate.
    expect(await reason(1, c.ct)).toBe('frame did not authenticate')
    void b
    const p = dataPayload(3, 2 ** 40, new Uint8Array(16))
    expect(parseData(p).epoch).toBe(3)
    expect(parseData(p).counter).toBe(2 ** 40)
  })

  test('chunking and reassembly', () => {
    const msg = crypto.getRandomValues(new Uint8Array(CHUNK_DATA * 2 + 10))
    const parts = chunk(msg)
    expect(parts).toHaveLength(3)
    const r = new Reassembler()
    expect(r.push(parts[0])).toBeNull()
    expect(r.push(parts[1])).toBeNull()
    expect(eq(r.push(parts[2]) as Uint8Array, msg)).toBe(true)
    let threw = false
    try {
      new Reassembler().push(parts[1])
    } catch {
      threw = true
    }
    expect(threw).toBe(true)
    threw = false
    try {
      chunk(new Uint8Array(MESSAGE_MAX + 1))
    } catch {
      threw = true
    }
    expect(threw).toBe(true)
    const small = new Reassembler(CHUNK_DATA)
    threw = false
    try {
      small.push(parts[0])
      small.push(parts[1])
    } catch {
      threw = true
    }
    expect(threw).toBe(true)
  })
})

const pair = (
  over: Partial<SessionOpts> = {},
  tamper?: (d: Uint8Array, from: 'a' | 'b') => Uint8Array | null
) => {
  const i = device()
  const r = device(1)
  const clock = new ManualClock()
  const wire = { cut: false, tamper }
  const { a, b } = pipePair(i.peer, r.peer, wire)
  const got: Record<'a' | 'b', string[]> = { a: [], b: [] }
  const opts = (
    me: Me,
    role: 'initiator' | 'responder',
    pipe: typeof a,
    name: 'a' | 'b'
  ): SessionOpts => ({
    role,
    pipe,
    me,
    clock,
    hello: () => ({ t: 'hello', from: name }),
    onHello: () => true,
    ...over,
  })
  const sa = new Session(opts(i, 'initiator', a, 'a'))
  const sb = new Session(opts(r, 'responder', b, 'b'))
  for (const [s, name] of [
    [sa, 'a'],
    [sb, 'b'],
  ] as const)
    s.on('text', m => void got[name].push(String(m.body)))
  sb.start()
  sa.start()
  return { i, r, sa, sb, a, b, clock, got, wire }
}

test('the real clock clears a timer it set, and nothing for one never set', () => {
  let ran = 0
  realClock.clear(null)
  realClock.clear(realClock.set(() => void (ran += 1), 0))
  expect(ran).toBe(0)
})

describe('session worker', () => {
  const linked = (admit = true, workerCaps?: string[], localCaps?: string[]) => {
    const a = device()
    const b = device(1)
    const pipes = pipePair(a.peer, b.peer)
    const got: string[] = []
    let released = 0
    const opts: SessionOpts = {
      role: 'initiator',
      pipe: pipes.a,
      me: a,
      admit: () => admit,
      hello: () => ({ t: 'hello', caps: workerCaps }),
      onHello: () => true,
    }
    const { port1, port2 } = new MessageChannel()
    serveSession(port2)
    const first = new PortSession(opts, port1, () => {
      released++
    })
    const second = new Session({
      ...opts,
      role: 'responder',
      pipe: pipes.b,
      me: b,
      admit: () => true,
      hello: () => ({ t: 'hello', caps: localCaps }),
    })
    first.on('text', m => {
      got.push(String(m.body))
    })
    second.on('text', m => {
      got.push(String(m.body))
    })
    second.start()
    first.start()
    return { first, second, got, released: () => released }
  }

  test('transfers one batch before the following control, preserving other bytes in a shared buffer', async () => {
    const { port1, port2 } = new MessageChannel()
    try {
      const writer = linkWriter<Request>(port1)
      const a = Uint8Array.of(1, 2)
      const b = Uint8Array.of(3, 4, 5)
      const got: Request[] = []
      port2.onmessage = ({ data }) => got.push(data)
      writer.frame(a)
      writer.frame(b.subarray(1))
      writer.post({ op: 'remote' })
      await waitFor(() => got.length === 2, 'the frame batch and the close', 3000)
      expect(a.byteLength).toBe(0)
      expect(b.byteLength).toBe(3)
      expect(got).toEqual([
        { op: 'frames', batch: [Uint8Array.of(1, 2), Uint8Array.of(4, 5)] },
        { op: 'remote' },
      ])
    } finally {
      port1.close()
      port2.close()
    }
  })

  test('the worker and local session switch formats only on matching hellos', async () => {
    for (const compatible of [false, true]) {
      const { first, second } = linked(true, ['pb1'], compatible ? ['bulk1', 'pb1'] : ['bulk1'])
      try {
        await waitFor(() => first.state === 'ready' && second.state === 'ready', 'ready', 5000)
        expect(first.protobuf).toBe(compatible)
        expect(second.protobuf).toBe(compatible)
        const received: unknown[] = []
        first.on('letter_push', m => void received.push(m))
        second.on('letter_ack', m => void received.push(m))
        const id = b64u(new Uint8Array(32))
        const push = {
          t: 'letter_push',
          bundle: {
            id,
            to: 'abcdefghijklmnopqrstuv',
            via: 'bcc',
            start: 0,
            more: false,
            objects: [b64u(new Uint8Array(50_000).fill(0xfe))],
          },
        }
        await second.send(push)
        await waitFor(() => received.length === 1, 'multi-frame letter', 3000)
        await first.rekey()
        await waitFor(() => first.epoch === 1 && second.epoch === 1, 'rekey', 5000)
        const ack = { t: 'letter_ack', ids: [id], unsupported: false }
        await first.send(ack)
        await waitFor(() => received.length === 2, 'acknowledgement', 3000)
        expect(received).toEqual([push, ack])
        expect(first.strikes + second.strikes).toBe(0)
      } finally {
        first.close()
        second.close()
      }
    }
  }, 30000)

  test('the worker and local engines exchange messages, rekey and flush before closing', async () => {
    const { first, second, got, released } = linked()
    try {
      await waitFor(
        () => first.state === 'ready' && second.state === 'ready',
        'both engines ready',
        5000
      )
      expect(first.answered).toBe(true)
      expect(first.version).toBe(2)
      expect(await first.alive()).toBe(true)
      const body = 'x'.repeat(40000)
      await first.send({ t: 'text', body })
      await waitFor(() => got.length === 1, 'outbound chunks', 3000)
      expect(got[0]).toBe(body)
      await second.send({ t: 'text', body: 'response' })
      await waitFor(() => got.length === 2, 'inbound handler', 3000)
      expect(got[1]).toBe('response')
      await first.rekey()
      await waitFor(() => first.epoch === 1 && second.epoch === 1, 'both engines rekeyed', 5000)
      const keys = await first.waitBulkKeys(1)
      const other = await second.waitBulkKeys(1)
      expect(keys?.recv).toEqual(other?.send)
      expect(keys?.send).toEqual(other?.recv)
      const sending = first.send({ t: 'text', body: 'last' })
      first.close()
      await sending
      await waitFor(() => released() === 1 && second.state === 'closed', 'worker released', 3000)
      expect(got.slice(1)).toEqual(['response', 'last'])
      expect(second.reason).toBe('remote')
    } finally {
      first.close()
      second.close()
    }
  }, 30000)

  test('platform objects with toJSON keep their wire contents across the worker boundary', async () => {
    const { first, second } = linked()
    const descriptions: unknown[] = []
    second.on('rtc', msg => {
      descriptions.push(msg.description)
    })
    try {
      await waitFor(
        () => first.state === 'ready' && second.state === 'ready',
        'both engines ready',
        5000
      )
      const description = { toJSON: () => ({ type: 'offer', sdp: 'local' }) }
      await first.send({ t: 'rtc', description })
      await waitFor(() => descriptions.length === 1, 'description received', 3000)
      expect(descriptions).toEqual([{ type: 'offer', sdp: 'local' }])
    } finally {
      first.close()
      second.close()
    }
  }, 10000)

  test('a refusal stops the worker before hello and releases its port', async () => {
    const { first, second, released } = linked(false)
    try {
      await waitFor(() => released() === 1, 'admission refused', 5000)
      expect(first.reason).toBe('refused')
      expect(first.remote).toBeNull()
    } finally {
      first.close()
      second.close()
    }
  }, 10000)

  test('a handler can hold the queue or strike the peer, and worker loss releases requests', async () => {
    const { first, second, got, released } = linked()
    try {
      await waitFor(
        () => first.state === 'ready' && second.state === 'ready',
        'both engines ready',
        5000
      )
      first.on('bad', () => {
        throw malformed('bad')
      })
      const release = first.hold()
      await second.send({ t: 'text', body: 'held' })
      await waitFor(() => first.queued > 0, 'received while held', 3000)
      expect(got).toEqual([])
      release()
      await second.send({ t: 'bad' })
      await waitFor(() => first.strikes === 1, 'strike reported', 3000)
      expect(got).toEqual(['held'])
      expect(first.struck).toEqual(malformed('bad'))
      const waiting = first.waitBulkKeys(2)
      first.lost()
      expect(await waiting).toBeNull()
      expect(first.reason).toBe('closed')
      expect(released()).toBe(1)
    } finally {
      first.close()
      second.close()
    }
  }, 20000)
})

describe('session', () => {
  test('handshake, hello and messages both ways', async () => {
    const { sa, sb, got, i, r } = pair()
    await settle()
    expect(sa.state).toBe('ready')
    expect(sb.state).toBe('ready')
    expect(sa.remote?.ik).toBe(keyId(r.ik.pk))
    expect(sb.remote?.ik).toBe(keyId(i.ik.pk))
    await sa.send({ t: 'text', body: 'hi' })
    await sb.send({ t: 'text', body: 'x'.repeat(40_000) })
    await settle()
    expect(got.b).toEqual(['hi'])
    expect(got.a[0]).toHaveLength(40_000)
  })

  test('what was sent right before a close of ours goes out, ahead of the goodbye', async () => {
    const { sa, sb, got } = pair()
    await settle()
    void sa.send({ t: 'text', body: 'last words' })
    void sa.send({ t: 'text', body: 'x'.repeat(40_000) })
    sa.close()
    void sa.send({ t: 'text', body: 'after' })
    await settle()
    expect(got.b.map(b => b.slice(0, 10))).toEqual(['last words', 'xxxxxxxxxx'])
    expect(sb.state).toBe('closed')
    expect(sb.reason).toBe('remote')
  })

  test('what is left after the other side closes is read only within the rate limit', async () => {
    const { sa, sb, got } = pair({ limits: { framesPerSec: 5, frameBurst: 5 } })
    await settle()
    for (let n = 0; n < 20; n += 1) void sa.send({ t: 'text', body: `m${n}` })
    sa.close()
    await settle(60)
    expect(sb.state).toBe('closed')
    expect(got.b.length).toBeGreaterThan(0)
    expect(got.b.length).toBeLessThanOrEqual(5)
  })

  test('admit can refuse a remote', async () => {
    const { sa, sb } = pair({ admit: () => false })
    await settle()
    expect(sa.state).toBe('closed')
    expect(sb.state).toBe('closed')
  })

  test('replayed data frames are rejected', async () => {
    let captured: Uint8Array | null = null
    const { sa, sb, got, b } = pair({}, (d, from) => {
      if (from === 'a' && d[0] === FrameType.Data && captured === null) captured = d
      return d
    })
    await settle()
    void sb
    await sa.send({ t: 'text', body: 'one' })
    await settle()
    // Inject the first data frame (the hello) again.
    ;(b as unknown as { deliver: (d: Uint8Array) => void }).deliver(
      captured as unknown as Uint8Array
    )
    await settle()
    expect(got.b).toEqual(['one'])
    expect(sb.state).toBe('closed')
    expect(sb.reason).toBe('strikes')
  })

  test('message types from a newer version are ignored without a strike', async () => {
    const { sa, sb } = pair({ limits: { strikes: 3 } })
    await settle()
    for (let n = 0; n < 5; n += 1) await sa.send({ t: 'nonsense', extra: n })
    await settle()
    expect(sb.state).toBe('ready')
    expect(sb.strikes).toBe(0)
  })

  test('a handler failing on its own side costs the peer nothing; a strike it throws counts', async () => {
    const { sa, sb } = pair({ limits: { strikes: 3 } })
    await settle()
    sb.on('local', () => {
      throw new DOMException('The quota has been exceeded.', 'QuotaExceededError')
    })
    sb.on('newer', m => void (m.c as { owners: { ik: string }[] }).owners.map(o => o.ik))
    sb.on('bad', () => {
      throw malformed('bad')
    })
    for (let n = 0; n < 5; n += 1) {
      await sa.send({ t: 'local' })
      await sa.send({ t: 'newer', c: {} })
    }
    await settle()
    expect(sb.state).toBe('ready')
    expect(sb.strikes).toBe(0)
    await sa.send({ t: 'bad' })
    await settle()
    expect(sb.strikes).toBe(1)
    expect(sb.struck).toEqual(malformed('bad'))
  })

  test('a message type from a newer version costs nothing even before hello', async () => {
    const early = pair({ hello: () => ({ t: 'nonsense' }) })
    await settle()
    expect(early.sb.strikes).toBe(0)
    const known = pair({ hello: () => ({ t: 'text', body: 'early' }) })
    await settle()
    expect(known.sb.strikes).toBe(1)
  })

  test('frame types from a newer version are skipped without a strike; known ones out of place strike', async () => {
    const { sa, sb, got, b } = pair({ limits: { strikes: 3 } })
    await settle()
    for (let n = 0; n < 5; n += 1)
      (b as unknown as { deliver: (d: Uint8Array) => void }).deliver(
        new Uint8Array([40 + n, 0, 0, 0, 2, 7, 7])
      )
    await sa.send({ t: 'text', body: 'still here' })
    await settle()
    expect(sb.state).toBe('ready')
    expect(sb.strikes).toBe(0)
    expect(got.b).toEqual(['still here'])
    ;(b as unknown as { deliver: (d: Uint8Array) => void }).deliver(
      encodeFrame(FrameType.H1, new Uint8Array(4))
    )
    await settle()
    expect(sb.strikes).toBe(1)
  })

  test('messages before hello are refused', async () => {
    const { sa, sb } = pair({ onHello: () => new Promise<boolean>(() => {}) })
    await settle()
    expect(sa.state).toBe('open')
    void sb
  })

  test('ping keeps it alive; silence kills it', async () => {
    const { sa, sb, clock, wire } = pair()
    await settle()
    await clock.advance(100_000)
    expect(sa.state).toBe('ready')
    expect(sb.state).toBe('ready')
    wire.cut = true
    // Gone once not heard from for deadMs, not at the next ping after it.
    const heard = (sa as unknown as { lastHeard: number }).lastHeard
    await clock.advance(heard + LOCAL.session.deadMs - 1000 - clock.now())
    expect(sa.state).toBe('ready')
    await clock.advance(1002)
    expect(sa.state).toBe('closed')
    expect(sa.reason).toBe('timeout')
  })

  test('closing a long-lived session cancels only outstanding timers', async () => {
    const clock = new ManualClock()
    const pending = new Set<number>()
    let expired = 0
    const { sa, sb } = pair({
      clock: {
        now: clock.now,
        set(fn, ms) {
          const timer = clock.set(() => {
            pending.delete(timer)
            fn()
          }, ms)
          pending.add(timer)
          return timer
        },
        clear(timer) {
          if (!pending.delete(timer as number)) expired++
          clock.clear(timer)
        },
      },
    })
    await settle()
    await clock.advance(LOCAL.session.deadMs * 4)
    expect(sa.state).toBe('ready')
    expect(sb.state).toBe('ready')
    sa.close()
    await settle()
    expect(sb.state).toBe('closed')
    expect(pending.size).toBe(0)
    expect(expired).toBe(0)
  })

  test('handshake timeout', async () => {
    const { sa, sb, clock } = pair({}, () => null)
    await clock.advance(11_000)
    expect(sa.state).toBe('closed')
    expect(sb.state).toBe('closed')
    expect([sa.reason, sb.reason]).toContain('handshake')
  })

  test('rekey switches to new keys without losing messages', async () => {
    const { sa, sb, got } = pair()
    await settle()
    expect(sa.epoch).toBe(0)
    const sending = sb.send({ t: 'text', body: 'before' })
    await sa.rekey()
    await sending
    for (let n = 0; n < 5; n += 1) {
      void sa.send({ t: 'text', body: `a${n}` })
      void sb.send({ t: 'text', body: `b${n}` })
    }
    await waitFor(
      () => sa.epoch === 1 && sb.epoch === 1 && got.a.length === 6 && got.b.length === 5,
      'both sides on the new keys with every message in'
    )
    expect(sa.epoch).toBe(1)
    expect(sb.epoch).toBe(1)
    expect(got.b).toEqual(['a0', 'a1', 'a2', 'a3', 'a4'])
    expect(got.a).toEqual(['before', 'b0', 'b1', 'b2', 'b3', 'b4'])
    expect(sa.state).toBe('ready')
    expect(sb.state).toBe('ready')
  })

  test('a full 1 MiB message and a burst of two arrive without strikes', async () => {
    const { sa, sb, got, clock } = pair()
    await waitFor(() => sa.state === 'ready' && sb.state === 'ready', 'both sessions ready')
    const body = 'x'.repeat(MESSAGE_MAX - 64)
    await sa.send({ t: 'text', body })
    await waitFor(() => got.b.length === 1, 'the first full message received')
    expect(got.b).toHaveLength(1)
    expect(got.b[0]).toHaveLength(body.length)
    // The bucket refills; then two at once still fit the burst, with no time passing.
    await clock.advance(5000)
    await Promise.all([sa.send({ t: 'text', body }), sa.send({ t: 'text', body })])
    await waitFor(() => got.b.length === 3, 'both burst messages received')
    expect(got.b).toHaveLength(3)
    expect(sb.state).toBe('ready')
    expect(sb.strikes).toBe(0)
  })

  test('three max-size messages at once wait for tokens without hitting the byte cap', async () => {
    const { sa, sb, got, clock } = pair()
    await settle()
    const body = 'x'.repeat(MESSAGE_MAX - 64)
    await Promise.all([1, 2, 3].map(() => sa.send({ t: 'text', body })))
    await settle()
    expect(sb.state).toBe('ready')
    await clock.advance(5000)
    expect(got.b).toHaveLength(3)
    expect(sb.state).toBe('ready')
    expect(sb.strikes).toBe(0)
  })

  test('a flood past the burst is slowed down, not dropped or banned', async () => {
    const { sa, sb, got, clock } = pair({ limits: { framesPerSec: 50, frameBurst: 20 } })
    await settle()
    for (let n = 0; n < 60; n += 1) void sa.send({ t: 'text', body: `m${n}` })
    await settle()
    // The burst (less the hellos) goes through at once, the rest waits for tokens.
    expect(got.b.length < 60).toBe(true)
    expect(sb.state).toBe('ready')
    await clock.advance(2000)
    expect(got.b).toEqual(Array.from({ length: 60 }, (_, n) => `m${n}`))
    expect(sb.state).toBe('ready')
    expect(sb.strikes).toBe(0)
  })

  test('pings never stretch the handshake deadline: no hello means closed as handshake', async () => {
    // Both sides answer pings but never send a hello.
    const { sa, sb, clock } = pair({ hello: () => ({ t: 'ping' }) })
    await settle()
    expect(sa.state).toBe('open')
    expect(sb.state).toBe('open')
    await clock.advance(LOCAL.session.handshakeMs - 1000)
    expect(sb.state).toBe('open')
    await clock.advance(10 * 60_000)
    expect(sb.state).toBe('closed')
    expect(sb.reason).toBe('handshake')
    expect(sa.state).toBe('closed')
  })

  test('a ready session outlives the handshake deadline', async () => {
    const { sa, sb, clock } = pair()
    await settle()
    await clock.advance(LOCAL.session.handshakeMs * 3)
    expect(sa.state).toBe('ready')
    expect(sb.state).toBe('ready')
  })

  // Spends the burst so the next frame waits for tokens and everything after it queues.
  const stall = async (over: Partial<SessionOpts> = {}) => {
    const p = pair({ limits: { frameBurst: 4, framesPerSec: 1 }, ...over })
    await settle()
    for (let n = 0; n < 8; n += 1) void p.sa.send({ t: 'ping' })
    await settle()
    return p
  }
  const junk = (len: number) => encodeFrame(FrameType.Data, new Uint8Array(len - 5))
  const inject = (end: unknown, d: Uint8Array) =>
    (end as { deliver: (d: Uint8Array) => void }).deliver(d)

  test('an oversized frame closes the session before it is queued', async () => {
    const { sb, b } = await stall()
    expect(sb.state).toBe('ready')
    inject(b, junk(WIRE_MAX + 1))
    await settle()
    expect(sb.state).toBe('closed')
    expect(sb.reason).toBe('strikes')
  })

  test('frames queued behind the throttle stay within the byte cap', async () => {
    const { sb, b } = await stall()
    let peak = 0
    let sent = 0
    for (; sent < 1000 && sb.state !== 'closed'; sent += 1) {
      inject(b, junk(WIRE_MAX))
      await settle(1)
      peak = Math.max(peak, sb.queued)
    }
    expect(sb.state).toBe('closed')
    expect(sb.reason).toBe('strikes')
    expect(peak <= LOCAL.session.frameBacklogBytes).toBe(true)
    expect(sent * WIRE_MAX < LOCAL.session.frameBacklogBytes + 2 * WIRE_MAX).toBe(true)
  })

  test('a stranger flooding before its hello is closed as a failed handshake', async () => {
    const { sb, b } = await stall({ hello: () => ({ t: 'ping' }) })
    expect(sb.state).toBe('open')
    for (let n = 0; n < 1000 && sb.state !== 'closed'; n += 1) {
      inject(b, junk(WIRE_MAX))
      await settle(1)
    }
    expect(sb.state).toBe('closed')
    expect(sb.reason).toBe('handshake')
  })

  test('a rekey that never finishes ends the session without a ban', async () => {
    let drop = false
    const { sa, sb, clock } = pair({}, (d, from) => (drop && from === 'b' ? null : d))
    await settle()
    drop = true
    await sa.rekey()
    await clock.advance(11_000)
    expect(sa.state).toBe('closed')
    expect(sa.reason).toBe('timeout')
    void sb
  })

  test('rekey runs on its own after the interval', async () => {
    const { sa, sb, clock } = pair({ limits: { rekeyMs: 30_000 } })
    await settle()
    await clock.advance(45_000)
    expect(sa.epoch).toBe(1)
    expect(sb.epoch).toBe(1)
  })
})
