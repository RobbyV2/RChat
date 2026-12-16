import 'fake-indexeddb/auto'
import { describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { hybrid } from './fixtures/hybrid_keys'
import { b64u, hex, unhex } from '../e2ee/bytes'
import { encodeRChatGroup } from './helpers/certs'
import { engine, type EngineDeps } from '../e2ee/engine'
import {
  FRAME_KEY_GRACE_MS,
  MAX_INSTANCES_PER_SOURCE,
  MAX_NEW_INSTANCES,
  SOURCE,
  SWITCH_DELAY_MS,
  callLock,
  frameId,
  idParts,
  mlsCallKeys,
  type CallEpochs,
  type CallMls,
} from '../e2ee/frame_keys'
import { openStore, wipe, localKeys } from '../e2ee/storage'
import { callSecret, frameKeyBytes } from './helpers/call_keys'
import { readExports } from './helpers/e2ee_layout'
import { E2EE_MODULE, type E2eeWasm } from '../e2ee/wasm'
import { openFrame, parseFrame, sealFrame } from '../sfu/e2ee'
import type { FrameKeys, FrameSource, SenderKeys } from '../sfu/keys'
import { flush, ManualTime } from '../clock'
import { built } from './helpers/perms'

const vector = JSON.parse(
  readFileSync(
    join(
      fileURLToPath(new URL('.', import.meta.url)),
      '../../../../../crates/e2ee/tests/vectors/v6.json'
    ),
    'utf8'
  )
) as {
  in: {
    call_root_300: string
    call_root_301: string
    scope: 'c:42'
    call_id: string
    rows: {
      name: string
      epoch: number
      mode_seq: number
      leaf: number
      source: number
      instance: string
    }[]
    frame_payload: string
  }
  out: {
    call_secret_300_0: string
    rows: { name: string; id: number; key: string }[]
    frames: { counter: number; header: string; nonce: string; sealed: string }[]
  }
}
const rootOf = (epoch: number) =>
  unhex(epoch === 301 ? vector.in.call_root_301 : vector.in.call_root_300)!
const CALL_ID = vector.in.call_id

describe('call key derivations', () => {
  test('give the recorded secrets, ids and keys of V6 to V6j', () => {
    expect(hex(callSecret(rootOf(300), 'c:42', unhex(CALL_ID)!, 0))).toBe(
      vector.out.call_secret_300_0
    )
    vector.in.rows.forEach((r, i) => {
      const want = vector.out.rows[i]
      expect(frameId(r.leaf, r.mode_seq, r.source, r.epoch)).toBe(want.id)
      expect(idParts(want.id)).toEqual({
        leaf: r.leaf,
        parity: r.mode_seq % 2,
        source: r.source,
        low: r.epoch % 256,
      })
      const secret = callSecret(rootOf(r.epoch), 'c:42', unhex(CALL_ID)!, r.mode_seq)
      expect(hex(frameKeyBytes(secret, r.leaf, r.source, unhex(r.instance)!))).toBe(want.key)
    })
  })

  test('seal the frames of V6k', async () => {
    const key = await crypto.subtle.importKey(
      'raw',
      new Uint8Array(unhex(vector.out.rows[0].key)!),
      'AES-GCM',
      false,
      ['encrypt']
    )
    for (const f of vector.out.frames) {
      const sealed = new Uint8Array(
        await sealFrame(
          unhex(vector.in.frame_payload)!.slice().buffer,
          { id: 196_908, instance: new Uint8Array(12).fill(1), key },
          BigInt(f.counter)
        )
      )
      expect(hex(sealed)).toBe(f.header + f.sealed)
    }
  })
})

// A worker stand-in over the real derivations, with call roots per group and epoch. It keeps
// each key's bytes so tests can compare keys.
const fakeWorker = () => {
  const clock = new ManualTime()
  const roots = new Map<string, Map<number, Uint8Array>>()
  const states = new Map<string, CallEpochs>()
  const raw = new WeakMap<CryptoKey, string>()
  const subs = new Set<(gid: string) => void>()
  let asked = 0
  let gate: Promise<void> | null = null
  const mls: CallMls = {
    callWatch: async () => {},
    callState: async gid => states.get(gid) ?? null,
    callKeys: async (gid, scope, callId, asks) => {
      asked += asks.length
      if (gate) await gate
      return Promise.all(
        asks.map(async a => {
          const r = roots.get(gid)?.get(a.epoch)
          if (!r) return null
          const k = frameKeyBytes(
            callSecret(r, scope, unhex(callId)!, a.modeSeq),
            a.leaf,
            a.source,
            a.instance
          )
          const ck = await crypto.subtle.importKey('raw', k, 'AES-GCM', false, [a.use])
          raw.set(ck, hex(k))
          return ck
        })
      )
    },
  }
  const set = (
    gid: string,
    epoch: number,
    leaves: { leaf: number; username: string }[],
    keep: number[] = []
  ) => {
    const r = roots.get(gid) ?? new Map<number, Uint8Array>()
    r.set(
      epoch,
      epoch === 300 || epoch === 301 ? rootOf(epoch) : new Uint8Array(32).fill(epoch % 256)
    )
    for (const e of r.keys()) if (e !== epoch && !keep.includes(e)) r.delete(e)
    roots.set(gid, r)
    const own = leaves.find(l => l.username === 'alice')?.leaf ?? null
    states.set(gid, {
      epoch,
      leaf: own,
      epochs: [epoch, ...keep].map(e => ({ epoch: e, leaves })),
    })
    for (const cb of subs) cb(gid)
  }
  return {
    mls,
    clock,
    raw,
    set,
    asked: () => asked,
    hold: () => {
      let open = () => {}
      gate = new Promise<void>(r => (open = r))
      return () => {
        gate = null
        open()
      }
    },
    env: (extra: { onUnverified?: (leaf: number) => void } = {}) => ({
      mls,
      clock,
      onEpoch: (cb: (gid: string) => void) => (subs.add(cb), () => subs.delete(cb)),
      ...extra,
    }),
  }
}

const LEAVES = [
  { leaf: 3, username: 'alice' },
  { leaf: 5, username: 'bob' },
]
const G = 'aa'.repeat(16)
const settle = async () => {
  for (let i = 0; i < 20; i++) await flush()
}

// A sender transform as P39's worker runs it: one counter for its life.
const transform = (keys: SenderKeys) => {
  let counter = 0n
  const sent: [string, bigint][] = []
  return {
    sent,
    send: (n: number, raw: WeakMap<CryptoKey, string>) => {
      for (let i = 0; i < n; i++) sent.push([raw.get(keys.current().key)!, counter++])
    },
  }
}

describe('the MLS call key provider', () => {
  test('sender_after_rotation_never_shares_key_and_counter', async () => {
    const w = fakeWorker()
    const { clock } = w
    w.set(G, 300, LEAVES)
    const call = { scope: 'c:42' as const, group: G, callId: CALL_ID, modeSeq: 0 }
    const pairs: [string, bigint][] = []
    const run = async (
      p: ReturnType<typeof mlsCallKeys>,
      steps: (FrameSource | 'commit' | 'mode' | 'rekey')[]
    ) => {
      await p.ready()
      const live: ReturnType<typeof transform>[] = []
      let epoch = 300
      let mode = 0
      for (const step of steps) {
        if (step === 'commit') {
          epoch += 1
          w.set(G, epoch, LEAVES, [epoch - 1])
          await settle()
          clock.advance(SWITCH_DELAY_MS)
          await settle()
        } else if (step === 'mode' || step === 'rekey') {
          mode += 1
          p.setModeSeq(mode, true)
          await settle()
        } else {
          live.push(transform(p.forSender(step)))
          await settle()
        }
        for (const t of live) t.send(5, w.raw)
      }
      pairs.push(...live.flatMap(t => t.sent))
      p.dispose()
    }
    const fresh = () => mlsCallKeys(call, w.env())
    await run(fresh(), ['audio', 'commit', 'camera', 'screen', 'mode', 'rekey', 'screen'])
    w.set(G, 300, LEAVES)
    await run(fresh(), ['audio', 'screen'])
    await run(fresh(), ['audio', 'screen'])
    const [tabA, tabB] = [fresh(), fresh()]
    await Promise.all([run(tabA, ['audio', 'screen']), run(tabB, ['audio', 'screen'])])
    const seen = new Set(pairs.map(([k, c]) => `${k}:${c}`))
    expect(pairs.length).toBeGreaterThan(100)
    expect(pairs.every(([k]) => typeof k === 'string' && k.length === 32)).toBe(true)
    expect(seen.size).toBe(pairs.length)
    // Random sequences of commits, mode changes, rekeys, rejoins and sources.
    let seed = 7
    const rand = (n: number) => (seed = (seed * 1_103_515_245 + 12_345) % 2 ** 31) % n
    const kinds = ['audio', 'camera', 'screen', 'screen_audio', 'commit', 'mode', 'rekey'] as const
    const more: [string, bigint][] = []
    pairs.length = 0
    for (let round = 0; round < 4; round++) {
      w.set(G, 300, LEAVES)
      await run(
        fresh(),
        Array.from({ length: 6 }, () => kinds[rand(kinds.length)])
      )
      more.push(...pairs.splice(0))
    }
    expect(new Set(more.map(([k, c]) => `${k}:${c}`)).size).toBe(more.length)
  })

  test('three senders have three distinct id and instance pairs, and a new transform a new instance', async () => {
    const w = fakeWorker()
    w.set(G, 300, LEAVES)
    const p = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 }, w.env())
    expect(await p.ready()).toBe(true)
    const keys = (['audio', 'camera', 'screen'] as const).map(s => p.forSender(s).current())
    expect(new Set(keys.map(k => `${k.id}:${hex(k.instance)}`)).size).toBe(3)
    expect(keys.map(k => k.id)).toEqual([196_908, 197_164, 197_420])
    const again = p.forSender('audio').current()
    expect(hex(again.instance)).not.toBe(hex(keys[0].instance))
    expect(again.id).toBe(keys[0].id)
    p.dispose()
  })

  test('get opens own frames across a rotation and the grace window, and not unknown leaves', async () => {
    const w = fakeWorker()
    const { clock } = w
    w.set(G, 300, LEAVES)
    const sender = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 }, w.env())
    const receiver = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 }, w.env())
    await sender.ready()
    await receiver.ready()
    const audio = sender.forSender('audio')
    const open = async (keys: FrameKeys, counter: bigint) => {
      const sealed = await sealFrame(new Uint8Array([1, 2, 3]).buffer, audio.current(), counter)
      const f = parseFrame(new Uint8Array(sealed))!
      if (!keys.get(f.id, f.instance)) await settle()
      return openFrame(sealed, keys)
    }
    expect(await open(receiver, 0n)).not.toBeNull()
    const before = audio.current()
    w.set(G, 301, LEAVES, [300])
    await settle()
    expect(audio.current()).toBe(before)
    clock.advance(SWITCH_DELAY_MS)
    await settle()
    expect(audio.current().id).toBe(196_909)
    expect(hex(audio.current().instance)).toBe(hex(before.instance))
    expect(await open(receiver, 1n)).not.toBeNull()
    expect(receiver.get(before.id, before.instance)).not.toBeNull()
    clock.advance(10_001)
    w.set(G, 301, LEAVES)
    await settle()
    expect(receiver.get(before.id, before.instance)).toBeNull()
    expect(receiver.get(frameId(9, 0, 1, 301), before.instance)).toBeNull()
    sender.dispose()
    receiver.dispose()
  })

  test('late_lower_mode_seq_changes_nothing, and an unconfirmed move keeps the previous mode', async () => {
    const w = fakeWorker()
    const { clock } = w
    w.set(G, 300, LEAVES)
    const p = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 3 }, w.env())
    await p.ready()
    const s = p.forSender('audio')
    const at3 = s.current()
    p.setModeSeq(2, true)
    p.setModeSeq(3, true)
    await settle()
    expect(s.current()).toBe(at3)
    p.setModeSeq(2 ** 31, true)
    await settle()
    expect(s.current()).toBe(at3)
    p.setModeSeq(4, false)
    await settle()
    expect(s.current().id).toBe(frameId(3, 4, 1, 300))
    clock.advance(60_000)
    p.get(at3.id, at3.instance)
    await settle()
    expect(p.get(at3.id, at3.instance)).not.toBeNull()
    p.dispose()
  })

  test('get returns null while a key derives, then the key', async () => {
    const w = fakeWorker()
    w.set(G, 300, LEAVES)
    const p = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 }, w.env())
    await p.ready()
    const open = w.hold()
    const id = frameId(5, 0, 1, 300)
    const inst = new Uint8Array(12).fill(4)
    expect(p.get(id, inst)).toBeNull()
    open()
    await settle()
    expect(p.get(id, inst)).not.toBeNull()
    p.dispose()
  })

  test('a retired sender stops reserving a key on each mode change', async () => {
    const w = fakeWorker()
    const { clock } = w
    w.set(G, 300, LEAVES)
    const p = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 }, w.env())
    await p.ready()
    const gone = p.forSender('audio')
    const active = p.forSender('camera')
    await settle()
    gone.release!()
    gone.release!()
    const before = w.asked()
    p.setModeSeq(1, true)
    await settle()
    expect(w.asked() - before).toBe(2 * Object.keys(SOURCE).length + 1)
    expect(() => gone.current()).toThrow()
    expect(active.current().id).toBe(frameId(3, 1, SOURCE.camera, 300))
    p.dispose()
    expect(() => active.current()).toThrow()
    expect(clock.pending).toBe(0)
  })

  test('quiet receivers lose an old epoch on time and wake for a newly derived key', async () => {
    const w = fakeWorker()
    const { clock } = w
    w.set(G, 300, LEAVES)
    const p = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 }, w.env())
    await p.ready()
    const bob = p.from('bob')
    const id = frameId(5, 0, SOURCE.audio, 300)
    const instance = new Uint8Array(12)
    const cached: boolean[] = []
    bob.onRotate(() => cached.push(!!bob.get(id, instance)))
    const release = w.hold()
    const before = w.asked()
    for (let i = 0; i < 20; i++) expect(bob.get(id, instance)).toBeNull()
    expect(w.asked()).toBe(before + 1)
    release()
    await settle()
    expect(cached).toEqual([true])
    w.set(G, 301, LEAVES, [300])
    await settle()
    clock.advance(FRAME_KEY_GRACE_MS - 1)
    expect(cached.at(-1)).toBe(true)
    clock.advance(1)
    expect(cached.at(-1)).toBe(false)
    expect(bob.get(id, instance)).toBeNull()
    p.dispose()
    expect(clock.pending).toBe(0)
  })

  test('an absent leaf suspends its current sender until a fresh epoch is available', async () => {
    const w = fakeWorker()
    w.set(G, 300, LEAVES)
    const p = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 }, w.env())
    await p.ready()
    const sender = p.forSender('audio')
    const before = sender.current()
    w.set(G, 301, LEAVES.slice(1))
    await settle()
    expect(() => sender.current()).toThrow()
    expect(await p.ready()).toBe(false)
    w.set(G, 302, LEAVES)
    await settle()
    expect(sender.current().instance).toEqual(before.instance)
    expect(sender.current().key).not.toBe(before.key)
    p.dispose()
  })

  test('invalid ids, sources and instances never reach the worker or spend the leaf allowance', async () => {
    const w = fakeWorker()
    w.set(G, 300, LEAVES)
    const p = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 }, w.env())
    await p.ready()
    const before = w.asked()
    const instance = new Uint8Array(12)
    const id = frameId(5, 0, SOURCE.audio, 300)
    for (const bad of [NaN, -1, id + 0.1, frameId(5, 0, 0, 300), frameId(5, 0, 127, 300)])
      expect(p.get(bad, instance)).toBeNull()
    for (const n of [0, 11, 13, 200]) expect(p.get(id, new Uint8Array(n))).toBeNull()
    expect(w.asked()).toBe(before)
    p.get(id, instance)
    await settle()
    expect(p.get(id, instance)).not.toBeNull()
    p.dispose()
  })

  test('instance_flood_bounded', async () => {
    const w = fakeWorker()
    w.set(G, 300, LEAVES)
    const flagged: number[] = []
    const p = mlsCallKeys(
      { scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 },
      w.env({ onUnverified: leaf => flagged.push(leaf) })
    )
    await p.ready()
    const before = w.asked()
    const id = frameId(5, 0, SOURCE.audio, 300)
    for (let i = 0; i < 50; i++) p.get(id, new Uint8Array(12).fill(i + 1))
    await settle()
    expect(w.asked() - before).toBe(MAX_NEW_INSTANCES)
    expect(flagged.length).toBe(50 - MAX_NEW_INSTANCES)
    expect(flagged.every(l => l === 5)).toBe(true)
    let opened = 0
    for (let i = 0; i < MAX_NEW_INSTANCES; i++)
      if (p.get(id, new Uint8Array(12).fill(i + 1))) opened += 1
    expect(opened).toBe(MAX_INSTANCES_PER_SOURCE)
    p.dispose()
  })

  test('a peer view takes only that account leaves', async () => {
    const w = fakeWorker()
    w.set(G, 300, LEAVES)
    const flagged: number[] = []
    const p = mlsCallKeys(
      { scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 },
      w.env({ onUnverified: leaf => flagged.push(leaf) })
    )
    await p.ready()
    const id = frameId(5, 0, 1, 300)
    const inst = new Uint8Array(12).fill(2)
    p.from('bob').get(id, inst)
    await settle()
    expect(p.from('bob').get(id, inst)).not.toBeNull()
    expect(p.from('carol').get(id, inst)).toBeNull()
    expect(flagged).toEqual([5])
    p.dispose()
  })

  test('get_during_group_move searches both groups', async () => {
    const w = fakeWorker()
    const { clock } = w
    const H = 'bb'.repeat(16)
    w.set(G, 300, LEAVES)
    w.set(H, 44, [
      { leaf: 1, username: 'alice' },
      { leaf: 5, username: 'carol' },
    ])
    const p = mlsCallKeys({ scope: 'c:42', group: G, callId: CALL_ID, modeSeq: 0 }, w.env())
    await p.ready()
    const old = frameId(5, 0, 1, 300)
    const inst = new Uint8Array(12).fill(6)
    p.setGroup(H)
    await settle()
    expect(old).toBe(frameId(5, 0, 1, 44))
    p.get(old, inst)
    await settle()
    const bob = p.from('bob').get(old, inst)
    const carol = p.from('carol').get(old, inst)
    expect(bob).not.toBeNull()
    expect(carol).not.toBeNull()
    expect(w.raw.get(bob!)).not.toBe(w.raw.get(carol!))
    expect(p.get(old, inst)).toBe(carol)
    expect(p.from('dave').get(old, inst)).toBeNull()
    clock.advance(SWITCH_DELAY_MS)
    await settle()
    expect(p.forSender('audio').current().id).toBe(frameId(1, 0, 1, 44))
    clock.advance(FRAME_KEY_GRACE_MS - SWITCH_DELAY_MS)
    expect(p.from('bob').get(old, inst)).toBeNull()
    expect(p.from('carol').get(old, inst)).not.toBeNull()
    p.dispose()
  })

  test('the call lock lets one tab in', async () => {
    const first = await callLock('dev1')
    expect(first).not.toBeNull()
    if (typeof navigator !== 'undefined' && navigator.locks) {
      expect(await callLock('dev1')).toBeNull()
      first!.release()
      await flush()
      const again = await callLock('dev1')
      expect(again).not.toBeNull()
      again!.release()
    } else first!.release()
  })
})

const realWasm = async () => {
  const module = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  module.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })
  return module
}

describe('the engine makes call keys', () => {
  test('for the current epoch, and an ended one only for the grace window of a watched call', async () => {
    let now = 100_000
    const deps: EngineDeps = { wasm: realWasm, open: openStore, wipe, now: () => now }
    const e = engine(deps)
    const scope = 'frame_keys_1'
    await e.start(scope, true)
    await e.newDevice('alice', false)
    const gid = 'cd'.repeat(16)
    await e.create(
      gid,
      hex(
        encodeRChatGroup({
          instance: 'chat.example.com',
          audience: 1,
          spaceId: 'ab'.repeat(16),
          generation: 1,
          compliance: false,
          public: false,
          complianceKey: '',
        })
      ),
      b64u(hybrid.getPublicKey(new Uint8Array(32).fill(3)))
    )
    await e.keep(gid, 100, 0)
    const st = (await e.callState(gid))!
    expect(st).toEqual({
      epoch: 0,
      leaf: 0,
      epochs: [{ epoch: 0, leaves: [{ leaf: 0, username: 'alice' }] }],
    })
    const ask = (epoch: number, use: 'encrypt' | 'decrypt') => ({
      epoch,
      modeSeq: 0,
      leaf: 0,
      source: 1,
      instance: new Uint8Array(12).fill(1),
      use,
    })
    const [enc, dec] = await e.callKeys(gid, 'd:7', CALL_ID, [ask(0, 'encrypt'), ask(0, 'decrypt')])
    expect(enc!.extractable).toBe(false)
    const k = { id: frameId(0, 0, 1, 0), instance: new Uint8Array(12).fill(1), key: enc! }
    const one: FrameKeys = {
      forSender: () => ({ current: () => k, onRotate: () => () => {} }),
      get: () => dec,
      onRotate: () => () => {},
    }
    expect(await openFrame(await sealFrame(new Uint8Array([9]).buffer, k, 0n), one)).not.toBeNull()
    await e.callWatch(gid, true)
    await e.commit(gid, [], true)
    expect(await e.confirm(gid, 200, 1)).toBe(1)
    expect((await e.callState(gid))!.epochs.map(x => x.epoch)).toEqual([1, 0])
    expect((await e.callKeys(gid, 'd:7', CALL_ID, [ask(0, 'decrypt')]))[0]).not.toBeNull()
    const db = await openStore(scope)
    const stored = await readExports(db, (await localKeys(db)).wrap, gid)
    expect(stored.find(x => x.epoch === 0)!.call.length).toBe(0)
    expect(stored.find(x => x.epoch === 1)!.call.length).toBe(32)
    db.close()
    now += 10_001
    expect((await e.callKeys(gid, 'd:7', CALL_ID, [ask(0, 'decrypt')]))[0]).toBeNull()
    expect((await e.callState(gid))!.epochs.map(x => x.epoch)).toEqual([1])
    await e.forget()
  })
})
