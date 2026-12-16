// Sessions of p2p/session.ts as scripts: two sessions joined by a pipe, a clock the script
// moves and fixed randomness. Every step lists the frames each side put on the wire, in order,
// and what each side made of what it got.
import { settle, ManualClock } from '../../app/lib/__tests__/p2p_net'
import { b64u } from '../../app/lib/p2p/canonical'
import {
  chunk,
  dataPayload,
  encodeFrame,
  encodeMessage,
  FrameType,
  WIRE_MAX,
  type Message,
} from '../../app/lib/p2p/frames'
import type { Version } from '../../app/lib/p2p/handshake'
import { LOCAL } from '../../app/lib/p2p/limits'
import { Session, type Limits, type Pipe } from '../../app/lib/p2p/session'
import { malformed, unentitled, volume, badSignature } from '../../app/lib/p2p/strike'
import { FixedRandom } from './fixed'
import { meOf } from './handshake'

type Side = 'a' | 'b'

interface Sealer {
  tx: {
    epoch: number
    cipher: { seal(pt: Uint8Array): Promise<{ counter: number; ct: Uint8Array }> }
  }
}

class Pair {
  clock = new ManualClock()
  rng: FixedRandom
  a: Session
  b: Session
  private wire: Record<Side, Uint8Array[]> = { a: [], b: [] }
  private events: Record<Side, unknown[]> = { a: [], b: [] }
  private ends: Record<
    Side,
    { data: ((d: Uint8Array) => void)[]; close: (() => void)[]; closed: boolean }
  > = {
    a: { data: [], close: [], closed: false },
    b: { data: [], close: [], closed: false },
  }
  steps: unknown[] = []

  constructor(
    readonly name: string,
    limits: Partial<Limits> = {},
    version: Version = 2,
    hybrid = true
  ) {
    this.clock.t = 1_762_400_000_000
    this.rng = new FixedRandom(`session ${name}`)
    const me = { a: meOf('vera', 1, hybrid), b: meOf('bob', 1, hybrid) }
    const make = (side: Side): Session => {
      const other: Side = side === 'a' ? 'b' : 'a'
      const s = new Session({
        role: side === 'a' ? 'initiator' : 'responder',
        pipe: this.pipe(side, me[other].peer),
        me: me[side],
        clock: this.clock,
        limits,
        version,
        hello: remote => ({ t: 'hello', from: side, to: remote.dk }),
        onHello: msg => {
          this.events[side].push({ hello: msg })
          return msg.refuse !== true
        },
      })
      s.on('note', msg => void this.events[side].push({ got: msg }))
      s.on('fail', () => {
        throw new Error('a local failure')
      })
      s.on('strike', msg => {
        const why = String(msg.why)
        throw why === 'signature'
          ? badSignature('note')
          : why === 'volume'
            ? volume('note')
            : why === 'unentitled'
              ? unentitled('note')
              : malformed('note')
      })
      s.onOpen(() => void this.events[side].push('open'))
      s.onReady(() => void this.events[side].push('ready'))
      s.onClose((_s, why) => void this.events[side].push({ closed: why }))
      return s
    }
    this.a = make('a')
    this.b = make('b')
  }

  private pipe(side: Side, remote: string): Pipe {
    const other: Side = side === 'a' ? 'b' : 'a'
    const mine = this.ends[side]
    return {
      remote,
      send: data => {
        if (mine.closed) throw new Error('closed')
        this.wire[side].push(data)
        this.deliver(other, data)
      },
      onData: fn => void mine.data.push(fn),
      onClose: fn => void mine.close.push(fn),
      close: () => {
        this.shut(side)
        this.shut(other)
      },
    }
  }

  private deliver(to: Side, data: Uint8Array) {
    queueMicrotask(() => {
      if (!this.ends[to].closed) for (const fn of this.ends[to].data) fn(data)
    })
  }

  private shut(side: Side) {
    const end = this.ends[side]
    if (end.closed) return
    end.closed = true
    for (const fn of end.close) fn()
  }

  // Nothing sent from here on arrives.
  cut() {
    this.ends.a.data.length = 0
    this.ends.b.data.length = 0
  }

  // A frame put on the wire as `side` would, by something that is not its session.
  inject(side: Side, data: Uint8Array) {
    this.wire[side].push(data)
    this.deliver(side === 'a' ? 'b' : 'a', data)
  }

  // A chunk plaintext sealed under the session's own keys and sent.
  async sealed(side: Side, pt: Uint8Array) {
    this.inject(side, await this.seal(side, pt))
  }

  async seal(side: Side, pt: Uint8Array) {
    const { tx } = this[side] as unknown as Sealer
    const { counter, ct } = await tx.cipher.seal(pt)
    return encodeFrame(FrameType.Data, dataPayload(tx.epoch, counter, ct))
  }

  private view(s: Session) {
    return {
      state: s.state,
      reason: s.reason,
      version: s.version,
      epoch: s.epoch,
      strikes: s.strikes,
      struck: s.struck ? { kind: s.struck.kind, what: s.struck.what } : null,
      remote: s.remote ? { ik: s.remote.ik, dk: s.remote.dk, hk: s.remote.hk } : null,
    }
  }

  // One step: what the script does, then everything that follows from it.
  async step(does: unknown, run: () => unknown) {
    await this.rng.use(async () => {
      await run()
      await settle()
    })
    const frames = (side: Side) =>
      this.wire[side]
        .splice(0)
        .map(f => (f.length <= 600 ? b64u(f) : { len: f.length, head: b64u(f.subarray(0, 14)) }))
    this.steps.push({
      do: does,
      now: this.clock.t,
      draws: this.rng.taken(),
      a_sent: frames('a'),
      b_sent: frames('b'),
      a_events: this.events.a.splice(0),
      b_events: this.events.b.splice(0),
      a: this.view(this.a),
      b: this.view(this.b),
    })
  }

  async open() {
    await this.step('b starts', () => this.b.start())
    await this.step('a starts', () => this.a.start())
  }

  send(side: Side, msg: Message) {
    return this.step({ send: side, msg }, () => void this[side].send(msg))
  }

  advance(ms: number) {
    return this.step({ advance: ms }, () => this.clock.advance(ms))
  }

  out() {
    return { name: this.name, random: this.rng.label, steps: this.steps }
  }
}

const plain = (msg: Message) => chunk(encodeMessage(msg))[0]

export const sessionVectors = async () => {
  const limits = LOCAL.session
  const scripts: unknown[] = []
  const script = async (
    name: string,
    run: (p: Pair) => Promise<void>,
    lim: Partial<Limits> = {},
    version: Version = 2,
    hybrid = true
  ) => {
    const p = new Pair(name, lim, version, hybrid)
    await run(p)
    // Nothing is left running.
    if (p.a.state !== 'closed') p.a.close()
    if (p.b.state !== 'closed') p.b.close()
    await settle()
    scripts.push({ ...p.out(), limits: lim, version, hybrid })
  }

  await script('messages both ways, pings and a goodbye', async p => {
    await p.open()
    await p.send('a', { t: 'note', n: 1, text: 'hello' })
    await p.send('b', { t: 'note', n: 2, text: 'hi' })
    await p.send('a', { t: 'note', n: 3, pad: 'x'.repeat(40_000) })
    await p.send('a', { t: 'later', x: 1 })
    await p.advance(limits.pingMs)
    await p.advance(limits.pingMs)
    await p.step('a closes', () => p.a.close())
  })

  await script(
    'version 1',
    async p => {
      await p.open()
      await p.send('a', { t: 'note', n: 1 })
      await p.step('b closes', () => p.b.close())
    },
    {},
    1
  )

  await script(
    'version 1 between devices without hybrid keys',
    async p => {
      await p.open()
      await p.send('b', { t: 'note', n: 1 })
    },
    {},
    2,
    false
  )

  await script(
    'a rekey after the key age',
    async p => {
      await p.open()
      await p.send('a', { t: 'note', n: 1 })
      await p.advance(20_000)
      await p.send('a', { t: 'note', n: 2 })
      await p.send('b', { t: 'note', n: 3 })
      await p.advance(20_000)
      await p.send('b', { t: 'note', n: 4 })
    },
    { rekeyMs: 30_000 }
  )

  await script(
    'a rekey asked for by hand, version 1',
    async p => {
      await p.open()
      await p.step('a rekeys', () => p.a.rekey())
      await p.send('a', { t: 'note', n: 1 })
      await p.send('b', { t: 'note', n: 2 })
      await p.step('a rekeys', () => p.a.rekey())
      await p.send('a', { t: 'note', n: 3 })
    },
    {},
    1
  )

  await script('a peer that goes silent', async p => {
    await p.open()
    await p.step('the wire is cut', () => p.cut())
    await p.advance(limits.pingMs)
    await p.advance(limits.pingMs)
    await p.advance(limits.pingMs)
    await p.advance(1000)
  })

  await script('a handshake that is never answered', async p => {
    await p.step('the wire is cut', () => p.cut())
    await p.step('a starts', () => p.a.start())
    await p.advance(limits.handshakeMs)
  })

  await script('a hello that is refused', async p => {
    ;(p.a as unknown as { opts: { hello: () => Message } }).opts.hello = () => ({
      t: 'hello',
      refuse: true,
    })
    await p.open()
  })

  // What a session makes of frames its peer's session would never send. `a` is the sender.
  const odd = async (
    name: string,
    send: (p: Pair) => Promise<void> | void,
    lim: Partial<Limits> = {}
  ) =>
    script(
      name,
      async p => {
        await p.open()
        await p.step(name, () => send(p))
        await p.send('a', { t: 'note', after: true })
      },
      lim
    )

  await odd('a message type this version does not know', p =>
    p.sealed('a', plain({ t: 'later', x: [1, 2] }))
  )
  await odd('a frame type this version does not know', p =>
    p.inject('a', Uint8Array.from([99, 0, 0, 0, 2, 1, 2]))
  )
  await odd('a handshake frame after the handshake', p =>
    p.inject('a', encodeFrame(FrameType.H1, new Uint8Array(3)))
  )
  await odd('a bulk frame on a session', p =>
    p.inject('a', encodeFrame(FrameType.B1, new Uint8Array(3)))
  )
  await odd('a frame whose length is wrong', p =>
    p.inject('a', Uint8Array.from([16, 0, 0, 0, 9, 1]))
  )
  await odd('a message that is not JSON', p =>
    p.sealed('a', Uint8Array.from([0, 0, 0, 0, 1, 0x7b]))
  )
  await odd('a message without a type', p =>
    p.sealed('a', plain({ type: 'note' } as unknown as Message))
  )
  await odd('a chunk out of order', p =>
    p.sealed('a', Uint8Array.from([0, 0, 0, 5, 1, 0x7b, 0x7d]))
  )
  await odd('a second hello', p => p.sealed('a', plain({ t: 'hello' })))
  await odd('a rekey answer nobody asked for', p => p.sealed('a', plain({ t: 'rk2', h: 'AAAA' })))
  await odd('a rekey message that is not base64url', p =>
    p.sealed('a', plain({ t: 'rk1', h: '***' }))
  )
  await odd('a rekey message that is no handshake', p =>
    p.sealed('a', plain({ t: 'rk1', h: 'AAAA' }))
  )
  await odd('a handler that strikes: malformed', p =>
    p.sealed('a', plain({ t: 'strike', why: 'malformed' }))
  )
  await odd('a handler that strikes: signature', p =>
    p.sealed('a', plain({ t: 'strike', why: 'signature' }))
  )
  await odd('a handler that strikes: volume', p =>
    p.sealed('a', plain({ t: 'strike', why: 'volume' }))
  )
  await odd('a handler that strikes: unentitled', p =>
    p.sealed('a', plain({ t: 'strike', why: 'unentitled' }))
  )
  await odd('a handler that fails on its own side', p => p.sealed('a', plain({ t: 'fail' })))
  await odd('a pong nobody asked for', p => p.sealed('a', plain({ t: 'pong' })))
  await odd('a goodbye', p => p.sealed('a', plain({ t: 'bye' })))
  await odd('a frame sent twice', async p => {
    const { tx } = p.a as unknown as Sealer
    const { counter, ct } = await tx.cipher.seal(plain({ t: 'note', twice: true }))
    const frame = encodeFrame(FrameType.Data, dataPayload(tx.epoch, counter, ct))
    p.inject('a', frame)
    p.inject('a', frame)
  })
  await odd('a frame that does not authenticate', async p => {
    const { tx } = p.a as unknown as Sealer
    const { counter, ct } = await tx.cipher.seal(plain({ t: 'note' }))
    ct[ct.length - 1] ^= 1
    p.inject('a', encodeFrame(FrameType.Data, dataPayload(tx.epoch, counter, ct)))
  })
  await odd('a key epoch nobody agreed on', async p => {
    const { tx } = p.a as unknown as Sealer
    const { counter, ct } = await tx.cipher.seal(plain({ t: 'note' }))
    p.inject('a', encodeFrame(FrameType.Data, dataPayload(7, counter, ct)))
  })
  await odd('a frame past the largest', p => p.inject('a', new Uint8Array(WIRE_MAX + 1)))
  await odd(
    'strikes up to the limit',
    async p => {
      for (let i = 0; i < 5; i += 1) await p.sealed('a', plain({ t: 'strike', why: 'malformed' }))
    },
    { strikes: 5 }
  )
  await script(
    'more frames than the burst wait for their turn',
    async p => {
      await p.open()
      await p.step('12 messages at once', async () => {
        for (let i = 0; i < 12; i += 1) await p.sealed('a', plain({ t: 'note', i }))
      })
      await p.advance(100)
      await p.advance(100)
      await p.advance(1000)
    },
    { frameBurst: 8, framesPerSec: 10 }
  )
  await script(
    'more waiting frames than the backlog holds',
    async p => {
      await p.open()
      await p.step('100 frames at once', async () => {
        const frames = []
        for (let i = 0; i < 100; i += 1) frames.push(await p.seal('a', plain({ t: 'note', i })))
        for (const f of frames) p.inject('a', f)
      })
    },
    { frameBurst: 4, framesPerSec: 10, frameBacklogBytes: 64 * 1024 }
  )

  await script('garbage instead of a handshake', async p => {
    await p.step('b starts', () => p.b.start())
    await p.step('garbage', () => p.inject('a', Uint8Array.from([1, 0, 0, 0, 2, 0x7b, 0x7d])))
  })
  await script('a frame type this version does not know instead of a handshake', async p => {
    await p.step('b starts', () => p.b.start())
    await p.step('a newer frame', () => p.inject('a', Uint8Array.from([99, 0, 0, 0, 0])))
  })
  await script('a data frame instead of a handshake', async p => {
    await p.step('b starts', () => p.b.start())
    await p.step('a data frame', () =>
      p.inject('a', encodeFrame(FrameType.Data, new Uint8Array(30)))
    )
  })
  await script('a message before the hello', async p => {
    ;(p.a as unknown as { opts: { hello: () => Message } }).opts.hello = () => ({
      t: 'note',
      early: true,
    })
    await p.open()
    await p.send('a', { t: 'later', before: 'hello' })
  })

  return { v: 1, limits, scripts }
}
