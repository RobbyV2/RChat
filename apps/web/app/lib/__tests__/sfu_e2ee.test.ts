import { describe, expect, test } from 'bun:test'
import {
  e2eeSupported,
  endFrameWorker,
  frameHeader,
  openFrame,
  parseFrame,
  protectReceiver,
  protectSender,
  readVarint,
  sealFrame,
  varint,
  type FrameJob,
} from '../sfu/e2ee'
import { clearBytes, runFrameJob } from '../sfu/e2ee.worker'
import {
  instanceTag,
  newInstance,
  type FrameKey,
  type FrameKeys,
  type FrameSource,
  type SenderKeys,
} from '../sfu/keys'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'

const hex = (b: ArrayBuffer | Uint8Array) =>
  Buffer.from(b instanceof Uint8Array ? b : new Uint8Array(b)).toString('hex')
const unhex = (s: string) => new Uint8Array(Buffer.from(s, 'hex'))
const fill = (b: number) => new Uint8Array(12).fill(b)
const payload = () => Uint8Array.from({ length: 16 }, (_, i) => i).buffer

const aes = (raw: Uint8Array<ArrayBuffer>) =>
  crypto.subtle.importKey('raw', raw, 'AES-GCM', false, ['encrypt', 'decrypt'])

// A provider like a call's: one secret per epoch, a key per (epoch, source, instance).
const SOURCES: Record<FrameSource, number> = { audio: 1, camera: 2, screen: 3, screen_audio: 4 }
const testKeys = async () => {
  const keys = new Map<string, CryptoKey>()
  let epoch = 0
  const subs = new Set<() => void>()
  const derive = async (e: number, source: number, instance: Uint8Array) => {
    const base = await crypto.subtle.importKey(
      'raw',
      new Uint8Array(32).fill(e + 1),
      'HKDF',
      false,
      ['deriveBits']
    )
    const bits = await crypto.subtle.deriveBits(
      {
        name: 'HKDF',
        hash: 'SHA-256',
        salt: new Uint8Array(),
        info: Uint8Array.of(source, ...instance),
      },
      base,
      128
    )
    const id = source * 256 + e
    keys.set(instanceTag(id, instance), await aes(new Uint8Array(bits)))
    return id
  }
  const senders: { source: number; instance: Uint8Array; k: FrameKey; subs: Set<() => void> }[] = []
  const provider: FrameKeys & { rotate(): Promise<void>; drop(e: number): void } = {
    forSender: source => {
      throw new Error(`use add(${source})`)
    },
    get: (id, instance) => keys.get(instanceTag(id, instance)) ?? null,
    onRotate: cb => (subs.add(cb), () => subs.delete(cb)),
    rotate: async () => {
      epoch += 1
      for (const s of senders) {
        const id = await derive(epoch, s.source, s.instance)
        s.k = { id, instance: s.instance, key: keys.get(instanceTag(id, s.instance))! }
        for (const cb of s.subs) cb()
      }
      for (const cb of subs) cb()
    },
    drop: e => {
      for (const tag of [...keys.keys()])
        if (Number(tag.split(':')[0]) % 256 === e) keys.delete(tag)
    },
  }
  const add = async (source: FrameSource): Promise<SenderKeys> => {
    const instance = newInstance()
    const id = await derive(epoch, SOURCES[source], instance)
    const s = {
      source: SOURCES[source],
      instance,
      k: { id, instance, key: keys.get(instanceTag(id, instance))! },
      subs: new Set<() => void>(),
    }
    senders.push(s)
    return { current: () => s.k, onRotate: cb => (s.subs.add(cb), () => s.subs.delete(cb)) }
  }
  return { provider, add }
}

const single = (k: FrameKey): FrameKeys => ({
  forSender: () => ({ current: () => k, onRotate: () => () => {} }),
  get: (id, instance) => (id === k.id && hex(instance) === hex(k.instance) ? k.key : null),
  onRotate: () => () => {},
})

const V6K = unhex('3b50f4d950c61c0f0f630ca99703db71')

describe('the sealed frame', () => {
  test('matches the recorded sealed frames at counters 0 and 300', async () => {
    const k = { id: 196_908, instance: fill(1), key: await aes(V6K) }
    const zero = new Uint8Array(await sealFrame(payload(), k, 0n))
    expect(hex(zero)).toBe(
      '018003012c' +
        '010101010101010101010101' +
        '00' +
        'a4b7340e9c3fc62a3c2aff8b7846b52e7710a935212f7cb129cbaa7730fddb87'
    )
    const late = new Uint8Array(await sealFrame(payload(), k, 300n))
    expect(hex(late)).toBe(
      '018003012c' +
        '010101010101010101010101' +
        '412c' +
        '8608d3c63df364e459e2be7d6585d9c925c43446adf531b1567dacea60e67d71'
    )
    expect(hex((await openFrame(zero.buffer, single(k)))!)).toBe(hex(payload()))
    expect(hex((await openFrame(late.buffer, single(k)))!)).toBe(hex(payload()))
  })

  test('QUIC variable-length integers round-trip at each length', () => {
    for (const n of [0n, 63n, 64n, 16383n, 16384n, (1n << 30n) - 1n, 1n << 30n, (1n << 62n) - 1n]) {
      const b = varint(n)
      expect(b.length).toBe(n < 64n ? 1 : n < 16384n ? 2 : n < 1n << 30n ? 4 : 8)
      expect(readVarint(b, 0)).toEqual([n, b.length])
    }
    expect(() => varint(1n << 62n)).toThrow()
    expect(hex(varint(1_099_511_596_287))).toBe('c00000ffffff84ff')
  })

  test('seal then open round-trips', async () => {
    const k = { id: 7, instance: newInstance(), key: await aes(new Uint8Array(16).fill(9)) }
    const data = crypto.getRandomValues(new Uint8Array(500))
    const out = await openFrame(await sealFrame(data.buffer, k, 41n), single(k))
    expect(hex(out!)).toBe(hex(data))
  })

  test('a wrong key, an unknown id and a wrong instance give null', async () => {
    const k = { id: 7, instance: newInstance(), key: await aes(new Uint8Array(16).fill(9)) }
    const sealed = await sealFrame(payload(), k, 1n)
    const other = { ...k, key: await aes(new Uint8Array(16).fill(8)) }
    expect(await openFrame(sealed, single(other))).toBeNull()
    expect(await openFrame(sealed, single({ ...k, id: 8 }))).toBeNull()
    expect(await openFrame(sealed, single({ ...k, instance: newInstance() }))).toBeNull()
  })

  test('a truncated or altered frame gives null', async () => {
    const k = { id: 196_908, instance: fill(1), key: await aes(V6K) }
    const sealed = new Uint8Array(await sealFrame(payload(), k, 300n))
    for (let n = 0; n < sealed.length; n++)
      expect(await openFrame(sealed.slice(0, n).buffer, single(k))).toBeNull()
    for (const at of [0, 3, 8, 19, sealed.length - 1]) {
      const bad = sealed.slice()
      bad[at] ^= 1
      expect(await openFrame(bad.buffer, single(k))).toBeNull()
    }
  })

  test('the replay window drops repeats and frames older than 128', async () => {
    const k = { id: 196_908, instance: fill(1), key: await aes(V6K) }
    const keys = single(k)
    const at = (c: bigint) => sealFrame(payload(), k, c)
    const frame0 = await at(0n)
    expect(await openFrame(frame0, keys)).not.toBeNull()
    expect(await openFrame(frame0, keys)).toBeNull()
    expect(await openFrame(await at(300n), keys)).not.toBeNull()
    expect(await openFrame(await at(300n), keys)).toBeNull()
    expect(await openFrame(await at(172n), keys)).toBeNull()
    expect(await openFrame(await at(173n), keys)).not.toBeNull()
    expect(await openFrame(await at(299n), keys)).not.toBeNull()
    expect(await openFrame(await at(299n), keys)).toBeNull()
    expect(await openFrame(await at(301n), keys)).not.toBeNull()
  })

  test('after a rotation, frames under the previous id open while get returns it', async () => {
    const { provider, add } = await testKeys()
    const s = await add('audio')
    const before = s.current()
    const old = await sealFrame(payload(), before, 5n)
    await provider.rotate()
    const after = s.current()
    expect(after.id).not.toBe(before.id)
    expect(hex(after.instance)).toBe(hex(before.instance))
    expect(await openFrame(old, provider)).not.toBeNull()
    expect(await openFrame(await sealFrame(payload(), after, 6n), provider)).not.toBeNull()
    provider.drop(0)
    expect(await openFrame(await sealFrame(payload(), before, 7n), provider)).toBeNull()
  })

  test('two senders never share a key, and get with a wrong instance returns null', async () => {
    const { provider, add } = await testKeys()
    const [a, b] = [await add('audio'), await add('audio')]
    expect(a.current().id).toBe(b.current().id)
    expect(hex(a.current().instance)).not.toBe(hex(b.current().instance))
    const fromA = await sealFrame(payload(), a.current(), 0n)
    const forged = parseFrame(new Uint8Array(fromA))!
    const swapped = new Uint8Array(
      await sealFrame(payload(), { ...a.current(), instance: b.current().instance }, 0n)
    )
    expect(forged.id).toBe(a.current().id)
    expect(await openFrame(swapped.buffer, provider)).toBeNull()
    expect(await openFrame(fromA, provider)).not.toBeNull()
  })
})

interface Frame {
  data: ArrayBuffer
  type?: string
}

const pipe = () => {
  const outs: Frame[] = []
  let push: (f: Frame) => void = () => {}
  let end: () => void = () => {}
  const readable = new ReadableStream<Frame>({
    start: c => {
      push = f => c.enqueue(f)
      end = () => c.close()
    },
  })
  const writable = new WritableStream<Frame>({ write: f => void outs.push(f) })
  return { readable, writable, outs, push: (f: Frame) => push(f), end: () => end() }
}

const settle = async (until: () => boolean) => {
  for (let i = 0; i < 2000 && !until(); i++) await new Promise(r => setTimeout(r, 0))
}

describe('the transforms', () => {
  test('10,000 sealed frames carry 10,000 distinct nonces, and a rotation keeps the counter', async () => {
    const { provider, add } = await testKeys()
    const s = await add('audio')
    const io = pipe()
    const { port1, port2 } = new MessageChannel()
    expect(runFrameJob({ sframe: 'send', port: port2, key: s.current() }, io)).toBe(true)
    for (let i = 0; i < 5000; i++) io.push({ data: payload() })
    await settle(() => io.outs.length === 5000)
    await provider.rotate()
    port1.postMessage({ key: s.current() })
    await new Promise(r => setTimeout(r, 10))
    for (let i = 0; i < 5000; i++) io.push({ data: payload() })
    await settle(() => io.outs.length === 10_000)
    const parsed = io.outs.map(f => parseFrame(new Uint8Array(f.data))!)
    expect(new Set(parsed.map(p => p.counter)).size).toBe(10_000)
    expect(parsed.map(p => p.counter)).toEqual(Array.from({ length: 10_000 }, (_, i) => BigInt(i)))
    expect(new Set(parsed.map(p => p.id)).size).toBe(2)
    expect(parsed[9999].id).toBe(s.current().id)
    expect(new Set(parsed.map(p => hex(p.instance))).size).toBe(1)
    port1.close()
  })

  test('the worker refuses an instance it has seen, and passes nothing', async () => {
    const k = { id: 9, instance: newInstance(), key: await aes(new Uint8Array(16)) }
    const first = pipe()
    const again = pipe()
    expect(runFrameJob({ sframe: 'send', port: new MessageChannel().port2, key: k }, first)).toBe(
      true
    )
    expect(runFrameJob({ sframe: 'send', port: new MessageChannel().port2, key: k }, again)).toBe(
      false
    )
    again.push({ data: payload() })
    first.push({ data: payload() })
    await settle(() => first.outs.length === 1)
    expect(again.outs.length).toBe(0)
    expect(hex(first.outs[0].data)).not.toContain(hex(payload()))
  })

  test('a missing answer cannot strand later frames or leave old waits running', async () => {
    const clock = testClock()
    const recv = pipe()
    const { port1, port2 } = new MessageChannel()
    const key = { id: 2, instance: newInstance(), key: await aes(new Uint8Array(16)) }
    let asks = 0
    port1.onmessage = (e: MessageEvent<{ need: [number, Uint8Array] }>) => {
      asks++
      if (asks === 2) port1.postMessage({ keys: [[...e.data.need, key.key, 1]] })
    }
    runFrameJob({ sframe: 'receive', port: port2 }, recv)
    recv.push({ data: await sealFrame(payload(), key, 0n) })
    await settle(() => asks === 1)
    clock.advance(50)
    recv.push({ data: await sealFrame(payload(), key, 1n) })
    await settle(() => recv.outs.length > 0)
    expect(asks).toBe(2)
    expect(recv.outs).toHaveLength(1)
    expect(clock.pending).toBe(0)
    recv.end()
    port1.close()
  })

  test('video keeps the payload header readable and opens from the sealed copy', async () => {
    const k = { id: 3, instance: newInstance(), key: await aes(new Uint8Array(16).fill(3)) }
    const send = pipe()
    runFrameJob({ sframe: 'send', port: new MessageChannel().port2, key: k }, send)
    const key = Uint8Array.from({ length: 40 }, (_, i) => i + 100)
    send.push({ data: key.slice().buffer, type: 'key' })
    send.push({ data: key.slice(0, 2).buffer, type: 'delta' })
    await settle(() => send.outs.length === 2)
    const sealed = new Uint8Array(send.outs[0].data)
    expect(hex(sealed.subarray(0, 10))).toBe(hex(key.subarray(0, 10)))
    expect(sealed[sealed.length - 1]).toBe(10)
    expect(new Uint8Array(send.outs[1].data).at(-1)).toBe(2)
    expect(clearBytes({ data: new ArrayBuffer(0), type: 'delta' })).toBe(3)
    expect(
      clearBytes({
        data: new ArrayBuffer(0),
        type: 'key',
        getMetadata: () => ({ mimeType: 'video/VP9' }),
      } as never)
    ).toBe(0)
    const recv = pipe()
    const { port1, port2 } = new MessageChannel()
    port1.onmessage = (e: MessageEvent<{ need: [number, Uint8Array] }>) =>
      port1.postMessage({ keys: [[...e.data.need, k.key, 1]] })
    runFrameJob({ sframe: 'receive', port: port2 }, recv)
    recv.push({ data: send.outs[0].data, type: 'key' })
    recv.push({ data: send.outs[0].data, type: 'key' })
    recv.push({ data: send.outs[1].data, type: 'delta' })
    const bad = sealed.slice()
    bad[2] ^= 0xff
    bad[bad.length - 1] = 11
    recv.push({ data: bad.buffer, type: 'key' })
    recv.push({ data: key.slice().buffer, type: 'key' })
    await settle(() => recv.outs.length === 2)
    await new Promise(r => setTimeout(r, 20))
    expect(recv.outs.map(f => hex(f.data))).toEqual([hex(key), hex(key.subarray(0, 2))])
    port1.close()
  })
})

describe('protecting senders and receivers', () => {
  const stub = () => {
    const made: { job: FrameJob }[] = []
    const g = globalThis as Record<string, unknown>
    const saved = { s: g.RTCRtpScriptTransform, w: g.Worker }
    own(saved, s => {
      g.RTCRtpScriptTransform = s.s
      g.Worker = s.w
      endFrameWorker()
    })
    g.Worker = class {
      postMessage() {}
      terminate() {}
    }
    g.RTCRtpScriptTransform = class {
      constructor(_w: unknown, job: FrameJob) {
        made.push({ job })
      }
    }
    return made
  }

  test('sender keys attached twice throw', async () => {
    stub()
    const { add } = await testKeys()
    const keys = await add('audio')
    protectSender({} as RTCRtpSender, keys)
    expect(() => protectSender({} as RTCRtpSender, keys)).toThrow()
    protectSender({} as RTCRtpSender, await add('audio'))
  })

  test('a protected sender and receiver carry audio across a rotation, and drop the rest', async () => {
    const made = stub()
    expect(e2eeSupported()).toBe(true)
    const { provider, add } = await testKeys()
    const senderKeys = await add('audio')
    const sender = {} as RTCRtpSender
    const receiver = {} as RTCRtpReceiver
    protectSender(sender, senderKeys)
    protectReceiver(receiver, provider)
    expect(sender.transform).not.toBeUndefined()
    expect(receiver.transform).not.toBeUndefined()
    const send = pipe()
    const recv = pipe()
    runFrameJob(made[0].job, send)
    runFrameJob(made[1].job, recv)
    // Seals one frame and hands it to the receiver.
    const pass = async (data: ArrayBuffer) => {
      const from = send.outs.length
      send.push({ data })
      await settle(() => send.outs.length === from + 1)
      recv.push({ data: send.outs[from].data })
      return parseFrame(new Uint8Array(send.outs[from].data))!.id
    }
    const forward = async (n: number) => {
      const ids: number[] = []
      for (let i = 0; i < n; i++) ids.push(await pass(payload()))
      return ids
    }
    const isMark = (f: Frame) => f.data.byteLength === 2 && new Uint8Array(f.data)[0] === 0xee
    const audio = () => recv.outs.filter(f => !isMark(f))
    // The receiver opens frames in order, so a marker that comes out says every frame handed to
    // it before was opened or dropped. One sealed under the sender's current key comes out once
    // the sender has that key and the receiver has it too.
    let marks = 0
    const caughtUp = async () => {
      const first = marks
      const current: number[] = []
      const out = () =>
        recv.outs.some(f => isMark(f) && current.includes(new Uint8Array(f.data)[1]))
      for (let tries = 0; tries < 100 && !out(); tries++) {
        const n = marks++
        if ((await pass(Uint8Array.of(0xee, n).buffer)) === senderKeys.current().id) current.push(n)
        for (let i = 0; i < 200 && !out(); i++) await new Promise(r => setTimeout(r, 0))
      }
      expect([out(), marks - first < 100]).toEqual([true, true])
    }
    await caughtUp()
    const before = await forward(5)
    await caughtUp()
    expect(audio().map(f => hex(f.data))).toEqual(Array(5).fill(hex(payload())))
    // A frame still being sealed when a key is withdrawn is intentionally
    // discarded. Wait for the transform's actual switch before sending.
    const switched = new Promise<void>(done =>
      made[0].job.port.addEventListener('message', () => done(), { once: true })
    )
    await provider.rotate()
    await switched
    await caughtUp()
    const after = await forward(5)
    await caughtUp()
    expect(audio().map(f => hex(f.data))).toEqual(Array(10).fill(hex(payload())))
    expect(new Set(after)).toEqual(new Set([senderKeys.current().id]))
    expect(before).not.toContain(senderKeys.current().id)
    recv.push({ data: payload() })
    await caughtUp()
    expect(audio().length).toBe(10)
  })

  test('nothing is supported without a transform API', () => {
    const g = globalThis as Record<string, unknown>
    own(g.RTCRtpScriptTransform, s => (g.RTCRtpScriptTransform = s))
    g.RTCRtpScriptTransform = undefined
    expect(e2eeSupported()).toBe(typeof RTCRtpSender !== 'undefined')
    expect(frameHeader(1, fill(0), 0n).length).toBe(15)
  })
})
